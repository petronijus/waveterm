// Copyright 2025, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

package conncontroller

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"runtime"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/wavetermdev/waveterm/pkg/remote"
	"github.com/wavetermdev/waveterm/pkg/userinput"
	"github.com/wavetermdev/waveterm/pkg/wconfig"
	"github.com/wavetermdev/waveterm/pkg/wps"
	"github.com/wavetermdev/waveterm/pkg/wshrpc"
	"golang.org/x/crypto/ssh"
)

// reconnectTestMu serializes tests that set global test hooks
// (getConnectionConfigTestHook, hasPublicKeyAuthForTest) to avoid races.
var reconnectTestMu sync.Mutex

// makeTestConn creates a minimal SSHConn suitable for unit tests.
func makeTestConn(status string) *SSHConn {
	conn := &SSHConn{
		lock:             &sync.Mutex{},
		lifecycleLock:    &sync.Mutex{},
		Status:           status,
		ConnHealthStatus: ConnHealthStatus_Good,
		WshEnabled:       &atomic.Bool{},
		Opts:             &remote.SSHOpts{SSHHost: "testhost", SSHUser: "testuser", SSHPort: "2222"},
	}
	globalLock.Lock()
	clientControllerMap[*conn.Opts] = conn
	globalLock.Unlock()
	return conn
}

// cleanupTestConn removes the test connection from the global map.
func cleanupTestConn(conn *SSHConn) {
	globalLock.Lock()
	delete(clientControllerMap, *conn.Opts)
	globalLock.Unlock()
}

// makeTestMonitor creates a ConnMonitor with the given connection and a dummy client.
func makeTestMonitor(conn *SSHConn) *ConnMonitor {
	return &ConnMonitor{
		lock:          &sync.Mutex{},
		Conn:          conn,
		Client:        &ssh.Client{}, // dummy client to satisfy non-nil check if needed
		inputNotifyCh: make(chan int64, 1),
	}
}

// makeUniqueTestConn creates a minimal SSHConn with a unique host, registered
// in the controller map. Hysteresis tests use unique hosts so their connchange
// event scopes never collide with other tests' connections in the global wps
// pending-event buffer.
func makeUniqueTestConn(host string, status string) *SSHConn {
	conn := &SSHConn{
		lock:             &sync.Mutex{},
		lifecycleLock:    &sync.Mutex{},
		Status:           status,
		ConnHealthStatus: ConnHealthStatus_Good,
		WshEnabled:       &atomic.Bool{},
		Opts:             &remote.SSHOpts{SSHHost: host, SSHUser: "u", SSHPort: "2222"},
	}
	globalLock.Lock()
	clientControllerMap[*conn.Opts] = conn
	globalLock.Unlock()
	return conn
}

// fakeBrokerClient records ConnChange events delivered through the wps broker,
// letting tests observe what the frontend would receive.
type fakeBrokerClient struct {
	mu     sync.Mutex
	events []wps.WaveEvent
}

func (f *fakeBrokerClient) SendEvent(routeId string, event wps.WaveEvent) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.events = append(f.events, event)
}

func (f *fakeBrokerClient) WaitForEventCapacity(routeId string) {}

func (f *fakeBrokerClient) disconnectedCount() int {
	f.mu.Lock()
	defer f.mu.Unlock()
	n := 0
	for _, ev := range f.events {
		if status, ok := ev.Data.(wshrpc.ConnStatus); ok && status.Status == Status_Disconnected {
			n++
		}
	}
	return n
}

// observeConnEvents subscribes a fake broker client to ConnChange events for
// the given connection and returns the observer plus a cleanup func that
// restores the previous broker client.
func observeConnEvents(t *testing.T, connName string) (*fakeBrokerClient, func()) {
	t.Helper()
	obs := &fakeBrokerClient{}
	prevClient := wps.Broker.GetClient()
	wps.Broker.SetClient(obs)
	routeId := "test-route-" + connName
	wps.Broker.Subscribe(routeId, wps.SubscriptionRequest{
		Event:  wps.Event_ConnChange,
		Scopes: []string{"connection:" + connName},
	})
	cleanup := func() {
		wps.Broker.Unsubscribe(routeId, wps.Event_ConnChange)
		wps.Broker.SetClient(prevClient)
	}
	return obs, cleanup
}

// waitForStatus polls until conn.Status reaches want or the deadline passes.
func waitForStatus(t *testing.T, conn *SSHConn, want string) {
	t.Helper()
	deadline := time.Now().Add(2 * time.Second)
	for time.Now().Before(deadline) {
		if conn.GetStatus() == want {
			return
		}
		time.Sleep(5 * time.Millisecond)
	}
	t.Fatalf("timed out waiting for status %q, got %q", want, conn.GetStatus())
}

// TestAttemptReconnectLocalConn verifies that local connections return nil immediately.
func TestAttemptReconnectLocalConn(t *testing.T) {
	t.Parallel()
	ctx := context.Background()
	err := AttemptReconnect(ctx, "local")
	if err != nil {
		t.Fatalf("expected nil for local conn, got %v", err)
	}
}

// TestAttemptReconnectInvalidName verifies that invalid connection names return an error.
func TestAttemptReconnectInvalidName(t *testing.T) {
	t.Parallel()
	ctx := context.Background()
	err := AttemptReconnect(ctx, "not-a-valid-ssh-name")
	if err == nil {
		t.Fatalf("expected error for invalid conn name, got nil")
	}
}

// TestAttemptReconnectNotInMap verifies that connections not in the controller map return an error.
func TestAttemptReconnectNotInMap(t *testing.T) {
	t.Parallel()
	ctx := context.Background()
	err := AttemptReconnect(ctx, "user@unknownhost:22")
	if err == nil {
		t.Fatalf("expected error for unknown conn, got nil")
	}
}

// TestAttemptReconnectAlreadyConnected verifies that an already-connected connection returns nil.
func TestAttemptReconnectAlreadyConnected(t *testing.T) {
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	ctx := context.Background()
	err := AttemptReconnect(ctx, conn.GetName())
	if err != nil {
		t.Fatalf("expected nil for already-connected conn, got %v", err)
	}
}

// TestAttemptReconnectSuccess verifies that a disconnected connection is reconnected.
func TestAttemptReconnectSuccess(t *testing.T) {
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)

	// Mock connectInternal so we don't need a real SSH server
	connectInternalTestHook = func(c *SSHConn, ctx context.Context, flags *wconfig.ConnKeywords) error {
		c.WithLock(func() {
			c.Status = Status_Connected
		})
		return nil
	}
	defer func() { connectInternalTestHook = nil }()

	ctx := context.Background()
	err := AttemptReconnect(ctx, conn.GetName())
	if err != nil {
		t.Fatalf("expected nil after successful reconnect, got %v", err)
	}
	if conn.GetStatus() != Status_Connected {
		t.Fatalf("expected status=Connected, got %s", conn.GetStatus())
	}
}

// TestAttemptReconnectConnectFailure verifies that connect errors are propagated.
func TestAttemptReconnectConnectFailure(t *testing.T) {
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)

	connectInternalTestHook = func(c *SSHConn, ctx context.Context, flags *wconfig.ConnKeywords) error {
		return fmt.Errorf("mock connect failure")
	}
	defer func() { connectInternalTestHook = nil }()

	ctx := context.Background()
	err := AttemptReconnect(ctx, conn.GetName())
	if err == nil {
		t.Fatalf("expected error after failed reconnect, got nil")
	}
}

// TestGetStallDisconnectThresholdMsDefault verifies the 5s default.
func TestGetStallDisconnectThresholdMsDefault(t *testing.T) {
	t.Parallel()
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)
	cm := makeTestMonitor(conn)

	ms := cm.getStallDisconnectThresholdMs()
	if ms != 5000 {
		t.Fatalf("expected default 5000ms, got %d", ms)
	}
}

// TestGetStallDisconnectThresholdMsFromConfig verifies reading from connection config.
func TestGetStallDisconnectThresholdMsFromConfig(t *testing.T) {
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)
	cm := makeTestMonitor(conn)

	getConnectionConfigTestHook = func(c *SSHConn) (wconfig.ConnKeywords, bool) {
		threshold := 15
		return wconfig.ConnKeywords{ConnStallDisconnectThreshold: &threshold}, true
	}
	defer func() { getConnectionConfigTestHook = nil }()

	ms := cm.getStallDisconnectThresholdMs()
	if ms != 15000 {
		t.Fatalf("expected 15000ms (15s), got %d", ms)
	}
}

// TestShouldAutoDisconnectOnStallDefault verifies default true.
func TestShouldAutoDisconnectOnStallDefault(t *testing.T) {
	t.Parallel()
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)
	cm := makeTestMonitor(conn)

	if !cm.shouldAutoDisconnectOnStall() {
		t.Fatalf("expected default true")
	}
}

// TestShouldAutoDisconnectOnStallRespectsConfig verifies conn:stallautodisconnect=false.
func TestShouldAutoDisconnectOnStallRespectsConfig(t *testing.T) {
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)
	cm := makeTestMonitor(conn)

	disabled := false
	getConnectionConfigTestHook = func(c *SSHConn) (wconfig.ConnKeywords, bool) {
		return wconfig.ConnKeywords{ConnStallAutoDisconnect: &disabled}, true
	}
	defer func() { getConnectionConfigTestHook = nil }()

	if cm.shouldAutoDisconnectOnStall() {
		t.Fatalf("expected false when config disabled")
	}
}

// TestDisconnectOnStallChangesStatus verifies that disconnectOnStall sets Status=Disconnected.
func TestDisconnectOnStallChangesStatus(t *testing.T) {
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)
	cm := makeTestMonitor(conn)

	cm.disconnectOnStall()

	// Allow the goroutine inside disconnectOnStall to run
	time.Sleep(100 * time.Millisecond)

	status := conn.GetStatus()
	if status != Status_Disconnected {
		t.Fatalf("expected Status=Disconnected after stall disconnect, got %s", status)
	}
}

// TestDisconnectOnStallSkipsWhenDisabled verifies no disconnect when auto-disconnect is disabled.
func TestDisconnectOnStallSkipsWhenDisabled(t *testing.T) {
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)
	cm := makeTestMonitor(conn)

	disabled := false
	getConnectionConfigTestHook = func(c *SSHConn) (wconfig.ConnKeywords, bool) {
		return wconfig.ConnKeywords{ConnStallAutoDisconnect: &disabled}, true
	}
	defer func() { getConnectionConfigTestHook = nil }()

	cm.disconnectOnStall()
	time.Sleep(100 * time.Millisecond)

	if conn.GetStatus() != Status_Connected {
		t.Fatalf("expected Status to remain Connected when auto-disconnect disabled")
	}
}

// TestStallStartTimeTracking verifies StallStartTime is set on stall and reset when stall clears.
func TestStallStartTimeTracking(t *testing.T) {
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)
	cm := makeTestMonitor(conn)

	// Simulate: keepalive in-flight, no response, activity stale
	cm.LastActivityTime.Store(time.Now().UnixMilli() - 20000)
	cm.KeepAliveInFlight = true
	cm.KeepAliveSentTime.Store(time.Now().UnixMilli() - 15000)

	cm.checkConnection()
	if cm.StallStartTime.Load() == 0 {
		t.Fatalf("expected StallStartTime to be set after stall detection")
	}

	// Simulate stall clearing (keepalive returned, activity restored)
	cm.KeepAliveInFlight = false
	cm.LastActivityTime.Store(time.Now().UnixMilli())
	cm.checkConnection()
	if cm.StallStartTime.Load() != 0 {
		t.Fatalf("expected StallStartTime to be reset after stall clears")
	}
}

// mockConn implements ssh.Conn for testing waitForDisconnect.
// Its Wait() method blocks until closeCh is closed, then returns waitErr.
type mockConn struct {
	closeCh chan struct{}
	waitErr error
	mu      sync.Mutex
	closed  bool
}

func newMockConn() *mockConn {
	return &mockConn{closeCh: make(chan struct{})}
}

func (m *mockConn) Wait() error {
	<-m.closeCh
	return m.waitErr
}

func (m *mockConn) Close() error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if !m.closed {
		close(m.closeCh)
		m.closed = true
	}
	return nil
}

func (m *mockConn) User() string          { return "testuser" }
func (m *mockConn) SessionID() []byte     { return []byte("testsession") }
func (m *mockConn) ClientVersion() []byte { return []byte("testclient") }
func (m *mockConn) ServerVersion() []byte { return []byte("testserver") }
func (m *mockConn) RemoteAddr() net.Addr  { return &net.TCPAddr{IP: net.ParseIP("127.0.0.1"), Port: 22} }
func (m *mockConn) LocalAddr() net.Addr {
	return &net.TCPAddr{IP: net.ParseIP("127.0.0.1"), Port: 12345}
}
func (m *mockConn) SendRequest(name string, wantReply bool, payload []byte) (bool, []byte, error) {
	return false, nil, fmt.Errorf("not implemented")
}
func (m *mockConn) OpenChannel(name string, data []byte) (ssh.Channel, <-chan *ssh.Request, error) {
	return nil, nil, fmt.Errorf("not implemented")
}
func (m *mockConn) OpenChannelWithTimeout(name string, data []byte, timeout time.Duration) (ssh.Channel, <-chan *ssh.Request, error) {
	return nil, nil, fmt.Errorf("not implemented")
}

// newMockSSHClient creates a *ssh.Client backed by a mockConn.
// The client's Wait() will block until mockConn.Close() is called.
func newMockSSHClient() (*ssh.Client, *mockConn) {
	mc := newMockConn()
	chans := make(chan ssh.NewChannel)
	reqs := make(chan *ssh.Request)
	client := ssh.NewClient(mc, chans, reqs)
	return client, mc
}

// TestWaitForDisconnect_StaleGuard_PreventsConnectionFlap verifies that a stale
// waitForDisconnect goroutine (waiting on an old client_A) does not overwrite
// Status=Connected or close resources belonging to a new client_B that was
// established via Connect() before the stale goroutine acquired lifecycleLock.
//
// This is the core race condition from issue #16:
// 1. Close() kills client_A, triggering waitForDisconnect on client_A
// 2. Connect() establishes client_B and sets Status=Connected
// 3. Stale waitForDisconnect acquires lifecycleLock after Connect() releases it
// 4. Without the guard, it would overwrite Status=Disconnected and close client_B
// 5. With the guard, it detects currentClient != old client and returns early
func TestWaitForDisconnect_StaleGuard_PreventsConnectionFlap(t *testing.T) {
	t.Parallel()

	// Create a test connection in Connected state with a mock client_A
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	clientA, mockConnA := newMockSSHClient()
	conn.WithLock(func() {
		conn.Client = clientA
	})

	// Start waitForDisconnect on client_A. It will block on mockConnA.Wait().
	staleDone := make(chan struct{})
	go func() {
		defer close(staleDone)
		conn.waitForDisconnect()
	}()

	// Simulate the race: while waitForDisconnect is blocked on client_A.Wait(),
	// Close() runs and then Connect() establishes a new client_B.
	//
	// We simulate this by:
	// 1. Holding lifecycleLock to prevent waitForDisconnect from proceeding
	// 2. Closing client_A (so Wait() will return)
	// 3. Replacing conn.Client with client_B and setting Status=Connected
	// 4. Releasing lifecycleLock so waitForDisconnect can proceed

	// Step 1: Acquire lifecycleLock to block waitForDisconnect after Wait() returns
	// (We need a brief pause to ensure waitForDisconnect has started and is
	//  blocked on Wait(). Since Wait() blocks on a channel, it's safe after
	//  a short yield.)
	runtime.Gosched()
	time.Sleep(10 * time.Millisecond)

	conn.lifecycleLock.Lock()

	// Step 2: Close the old mock connection so client_A.Wait() will return.
	mockConnA.Close()

	// Step 3: Simulate Connect() replacing the client with a new one.
	clientB, _ := newMockSSHClient()
	conn.WithLock(func() {
		conn.Client = clientB
		conn.Status = Status_Connected
	})

	// Step 4: Release lifecycleLock, allowing the stale waitForDisconnect to proceed.
	conn.lifecycleLock.Unlock()

	// Wait for the stale waitForDisconnect to finish.
	select {
	case <-staleDone:
		// Good, stale waitForDisconnect completed
	case <-time.After(5 * time.Second):
		t.Fatal("timed out waiting for stale waitForDisconnect to complete")
	}

	// Verify: the new client_B was NOT disrupted by the stale goroutine.
	currentClient := conn.GetClient()
	if currentClient != clientB {
		t.Fatal("stale waitForDisconnect closed the new client_B — guard failed")
	}

	if conn.GetStatus() != Status_Connected {
		t.Fatalf("expected Status=Connected, got %s — stale waitForDisconnect overwrote status", conn.GetStatus())
	}

	// Verify: client_B is still usable (not closed). We can't directly check
	// if ssh.Client is closed, but we can verify the DomainSockListener and
	// ConnController were not nil'd out (they should still be nil since we
	// never set them, but the important thing is the guard prevented the
	// stale closeInternal_withlifecyclelock from running).
}

// TestWaitForDisconnect_NormalDisconnect_NoGuard verifies that when no new
// connection supersedes the old one, waitForDisconnect proceeds normally and
// sets Status=Disconnected and cleans up resources.
func TestWaitForDisconnect_NormalDisconnect_NoGuard(t *testing.T) {
	t.Parallel()

	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	clientA, mockConnA := newMockSSHClient()
	conn.WithLock(func() {
		conn.Client = clientA
	})

	// Start waitForDisconnect on client_A.
	disconnectDone := make(chan struct{})
	go func() {
		defer close(disconnectDone)
		conn.waitForDisconnect()
	}()

	// Give waitForDisconnect time to start and block on Wait().
	runtime.Gosched()
	time.Sleep(10 * time.Millisecond)

	// Close client_A so Wait() returns. No new connection is established.
	mockConnA.Close()

	// Wait for waitForDisconnect to complete.
	select {
	case <-disconnectDone:
		// Good
	case <-time.After(5 * time.Second):
		t.Fatal("timed out waiting for waitForDisconnect to complete")
	}

	// Verify: status was set to Disconnected.
	if conn.GetStatus() != Status_Disconnected {
		t.Fatalf("expected Status=Disconnected, got %s", conn.GetStatus())
	}

	// Verify: Client was cleaned up (set to nil).
	if conn.GetClient() != nil {
		t.Fatal("expected Client to be nil after normal disconnect")
	}
}

// TestCloseInternal_ExpectedClientGuard_PreventsResourceTheft verifies the
// defense-in-depth guard in closeInternal_withlifecyclelock: when expectedClient
// is provided and does not match conn.Client, resources should NOT be captured
// or closed.
func TestCloseInternal_ExpectedClientGuard_PreventsResourceTheft(t *testing.T) {
	t.Parallel()

	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)

	clientA, _ := newMockSSHClient()
	clientB, _ := newMockSSHClient()

	// Set up conn with client_B (simulating a new connection)
	monitor := makeTestMonitor(conn)
	conn.WithLock(func() {
		conn.Client = clientB
		conn.Monitor = monitor
		conn.Status = Status_Connected
	})

	// Call closeInternal_withlifecyclelock with expectedClient=clientA,
	// which does NOT match the current client_B.
	// This should NOT capture or close client_B or the monitor.
	conn.lifecycleLock.Lock()
	conn.closeInternal_withlifecyclelock(clientA)
	conn.lifecycleLock.Unlock()

	// Allow the goroutine-based cleanup to run.
	time.Sleep(50 * time.Millisecond)

	// Verify: client_B was NOT stolen (still the active client).
	currentClient := conn.GetClient()
	if currentClient != clientB {
		t.Fatal("closeInternal_withlifecyclelock stole client_B despite expectedClient guard")
	}

	// Verify: monitor was NOT closed (still set).
	conn.lock.Lock()
	mon := conn.Monitor
	conn.lock.Unlock()
	if mon != monitor {
		t.Fatal("closeInternal_withlifecyclelock closed Monitor despite expectedClient guard")
	}
}

// TestCloseInternal_NilExpectedClient_AlwaysCleansUp verifies that when
// expectedClient is nil (called from Close() or Connect() error path),
// closeInternal_withlifecyclelock always cleans up regardless of the current client.
func TestCloseInternal_NilExpectedClient_AlwaysCleansUp(t *testing.T) {
	t.Parallel()

	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	clientA, _ := newMockSSHClient()
	monitor := makeTestMonitor(conn)
	conn.WithLock(func() {
		conn.Client = clientA
		conn.Monitor = monitor
	})

	// Call closeInternal_withlifecyclelock with nil expectedClient.
	// This should always clean up.
	conn.lifecycleLock.Lock()
	conn.closeInternal_withlifecyclelock(nil)
	conn.lifecycleLock.Unlock()

	// Allow the goroutine-based cleanup to run.
	time.Sleep(50 * time.Millisecond)

	// Verify: Client was captured and nil'd.
	if conn.GetClient() != nil {
		t.Fatal("expected Client to be nil after closeInternal_withlifecyclelock(nil)")
	}

	// Verify: Monitor was closed and nil'd.
	conn.lock.Lock()
	mon := conn.Monitor
	conn.lock.Unlock()
	if mon != nil {
		t.Fatal("expected Monitor to be nil after closeInternal_withlifecyclelock(nil)")
	}
}

// TestCopyBoth verifies bidirectional data transfer between two connections.
func TestCopyBoth(t *testing.T) {
	t.Parallel()

	// Create a pair of net.Pipe connections
	c1, c2 := net.Pipe()
	c3, c4 := net.Pipe()

	// Send data from c1 to c3 via copyBoth
	go func() {
		copyBoth(c2, c3)
	}()

	// Write to c1, read from c4
	msg := []byte("hello")
	go func() {
		c1.Write(msg)
		c1.Close()
	}()

	buf := make([]byte, len(msg))
	_, err := c4.Read(buf)
	if err != nil {
		t.Fatalf("read error: %v", err)
	}
	if string(buf) != string(msg) {
		t.Fatalf("expected %q, got %q", msg, buf)
	}
	c4.Close()
}

// halfCloseConn wraps a net.Conn to track CloseWrite calls while
// delegating to the underlying connection so the actual FIN is sent.
type halfCloseConn struct {
	net.Conn
	closeWriteCalled atomic.Bool
}

func (h *halfCloseConn) CloseWrite() error {
	h.closeWriteCalled.Store(true)
	// Delegate to the underlying connection so the FIN/EOF is actually sent.
	if hc, ok := h.Conn.(interface{ CloseWrite() error }); ok {
		return hc.CloseWrite()
	}
	return nil
}

// TestCopyBothHalfClose verifies that copyBoth calls CloseWrite on each
// connection when the opposite direction reaches EOF. This is the critical
// fix for the port-forwarding bug where subsequent HTTP requests would fail
// because the dead SSH channel's EOF was never propagated as a TCP FIN.
//
// Real scenario:
//
//	browser ←TCP→ localConn ←copyBoth→ remoteConn ←SSH→ wrangler
//
// Test simulation:
//
//	browserSide ←TCP→ tunnelLocal ←copyBoth→ tunnelRemote ←TCP→ serverSide
//
// When the server closes its TCP connection, copyBoth should propagate
// that EOF to the browser by calling CloseWrite on the local tunnel endpoint.
func TestCopyBothHalfClose(t *testing.T) {
	t.Parallel()

	// Create two TCP pairs:
	//   pair1: tunnelLocal ↔ browserSide
	//   pair2: tunnelRemote ↔ serverSide
	ln1, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("listen1: %v", err)
	}
	defer ln1.Close()

	ln2, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("listen2: %v", err)
	}
	defer ln2.Close()

	// pair1
	browserSide, err := net.Dial("tcp", ln1.Addr().String())
	if err != nil {
		t.Fatalf("dial1: %v", err)
	}
	defer browserSide.Close()
	tunnelLocal, err := ln1.Accept()
	if err != nil {
		t.Fatalf("accept1: %v", err)
	}

	// pair2
	tunnelRemote, err := net.Dial("tcp", ln2.Addr().String())
	if err != nil {
		t.Fatalf("dial2: %v", err)
	}
	serverSide, err := ln2.Accept()
	if err != nil {
		t.Fatalf("accept2: %v", err)
	}

	// Wrap tunnel-side connections to track CloseWrite calls
	localW := &halfCloseConn{Conn: tunnelLocal}
	remoteW := &halfCloseConn{Conn: tunnelRemote}

	// Run copyBoth bridging the tunnel endpoints
	copyDone := make(chan struct{})
	go func() {
		defer close(copyDone)
		copyBoth(localW, remoteW)
	}()

	// --- Scenario: server sends response and closes connection ---
	// This simulates wrangler serving a page then closing the TCP connection.
	// The tunnel must propagate EOF to the browser side via CloseWrite.

	// Server writes a response
	response := []byte("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello")
	if _, err := serverSide.Write(response); err != nil {
		t.Fatalf("server write: %v", err)
	}
	// Server closes its write side (simulates wrangler closing TCP after response)
	serverSide.(*net.TCPConn).CloseWrite()

	// Browser reads the full response. Because the server closed, EOF should
	// propagate through the tunnel: remoteW EOF → copyBoth → localW.CloseWrite()
	// → browserSide gets FIN → io.ReadAll returns.
	// Without the half-close fix, io.ReadAll would hang forever (no FIN sent).
	browserSide.(*net.TCPConn).SetReadDeadline(time.Now().Add(3 * time.Second))
	data, err := io.ReadAll(browserSide)
	if err != nil {
		t.Fatalf("browser read: %v", err)
	}
	if !bytes.Contains(data, []byte("200 OK")) {
		t.Fatalf("expected response, got: %q", data)
	}

	// CRITICAL ASSERTION: localW.CloseWrite() must have been called.
	// Without this, the browser never receives FIN and doesn't know the
	// server closed — causing the keep-alive reuse bug.
	if !localW.closeWriteCalled.Load() {
		t.Fatal("CloseWrite NOT called on local tunnel endpoint when server closed — " +
			"half-close not propagated, browser would hang")
	}

	// --- Cleanup: close browser side to let copyBoth finish ---
	browserSide.Close()

	select {
	case <-copyDone:
	case <-time.After(5 * time.Second):
		t.Fatal("copyBoth did not complete")
	}

	// Verify the reverse direction: when browser closed, remoteW.CloseWrite()
	// should have been called to send EOF to the server side.
	if !remoteW.closeWriteCalled.Load() {
		t.Fatal("CloseWrite NOT called on remote tunnel endpoint when browser closed")
	}
}

// TestLocalForwardStartsAndStops verifies that LocalForward listeners are
// created on startPortForwarding and closed on closeInternal_withlifecyclelock.
func TestLocalForwardStartsAndStops(t *testing.T) {
	t.Parallel()

	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	// Find a free port
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("failed to find free port: %v", err)
	}
	addr := listener.Addr().String()
	listener.Close()

	// Create a minimal client (won't actually dial, but the listener should start)
	client, _ := newMockSSHClient()
	monitor := makeTestMonitor(conn)
	conn.WithLock(func() {
		conn.Client = client
		conn.Monitor = monitor
	})

	keywords := &wconfig.ConnKeywords{
		SshLocalForward: []string{addr + " 127.0.0.1:9999"},
	}

	ctx := context.Background()
	conn.startPortForwarding(ctx, keywords)

	// Give goroutines time to start
	time.Sleep(100 * time.Millisecond)

	// Verify listener was created
	conn.lock.Lock()
	listenerCount := len(conn.LocalForwardListeners)
	conn.lock.Unlock()
	if listenerCount != 1 {
		t.Fatalf("expected 1 LocalForwardListener, got %d", listenerCount)
	}

	// Close and verify cleanup
	conn.lifecycleLock.Lock()
	conn.closeInternal_withlifecyclelock(nil)
	conn.lifecycleLock.Unlock()

	time.Sleep(50 * time.Millisecond)

	conn.lock.Lock()
	listenerCount = len(conn.LocalForwardListeners)
	conn.lock.Unlock()
	if listenerCount != 0 {
		t.Fatalf("expected 0 LocalForwardListeners after close, got %d", listenerCount)
	}
}

// TestStartPortForwarding_MalformedRule verifies that malformed rules are
// skipped and logged without crashing.
func TestStartPortForwarding_MalformedRule(t *testing.T) {
	t.Parallel()

	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	client, _ := newMockSSHClient()
	monitor := makeTestMonitor(conn)
	conn.WithLock(func() {
		conn.Client = client
		conn.Monitor = monitor
	})

	keywords := &wconfig.ConnKeywords{
		SshLocalForward:  []string{"only-one-field", "also-wrong", "8080 localhost:80 127.0.0.1:9090"},
		SshRemoteForward: []string{"valid 127.0.0.1:9090"},
	}

	ctx := context.Background()
	conn.startPortForwarding(ctx, keywords)

	// Give goroutines time to start
	time.Sleep(100 * time.Millisecond)

	// Only the valid RemoteForward should have been attempted (but will fail
	// because the mock client doesn't support Listen). The malformed rules
	// should have been skipped. UX-2.8: failed binds are tracked with an
	// Error field so the frontend can surface them.
	conn.lock.Lock()
	localCount := len(conn.LocalForwardListeners)
	remoteCount := len(conn.RemoteForwardListeners)
	conn.lock.Unlock()
	if localCount != 0 {
		t.Fatalf("expected 0 LocalForwardListeners (all malformed), got %d", localCount)
	}
	if remoteCount != 1 {
		t.Fatalf("expected 1 RemoteForwardListener (failed bind tracked with error), got %d", remoteCount)
	}
	// Verify the error is set on the failed rule
	conn.lock.Lock()
	rule := conn.RemoteForwardListeners[0]
	conn.lock.Unlock()
	if rule.Error == "" {
		t.Fatal("expected Error field to be set on failed RemoteForwardListener")
	}
}

// TestStartPortForwarding_NilClient verifies that startPortForwarding
// returns immediately when client is nil.
func TestStartPortForwarding_NilClient(t *testing.T) {
	t.Parallel()

	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	// Client is nil by default
	keywords := &wconfig.ConnKeywords{
		SshLocalForward: []string{"8080 localhost:80"},
	}

	ctx := context.Background()
	conn.startPortForwarding(ctx, keywords)

	// Should return without panic
	conn.lock.Lock()
	listenerCount := len(conn.LocalForwardListeners)
	conn.lock.Unlock()
	if listenerCount != 0 {
		t.Fatalf("expected 0 listeners with nil client, got %d", listenerCount)
	}
}

func TestParseForwardRule(t *testing.T) {
	t.Parallel()
	tests := []struct {
		name           string
		input          string
		direction      sshForwardDirection
		wantListenType sshForwardType
		wantListenAddr string
		wantDialType   sshForwardType
		wantDialAddr   string
		wantErr        bool
	}{
		// LocalForward - TCP cases
		{"local port-only bind", "8765 localhost:8765", forwardLocal,
			forwardTCPListen, "127.0.0.1:8765", forwardTCPDial, "localhost:8765", false},
		{"local explicit bind", "localhost:8765 remote:80", forwardLocal,
			forwardTCPListen, "localhost:8765", forwardTCPDial, "remote:80", false},
		{"local ip bind", "192.168.1.1:8765 remote:80", forwardLocal,
			forwardTCPListen, "192.168.1.1:8765", forwardTCPDial, "remote:80", false},
		{"local wildcard bind", "*:8765 remote:80", forwardLocal,
			forwardTCPListen, "*:8765", forwardTCPDial, "remote:80", false},
		{"local ipv6 bind", "[::1]:8765 remote:80", forwardLocal,
			forwardTCPListen, "[::1]:8765", forwardTCPDial, "remote:80", false},
		// LocalForward - Unix socket cases
		{"local unix listen", "/tmp/a.sock remote:80", forwardLocal,
			forwardUnix, "/tmp/a.sock", forwardTCPDial, "remote:80", false},
		{"local unix dial", "8765 /var/run/app.sock", forwardLocal,
			forwardTCPListen, "127.0.0.1:8765", forwardUnix, "/var/run/app.sock", false},
		{"local unix both", "/tmp/a.sock /tmp/b.sock", forwardLocal,
			forwardUnix, "/tmp/a.sock", forwardUnix, "/tmp/b.sock", false},
		// RemoteForward - TCP cases
		{"remote basic", "8765 localhost:8765", forwardRemote,
			forwardTCPListen, "127.0.0.1:8765", forwardTCPDial, "localhost:8765", false},
		{"remote explicit bind", "localhost:8765 remote:80", forwardRemote,
			forwardTCPListen, "localhost:8765", forwardTCPDial, "remote:80", false},
		// RemoteForward - SOCKS proxy mode
		{"remote socks proxy", "8080", forwardRemote,
			forwardTCPListen, "127.0.0.1:8080", forwardSOCKS, "", false},
		{"remote socks proxy wildcard", "*:8080", forwardRemote,
			forwardTCPListen, "*:8080", forwardSOCKS, "", false},
		// RemoteForward - Unix socket cases
		{"remote unix listen", "/tmp/remote.sock localhost:80", forwardRemote,
			forwardUnix, "/tmp/remote.sock", forwardTCPDial, "localhost:80", false},
		{"remote unix dial", "8765 /var/run/app.sock", forwardRemote,
			forwardTCPListen, "127.0.0.1:8765", forwardUnix, "/var/run/app.sock", false},
		// Error cases
		{"local no destination", "8765", forwardLocal,
			"", "", "", "", true},
		{"empty input", "", forwardLocal,
			"", "", "", "", true},
		{"too many args", "8765 localhost:80 extra", forwardLocal,
			"", "", "", "", true},
	}
	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			got, err := parseForwardRule(tc.input, tc.direction)
			if tc.wantErr {
				if err == nil {
					t.Fatalf("parseForwardRule(%q, %v) expected error, got nil", tc.input, tc.direction)
				}
				return
			}
			if err != nil {
				t.Fatalf("parseForwardRule(%q, %v) unexpected error: %v", tc.input, tc.direction, err)
			}
			if got.ListenType != tc.wantListenType {
				t.Fatalf("listen type = %v, want %v", got.ListenType, tc.wantListenType)
			}
			if got.ListenAddr != tc.wantListenAddr {
				t.Fatalf("listen addr = %q, want %q", got.ListenAddr, tc.wantListenAddr)
			}
			if got.DialType != tc.wantDialType {
				t.Fatalf("dial type = %v, want %v", got.DialType, tc.wantDialType)
			}
			if got.DialAddr != tc.wantDialAddr {
				t.Fatalf("dial addr = %q, want %q", got.DialAddr, tc.wantDialAddr)
			}
		})
	}
}

func TestIsUnixSocket(t *testing.T) {
	t.Parallel()
	tests := []struct {
		input string
		want  bool
	}{
		{"/tmp/app.sock", true},
		{"/var/run/service.sock", true},
		{"8765", false},
		{"localhost:8765", false},
		{"*:8080", false},
		{"[::1]:9090", false},
	}
	for _, tc := range tests {
		t.Run(tc.input, func(t *testing.T) {
			got := isUnixSocket(tc.input)
			if got != tc.want {
				t.Fatalf("isUnixSocket(%q) = %v, want %v", tc.input, got, tc.want)
			}
		})
	}
}

func TestNormalizeTcpListenAddr(t *testing.T) {
	t.Parallel()
	tests := []struct {
		name     string
		input    string
		expected string
	}{
		{"port only", "8765", "127.0.0.1:8765"},
		{"host:port", "localhost:8765", "localhost:8765"},
		{"ip:port", "192.168.1.1:5173", "192.168.1.1:5173"},
		{"wildcard:port", "0.0.0.0:8080", "0.0.0.0:8080"},
		{"empty string", "", "127.0.0.1:"},
		{"single digit port", "8", "127.0.0.1:8"},
		{"ipv6 bracket", "[::1]:9090", "[::1]:9090"},
	}
	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			got := normalizeTcpListenAddr(tc.input)
			if got != tc.expected {
				t.Fatalf("normalizeTcpListenAddr(%q) = %q, want %q", tc.input, got, tc.expected)
			}
		})
	}
}

// --- Password Caching Tests ---

func TestCachePassword(t *testing.T) {
	t.Parallel()
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	// Initially no cached password
	if pw := conn.getCachedPassword(); pw != nil {
		t.Fatalf("expected nil cached password, got %q", *pw)
	}

	// Cache a password
	conn.cachePassword("secret123")
	pw := conn.getCachedPassword()
	if pw == nil {
		t.Fatal("expected cached password to be set")
	}
	if *pw != "secret123" {
		t.Fatalf("expected 'secret123', got %q", *pw)
	}
}

func TestClearCachedPassword(t *testing.T) {
	t.Parallel()
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	conn.cachePassword("secret123")
	conn.clearCachedPassword()

	if pw := conn.getCachedPassword(); pw != nil {
		t.Fatalf("expected nil after clear, got %q", *pw)
	}
}

func TestCachedPasswordClearedOnDisconnect(t *testing.T) {
	t.Parallel()
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	conn.cachePassword("secret123")
	if pw := conn.getCachedPassword(); pw == nil {
		t.Fatal("expected password to be cached before disconnect")
	}

	conn.Close()
	time.Sleep(100 * time.Millisecond)

	if pw := conn.getCachedPassword(); pw != nil {
		t.Fatalf("expected nil after disconnect, got %q", *pw)
	}
}

func TestCachedPasswordPreservedOnHandshakeFailed(t *testing.T) {
	t.Parallel()
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)

	conn.cachePassword("good-password")
	conn.authPromptState.Store(authPromptUsed)

	// Network flap mid-handshake (was misclassified as auth-failed)
	connectInternalTestHook = func(c *SSHConn, ctx context.Context, flags *wconfig.ConnKeywords) error {
		return fmt.Errorf("ssh: handshake failed: read tcp 10.0.0.1:22: connection reset by peer")
	}
	defer func() { connectInternalTestHook = nil }()

	_ = conn.Connect(context.Background(), &wconfig.ConnKeywords{})

	if pw := conn.getCachedPassword(); pw == nil || *pw != "good-password" {
		t.Fatal("expected cached password preserved after handshake/IO failure")
	}
	if conn.authPromptState.Load() != authPromptUsed {
		t.Fatalf("expected authPromptUsed preserved, got %d", conn.authPromptState.Load())
	}
	if conn.IsSuppressAutoReconnect() {
		t.Fatal("network handshake failure must not sticky-suppress")
	}
}

func TestCachedPasswordClearedOnAuthFailure(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConnWithPort(t, "2403", Status_Disconnected)
	defer cleanupTestConn(conn)

	conn.cachePassword("wrong-password")

	// Mock connectInternal to return true credential rejection
	connectInternalTestHook = func(c *SSHConn, ctx context.Context, flags *wconfig.ConnKeywords) error {
		return fmt.Errorf("ssh: unable to authenticate, attempted methods [none password]")
	}
	defer func() { connectInternalTestHook = nil }()

	ctx := context.Background()
	conn.Connect(ctx, &wconfig.ConnKeywords{})

	// After real auth failure, cached password should be cleared
	if pw := conn.getCachedPassword(); pw != nil {
		t.Fatalf("expected nil after auth failure, got %q", *pw)
	}
}

// --- PendingAuth Tests ---

func TestSetPendingAuth(t *testing.T) {
	t.Parallel()
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	// First call should set the flag
	if !conn.setPendingAuth() {
		t.Fatal("expected setPendingAuth to return true on first call")
	}

	// Second call should return false (already pending)
	if conn.setPendingAuth() {
		t.Fatal("expected setPendingAuth to return false when already pending")
	}

	// Clear and try again
	conn.clearPendingAuth()
	if !conn.setPendingAuth() {
		t.Fatal("expected setPendingAuth to return true after clear")
	}
}

func TestWaitForPendingAuth(t *testing.T) {
	t.Parallel()
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	conn.setPendingAuth()

	// Start waiting in a goroutine
	done := make(chan error, 1)
	go func() {
		ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		done <- conn.waitForPendingAuth(ctx)
	}()

	// Give time for the goroutine to start waiting
	time.Sleep(50 * time.Millisecond)

	// Clear pending auth
	conn.clearPendingAuth()

	// Waiter should complete
	select {
	case err := <-done:
		if err != nil {
			t.Fatalf("expected nil, got %v", err)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("timed out waiting for pending auth waiter")
	}
}

func TestWaitForPendingAuthTimeout(t *testing.T) {
	t.Parallel()
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	conn.setPendingAuth()
	defer conn.clearPendingAuth()

	// Wait with a short timeout
	ctx, cancel := context.WithTimeout(context.Background(), 100*time.Millisecond)
	defer cancel()

	err := conn.waitForPendingAuth(ctx)
	if err == nil {
		t.Fatal("expected timeout error, got nil")
	}
}

func TestWaitForPendingAuthNoPending(t *testing.T) {
	t.Parallel()
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	// No pending auth, should return immediately
	ctx := context.Background()
	err := conn.waitForPendingAuth(ctx)
	if err != nil {
		t.Fatalf("expected nil, got %v", err)
	}
}

// --- Cooldown Tests ---

func TestIsWithinConnectCooldown(t *testing.T) {
	t.Parallel()
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	// Initially not in cooldown
	if conn.isWithinConnectCooldown() {
		t.Fatal("expected false when no previous connect attempt")
	}

	// Set a recent connect time
	conn.WithLock(func() {
		conn.LastConnectTryAt = time.Now().UnixMilli()
	})

	// Should be in cooldown
	if !conn.isWithinConnectCooldown() {
		t.Fatal("expected true when connect was recent")
	}

	// Set an old connect time
	conn.WithLock(func() {
		conn.LastConnectTryAt = time.Now().UnixMilli() - 6000 // 6 seconds ago
	})

	// Should not be in cooldown
	if conn.isWithinConnectCooldown() {
		t.Fatal("expected false when connect was >5s ago")
	}
}

// --- HasCachedPassword Tests ---

func TestHasCachedPassword_LocalConn(t *testing.T) {
	t.Parallel()
	if HasCachedPassword("local") {
		t.Fatal("expected false for local connection")
	}
}

func TestHasCachedPassword_InvalidName(t *testing.T) {
	t.Parallel()
	if HasCachedPassword("not-a-valid-ssh-name") {
		t.Fatal("expected false for invalid name")
	}
}

func TestHasCachedPassword_UnknownConn(t *testing.T) {
	t.Parallel()
	if HasCachedPassword("user@unknownhost:22") {
		t.Fatal("expected false for unknown connection")
	}
}

func TestHasCachedPassword_WithCache(t *testing.T) {
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	conn.cachePassword("secret123")
	if !HasCachedPassword(conn.GetName()) {
		t.Fatal("expected true when password is cached")
	}

	conn.clearCachedPassword()
	if HasCachedPassword(conn.GetName()) {
		t.Fatal("expected false after clearing cache")
	}
}

// --- EnsureConnection Tests ---

func TestEnsureConnection_LocalConn(t *testing.T) {
	t.Parallel()
	ctx := context.Background()
	err := EnsureConnection(ctx, "local")
	if err != nil {
		t.Fatalf("expected nil for local conn, got %v", err)
	}
}

func TestEnsureConnection_AlreadyConnected(t *testing.T) {
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	ctx := context.Background()
	err := EnsureConnection(ctx, conn.GetName())
	if err != nil {
		t.Fatalf("expected nil for already-connected, got %v", err)
	}
}

func TestEnsureConnection_Connecting(t *testing.T) {
	conn := makeTestConn(Status_Connecting)
	defer cleanupTestConn(conn)

	// WaitForConnect should return quickly since status changes
	ctx, cancel := context.WithTimeout(context.Background(), 1*time.Second)
	defer cancel()

	// Set status to connected after a short delay
	go func() {
		time.Sleep(50 * time.Millisecond)
		conn.WithLock(func() {
			conn.Status = Status_Connected
		})
	}()

	err := EnsureConnection(ctx, conn.GetName())
	if err != nil {
		t.Fatalf("expected nil after connecting, got %v", err)
	}
}

// TestIsStaleConnecting_FreshVsOld covers the Little Snitch hung-dial threshold.
func TestIsStaleConnecting_FreshVsOld(t *testing.T) {
	conn := makeTestConn(Status_Connecting)
	defer cleanupTestConn(conn)

	conn.WithLock(func() {
		conn.LastConnectTryAt = time.Now().UnixMilli()
	})
	if conn.isStaleConnecting() {
		t.Fatal("fresh connecting attempt must not be stale")
	}

	conn.WithLock(func() {
		conn.LastConnectTryAt = time.Now().Add(-staleConnectingThreshold - time.Second).UnixMilli()
	})
	if !conn.isStaleConnecting() {
		t.Fatal("connecting longer than threshold with no auth prompt must be stale")
	}

	conn.WithLock(func() {
		conn.Status = Status_Connected
	})
	if conn.isStaleConnecting() {
		t.Fatal("non-connecting status must not be stale")
	}
}

// TestIsStaleConnecting_ActiveAuthPrompt: never soft-cancel while user is typing password.
func TestIsStaleConnecting_ActiveAuthPrompt(t *testing.T) {
	conn := makeTestConn(Status_Connecting)
	defer cleanupTestConn(conn)
	conn.WithLock(func() {
		conn.LastConnectTryAt = time.Now().Add(-time.Minute).UnixMilli()
	})

	// Simulate an in-flight password prompt registration (same maps GetUserInput uses).
	userinput.MainUserInputHandler.Lock.Lock()
	if userinput.MainUserInputHandler.AuthRequestConns == nil {
		userinput.MainUserInputHandler.AuthRequestConns = make(map[string]string)
	}
	fakeID := "test-stale-auth-prompt"
	userinput.MainUserInputHandler.AuthRequestConns[fakeID] = conn.GetName()
	userinput.MainUserInputHandler.Lock.Unlock()
	defer func() {
		userinput.MainUserInputHandler.Lock.Lock()
		delete(userinput.MainUserInputHandler.AuthRequestConns, fakeID)
		userinput.MainUserInputHandler.Lock.Unlock()
	}()

	if conn.isStaleConnecting() {
		t.Fatal("must not treat connecting as stale while auth prompt is active")
	}
}

// TestEnsureConnection_SoftCancelsStaleConnecting: hung dial (LS block) is
// abandoned without sticky suppress; a fresh Connect runs and can reach auth.
func TestEnsureConnection_SoftCancelsStaleConnecting(t *testing.T) {
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)

	var attempts atomic.Int32
	prev := connectInternalTestHook
	connectInternalTestHook = func(c *SSHConn, ctx context.Context, flags *wconfig.ConnKeywords) error {
		n := attempts.Add(1)
		if n == 1 {
			// Hung dial — wait until soft-cancel.
			<-ctx.Done()
			return ctx.Err()
		}
		return nil
	}
	defer func() { connectInternalTestHook = prev }()

	go func() {
		_ = conn.Connect(context.Background(), &wconfig.ConnKeywords{})
	}()

	deadline := time.Now().Add(2 * time.Second)
	for conn.GetStatus() != Status_Connecting {
		if time.Now().After(deadline) {
			t.Fatal("timeout waiting for Status_Connecting")
		}
		time.Sleep(10 * time.Millisecond)
	}

	conn.WithLock(func() {
		conn.LastConnectTryAt = time.Now().Add(-staleConnectingThreshold - time.Second).UnixMilli()
	})

	err := EnsureConnection(context.Background(), conn.GetName())
	if err != nil {
		t.Fatalf("expected success after soft-cancel retry, got %v", err)
	}
	if conn.GetStatus() != Status_Connected {
		t.Fatalf("expected Status_Connected, got %s err=%q", conn.GetStatus(), conn.Error)
	}
	if conn.IsSuppressAutoReconnect() {
		t.Fatal("soft-cancel must not set SuppressAutoReconnect")
	}
	if attempts.Load() < 2 {
		t.Fatalf("expected >=2 connectInternal attempts, got %d", attempts.Load())
	}
}

// TestSoftCancelInFlightConnect_NoUserAbort verifies soft cancel does not set
// userAbortConnect (unlike AbortConnect / Stop).
func TestSoftCancelInFlightConnect_NoUserAbort(t *testing.T) {
	conn := makeTestConn(Status_Connecting)
	defer cleanupTestConn(conn)

	canceled := make(chan struct{})
	conn.lock.Lock()
	conn.connectCancel = func() { close(canceled) }
	conn.userAbortConnect = false
	conn.lock.Unlock()

	conn.softCancelInFlightConnect()

	select {
	case <-canceled:
	case <-time.After(time.Second):
		t.Fatal("expected softCancel to invoke connectCancel")
	}

	conn.lock.Lock()
	userAbort := conn.userAbortConnect
	conn.lock.Unlock()
	if userAbort {
		t.Fatal("softCancel must not set userAbortConnect")
	}
}

func TestEnsureConnection_ErrorWithCachedPassword(t *testing.T) {
	conn := makeTestConn(Status_Error)
	conn.Error = "auth failed"
	defer cleanupTestConn(conn)

	conn.cachePassword("cached-secret")

	// Mock connectInternal to succeed this time (simulating cached password working)
	connectInternalTestHook = func(c *SSHConn, ctx context.Context, flags *wconfig.ConnKeywords) error {
		c.WithLock(func() {
			c.Status = Status_Connected
		})
		return nil
	}
	defer func() { connectInternalTestHook = nil }()

	ctx := context.Background()
	err := EnsureConnection(ctx, conn.GetName())
	if err != nil {
		t.Fatalf("expected nil with cached password retry, got %v", err)
	}
	if conn.GetStatus() != Status_Connected {
		t.Fatalf("expected Status=Connected, got %s", conn.GetStatus())
	}
}

func TestEnsureConnection_ErrorWithoutCachedPassword(t *testing.T) {
	conn := makeTestConn(Status_Error)
	conn.Error = "auth failed"
	defer cleanupTestConn(conn)

	ctx := context.Background()
	err := EnsureConnection(ctx, conn.GetName())
	if err == nil {
		t.Fatal("expected error when no cached password")
	}
}

// --- Connect Tests ---

func TestConnect_CachesPasswordOnSuccess(t *testing.T) {
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)

	// Mock connectInternal to simulate password being used
	connectInternalTestHook = func(c *SSHConn, ctx context.Context, flags *wconfig.ConnKeywords) error {
		// Simulate: password was used during handshake
		c.cachePassword("used-password")
		c.WithLock(func() {
			c.Status = Status_Connected
		})
		return nil
	}
	defer func() { connectInternalTestHook = nil }()

	ctx := context.Background()
	err := conn.Connect(ctx, &wconfig.ConnKeywords{})
	if err != nil {
		t.Fatalf("expected nil, got %v", err)
	}

	pw := conn.getCachedPassword()
	if pw == nil || *pw != "used-password" {
		t.Fatal("expected password to be cached after successful connect")
	}
}

func TestConnect_SetsCooldown(t *testing.T) {
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)

	connectInternalTestHook = func(c *SSHConn, ctx context.Context, flags *wconfig.ConnKeywords) error {
		c.WithLock(func() {
			c.Status = Status_Connected
		})
		return nil
	}
	defer func() { connectInternalTestHook = nil }()

	ctx := context.Background()
	conn.Connect(ctx, &wconfig.ConnKeywords{})

	if !conn.isWithinConnectCooldown() {
		t.Fatal("expected cooldown to be set after Connect()")
	}
}

func TestConnect_ConnectingBlocked(t *testing.T) {
	conn := makeTestConn(Status_Connecting)
	defer cleanupTestConn(conn)

	ctx := context.Background()
	err := conn.Connect(ctx, &wconfig.ConnKeywords{})
	if err == nil {
		t.Fatal("expected error when already connecting")
	}
}

func TestConnect_ConnectedBlocked(t *testing.T) {
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	ctx := context.Background()
	err := conn.Connect(ctx, &wconfig.ConnKeywords{})
	if err == nil {
		t.Fatal("expected error when already connected")
	}
}

// --- CanAutoReconnect Tests ---

func TestCanAutoReconnect_CachedPassword(t *testing.T) {
	t.Parallel()
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)

	conn.cachePassword("secret123")
	status := conn.DeriveConnStatus()
	if !status.CanAutoReconnect {
		t.Fatal("expected CanAutoReconnect=true when password is cached")
	}
}

func TestCanAutoReconnect_NoCachedPassword_UnknownConn(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)

	// No cached password, connection not in config, no publickey in ssh config → false
	hasPublicKeyAuthForTest = func(string) bool { return false }
	defer func() { hasPublicKeyAuthForTest = nil }()

	status := conn.DeriveConnStatus()
	if status.CanAutoReconnect {
		t.Fatal("expected CanAutoReconnect=false for unknown connection without cached password")
	}
}

func TestCanAutoReconnect_BatchMode(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)

	batchMode := true
	getConnectionConfigTestHook = func(c *SSHConn) (wconfig.ConnKeywords, bool) {
		return wconfig.ConnKeywords{SshBatchMode: &batchMode}, true
	}
	defer func() { getConnectionConfigTestHook = nil }()

	status := conn.DeriveConnStatus()
	if !status.CanAutoReconnect {
		t.Fatal("expected CanAutoReconnect=true when batch mode is on")
	}
}

func TestCanAutoReconnect_PasswordSecretStore(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)

	secretName := "my-secret"
	getConnectionConfigTestHook = func(c *SSHConn) (wconfig.ConnKeywords, bool) {
		return wconfig.ConnKeywords{SshPasswordSecretName: &secretName}, true
	}
	defer func() { getConnectionConfigTestHook = nil }()

	status := conn.DeriveConnStatus()
	if !status.CanAutoReconnect {
		t.Fatal("expected CanAutoReconnect=true when password secret is configured")
	}
}

func TestCanAutoReconnect_KeyOnlyAuth(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)

	getConnectionConfigTestHook = func(c *SSHConn) (wconfig.ConnKeywords, bool) {
		return wconfig.ConnKeywords{
			SshPreferredAuthentications: []string{"publickey"},
		}, true
	}
	defer func() { getConnectionConfigTestHook = nil }()

	status := conn.DeriveConnStatus()
	if !status.CanAutoReconnect {
		t.Fatal("expected CanAutoReconnect=true when only key-based auth is preferred")
	}
}

func TestCanAutoReconnect_PasswordAuthDisabled(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)

	falseVal := false
	getConnectionConfigTestHook = func(c *SSHConn) (wconfig.ConnKeywords, bool) {
		return wconfig.ConnKeywords{
			SshPasswordAuthentication:       &falseVal,
			SshKbdInteractiveAuthentication: &falseVal,
		}, true
	}
	defer func() { getConnectionConfigTestHook = nil }()

	status := conn.DeriveConnStatus()
	if !status.CanAutoReconnect {
		t.Fatal("expected CanAutoReconnect=true when password auth is disabled")
	}
}

func TestCanAutoReconnect_PasswordAuthEnabled_Default(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)

	// Default: password auth enabled, no cached password, no publickey → false
	hasPublicKeyAuthForTest = func(string) bool { return false }
	defer func() { hasPublicKeyAuthForTest = nil }()

	status := conn.DeriveConnStatus()
	if status.CanAutoReconnect {
		t.Fatal("expected CanAutoReconnect=false when password auth is enabled by default")
	}
}

func TestCanAutoReconnect_NilAuthSettings_InteractiveNeeded(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)

	// Connection is known but auth settings are nil (not explicitly set).
	// SSH defaults: PasswordAuthentication=yes, KbdInteractiveAuthentication=yes.
	// So interactive auth is needed → canAutoReconnect=false (no publickey fallback).
	getConnectionConfigTestHook = func(c *SSHConn) (wconfig.ConnKeywords, bool) {
		// Return empty config — both SshPasswordAuthentication and SshKbdInteractiveAuthentication are nil
		return wconfig.ConnKeywords{}, true
	}
	defer func() { getConnectionConfigTestHook = nil }()
	hasPublicKeyAuthForTest = func(string) bool { return false }
	defer func() { hasPublicKeyAuthForTest = nil }()

	status := conn.DeriveConnStatus()
	if status.CanAutoReconnect {
		t.Fatal("expected CanAutoReconnect=false when auth settings are nil (SSH defaults to enabled)")
	}
}

func TestDeriveConnStatus_IncludesCanAutoReconnect(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	// No publickey in ssh config for this test (isolate the cached-password logic)
	hasPublicKeyAuthForTest = func(string) bool { return false }
	defer func() { hasPublicKeyAuthForTest = nil }()

	status := conn.DeriveConnStatus()
	// Connected with no cached password, no publickey → false
	if status.CanAutoReconnect {
		t.Fatal("expected CanAutoReconnect=false for connected without cached password")
	}

	// Cache password → true
	conn.cachePassword("test")
	status = conn.DeriveConnStatus()
	if !status.CanAutoReconnect {
		t.Fatal("expected CanAutoReconnect=true after caching password")
	}

	// Clear cache → false
	conn.clearCachedPassword()
	status = conn.DeriveConnStatus()
	if status.CanAutoReconnect {
		t.Fatal("expected CanAutoReconnect=false after clearing cache")
	}
}

// --- CanReconnectWithoutPrompt / authPromptState Tests ---

// makeTestConnWithPort creates a test conn with a unique port so parallel tests
// don't share the same conn object in clientControllerMap.
func makeTestConnWithPort(t *testing.T, port string, status string) *SSHConn {
	conn := &SSHConn{
		lock:             &sync.Mutex{},
		lifecycleLock:    &sync.Mutex{},
		Status:           status,
		ConnHealthStatus: ConnHealthStatus_Good,
		WshEnabled:       &atomic.Bool{},
		Opts:             &remote.SSHOpts{SSHHost: "testhost-" + port, SSHUser: "testuser", SSHPort: port},
	}
	globalLock.Lock()
	clientControllerMap[*conn.Opts] = conn
	globalLock.Unlock()
	return conn
}

// TestCanReconnectWithoutPrompt_FlagNone verifies that a conn whose last
// successful handshake used no prompt (authPromptNone) can auto-reconnect
// without re-checking ssh config.
func TestCanReconnectWithoutPrompt_FlagNone(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConnWithPort(t, "2301", Status_Disconnected)
	defer cleanupTestConn(conn)
	conn.authPromptState.Store(authPromptNone)
	// No cached password, no publickey in ssh config — flag alone should suffice
	hasPublicKeyAuthForTest = func(string) bool { return false }
	defer func() { hasPublicKeyAuthForTest = nil }()

	if !conn.canReconnectWithoutPromptLocked() {
		t.Fatal("expected canReconnectWithoutPromptLocked=true for authPromptNone")
	}
	if !CanReconnectWithoutPrompt(conn.GetName()) {
		t.Fatal("expected CanReconnectWithoutPrompt=true for authPromptNone")
	}
}

// TestCanReconnectWithoutPrompt_FlagUsed verifies that a conn whose last
// handshake required a prompt (authPromptUsed) cannot auto-reconnect
// (unless a password is cached).
func TestCanReconnectWithoutPrompt_FlagUsed(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConnWithPort(t, "2302", Status_Disconnected)
	defer cleanupTestConn(conn)
	conn.authPromptState.Store(authPromptUsed)
	hasPublicKeyAuthForTest = func(string) bool { return true }
	defer func() { hasPublicKeyAuthForTest = nil }()

	if conn.canReconnectWithoutPromptLocked() {
		t.Fatal("expected canReconnectWithoutPromptLocked=false for authPromptUsed without cached password")
	}
	// Caching a password makes it replayable — should return true even with flag=used
	conn.cachePassword("secret")
	if !conn.canReconnectWithoutPromptLocked() {
		t.Fatal("expected canReconnectWithoutPromptLocked=true for authPromptUsed with cached password")
	}
}

// TestCanReconnectWithoutPrompt_AuthFailed verifies that an auth-failed conn
// does not auto-reconnect (credential is wrong; retry won't help).
func TestCanReconnectWithoutPrompt_AuthFailed(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConnWithPort(t, "2303", Status_Error)
	defer cleanupTestConn(conn)
	conn.authPromptState.Store(authPromptNone) // prior connect was fine
	conn.WithLock(func() { conn.LastErrorCode = "auth-failed" })
	hasPublicKeyAuthForTest = func(string) bool { return true }
	defer func() { hasPublicKeyAuthForTest = nil }()

	if conn.canReconnectWithoutPromptLocked() {
		t.Fatal("expected canReconnectWithoutPromptLocked=false after auth-failed (even with flag=none and publickey)")
	}
}

// TestCanReconnectWithoutPrompt_PubkeyFallback verifies that when the flag is
// unknown (never connected), the ~/.ssh/config publickey fallback is used.
func TestCanReconnectWithoutPrompt_PubkeyFallback(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConnWithPort(t, "2304", Status_Disconnected)
	defer cleanupTestConn(conn)
	// authPromptState is 0 (unknown/default) — never connected
	hasPublicKeyAuthForTest = func(string) bool { return true }
	defer func() { hasPublicKeyAuthForTest = nil }()

	if !conn.canReconnectWithoutPromptLocked() {
		t.Fatal("expected canReconnectWithoutPromptLocked=true via publickey fallback (flag unknown, publickey available)")
	}
}

// TestCanReconnectWithoutPrompt_PubkeyFallbackNoKey verifies that when the
// flag is unknown and no publickey is available, auto-reconnect is skipped.
func TestCanReconnectWithoutPrompt_PubkeyFallbackNoKey(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConnWithPort(t, "2305", Status_Disconnected)
	defer cleanupTestConn(conn)
	// authPromptState is 0 (unknown/default)
	// Isolate from parallel tests that set getConnectionConfigTestHook: return
	// (nil, false) so connKeywordsAllowReconnect is not consulted.
	getConnectionConfigTestHook = func(c *SSHConn) (wconfig.ConnKeywords, bool) {
		return wconfig.ConnKeywords{}, false
	}
	defer func() { getConnectionConfigTestHook = nil }()
	hasPublicKeyAuthForTest = func(string) bool { return false }
	defer func() { hasPublicKeyAuthForTest = nil }()

	if conn.canReconnectWithoutPromptLocked() {
		t.Fatal("expected canReconnectWithoutPromptLocked=false when flag unknown and no publickey")
	}
}

// TestCanReconnectWithoutPrompt_PersistedAuthPromptUsed verifies that a cold-start
// connection seeded from connections.json conn:authpromptused=true does NOT
// auto-reconnect even when a publickey IdentityFile exists. This is the fix for
// password-auth hosts that wait one failed publickey retry before prompting.
func TestCanReconnectWithoutPrompt_PersistedAuthPromptUsed(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConnWithPort(t, "2310", Status_Init)
	defer cleanupTestConn(conn)
	// Simulate cold start: runtime flag unknown, but connections.json says the
	// last successful handshake needed an interactive prompt.
	used := true
	getConnectionConfigTestHook = func(c *SSHConn) (wconfig.ConnKeywords, bool) {
		return wconfig.ConnKeywords{ConnAuthPromptUsed: &used}, true
	}
	defer func() { getConnectionConfigTestHook = nil }()
	// Local IdentityFiles would make HasPublicKeyAuth true — the false positive.
	hasPublicKeyAuthForTest = func(string) bool { return true }
	defer func() { hasPublicKeyAuthForTest = nil }()

	if conn.canReconnectWithoutPromptLocked() {
		t.Fatal("expected canReconnectWithoutPromptLocked=false when conn:authpromptused=true is persisted")
	}
	if conn.authPromptState.Load() != authPromptUsed {
		t.Fatalf("expected authPromptState seeded to authPromptUsed, got %d", conn.authPromptState.Load())
	}
	if CanReconnectWithoutPrompt(conn.GetName()) {
		t.Fatal("expected CanReconnectWithoutPrompt=false for persisted authpromptused")
	}
}

// TestCanReconnectWithoutPrompt_PersistedAuthPromptNone verifies that a cold-start
// connection seeded from conn:authpromptused=false can auto-reconnect without a
// prompt (key-based hosts after upgrade).
func TestCanReconnectWithoutPrompt_PersistedAuthPromptNone(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConnWithPort(t, "2311", Status_Disconnected)
	defer cleanupTestConn(conn)
	used := false
	getConnectionConfigTestHook = func(c *SSHConn) (wconfig.ConnKeywords, bool) {
		return wconfig.ConnKeywords{ConnAuthPromptUsed: &used}, true
	}
	defer func() { getConnectionConfigTestHook = nil }()
	hasPublicKeyAuthForTest = func(string) bool { return false }
	defer func() { hasPublicKeyAuthForTest = nil }()

	if !conn.canReconnectWithoutPromptLocked() {
		t.Fatal("expected canReconnectWithoutPromptLocked=true when conn:authpromptused=false is persisted")
	}
	if conn.authPromptState.Load() != authPromptNone {
		t.Fatalf("expected authPromptState seeded to authPromptNone, got %d", conn.authPromptState.Load())
	}
}

// TestNeedsInteractiveAuth_FlagNone verifies that NeedsInteractiveAuth (used by
// startup reconnect to pick a timeout) returns false (no timeout needed) when
// the flag says no prompt was needed.
func TestNeedsInteractiveAuth_FlagNone(t *testing.T) {
	t.Parallel()
	conn := makeTestConnWithPort(t, "2306", Status_Disconnected)
	defer cleanupTestConn(conn)
	conn.authPromptState.Store(authPromptNone)
	defer conn.authPromptState.Store(authPromptUnknown)

	if NeedsInteractiveAuth(conn.GetName()) {
		t.Fatal("expected NeedsInteractiveAuth=false for authPromptNone (no timeout needed)")
	}
}

// TestNeedsInteractiveAuth_FlagUsed verifies that NeedsInteractiveAuth returns
// true (timeout needed for prompt) when the flag says a prompt was used.
func TestNeedsInteractiveAuth_FlagUsed(t *testing.T) {
	t.Parallel()
	conn := makeTestConnWithPort(t, "2307", Status_Disconnected)
	defer cleanupTestConn(conn)
	conn.authPromptState.Store(authPromptUsed)
	defer conn.authPromptState.Store(authPromptUnknown)

	if !NeedsInteractiveAuth(conn.GetName()) {
		t.Fatal("expected NeedsInteractiveAuth=true for authPromptUsed (timeout needed for prompt)")
	}
}

// TestNeedsInteractiveAuth_UnknownConservative verifies that when the flag is
// unknown (cold start), NeedsInteractiveAuth is conservative (returns true,
// generous timeout) even if a publickey is available — because a configured
// key may be passphrase-encrypted.
func TestNeedsInteractiveAuth_UnknownConservative(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConnWithPort(t, "2308", Status_Disconnected)
	defer cleanupTestConn(conn)
	// authPromptState is 0 (unknown)
	hasPublicKeyAuthForTest = func(string) bool { return true }
	defer func() { hasPublicKeyAuthForTest = nil }()

	if !NeedsInteractiveAuth(conn.GetName()) {
		t.Fatal("expected NeedsInteractiveAuth=true when flag unknown (conservative, generous timeout)")
	}
}

// --- CloseInvoluntary tests: cached password preservation ---

// TestCloseInvoluntary_PreservesCachedPassword verifies that CloseInvoluntary
// (used by stall auto-disconnect and HandleSystemResume) does NOT clear the
// cached password. This is the core fix for sleep/wake losing the cached
// password: an involuntary disconnect must preserve it so reconnect can reuse
// it silently.
func TestCloseInvoluntary_PreservesCachedPassword(t *testing.T) {
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	conn.cachePassword("secret123")
	if pw := conn.getCachedPassword(); pw == nil {
		t.Fatal("expected password to be cached before CloseInvoluntary")
	}

	conn.CloseInvoluntary()
	time.Sleep(100 * time.Millisecond)

	if pw := conn.getCachedPassword(); pw == nil {
		t.Fatal("expected cached password to be PRESERVED after CloseInvoluntary")
	} else if *pw != "secret123" {
		t.Fatalf("expected cached password 'secret123' to be preserved, got %q", *pw)
	}

	if status := conn.GetStatus(); status != Status_Disconnected {
		t.Fatalf("expected Status=Disconnected after CloseInvoluntary, got %s", status)
	}
}

// TestDisconnectOnStall_PreservesCachedPassword verifies that the stall
// auto-disconnect path (disconnectOnStall → CloseInvoluntary) preserves the
// cached password. This is the regression test for the sleep/wake bug: the
// stall monitor fires after a network drop, and previously Close() wiped the
// cached password, turning a reconnectable password connection into one that
// requires a prompt.
func TestDisconnectOnStall_PreservesCachedPassword(t *testing.T) {
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)
	cm := makeTestMonitor(conn)

	conn.cachePassword("stall-secret")
	if pw := conn.getCachedPassword(); pw == nil {
		t.Fatal("expected password to be cached before stall disconnect")
	}

	cm.disconnectOnStall()
	time.Sleep(100 * time.Millisecond)

	if status := conn.GetStatus(); status != Status_Disconnected {
		t.Fatalf("expected Status=Disconnected after stall disconnect, got %s", status)
	}
	if pw := conn.getCachedPassword(); pw == nil {
		t.Fatal("expected cached password to be PRESERVED after stall disconnect (CloseInvoluntary)")
	} else if *pw != "stall-secret" {
		t.Fatalf("expected cached password 'stall-secret' to be preserved, got %q", *pw)
	}
}

// TestClose_ClearsCachedPassword verifies that explicit Close() DOES clear the
// cached password (contrast with CloseInvoluntary above). Only involuntary
// disconnects preserve the cache; user-initiated disconnects wipe it.
func TestClose_ClearsCachedPassword(t *testing.T) {
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	conn.cachePassword("secret123")
	if pw := conn.getCachedPassword(); pw == nil {
		t.Fatal("expected password to be cached before Close")
	}

	conn.Close()
	time.Sleep(100 * time.Millisecond)

	if pw := conn.getCachedPassword(); pw != nil {
		t.Fatalf("expected cached password to be CLEARED after Close, got %q", *pw)
	}
	if status := conn.GetStatus(); status != Status_Disconnected {
		t.Fatalf("expected Status=Disconnected after Close, got %s", status)
	}
}

// --- UX-0.1 SuppressAutoReconnect tests ---

// TestClose_SetsSuppressAutoReconnect (0.1.1): user Disconnect sets sticky suppress.
func TestClose_SetsSuppressAutoReconnect(t *testing.T) {
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	if conn.IsSuppressAutoReconnect() {
		t.Fatal("expected suppress=false initially")
	}
	conn.Close()
	time.Sleep(50 * time.Millisecond)

	if !conn.IsSuppressAutoReconnect() {
		t.Fatal("expected SuppressAutoReconnect=true after user Close")
	}
	status := conn.DeriveConnStatus()
	if !status.SuppressAutoReconnect {
		t.Fatal("expected DeriveConnStatus.SuppressAutoReconnect=true")
	}
	if status.CanAutoReconnect {
		t.Fatal("expected CanAutoReconnect=false when suppress is set")
	}
}

// TestCloseInvoluntary_DoesNotSetSuppress (0.1.3): stall path must not suppress.
func TestCloseInvoluntary_DoesNotSetSuppress(t *testing.T) {
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	conn.cachePassword("keep-me")
	conn.CloseInvoluntary()
	time.Sleep(50 * time.Millisecond)

	if conn.IsSuppressAutoReconnect() {
		t.Fatal("expected SuppressAutoReconnect=false after CloseInvoluntary")
	}
	if pw := conn.getCachedPassword(); pw == nil {
		t.Fatal("expected password preserved after CloseInvoluntary")
	}
}

// TestEnsureConnection_NoopWhenSuppressed (0.1.1 visibility gate).
func TestEnsureConnection_NoopWhenSuppressed(t *testing.T) {
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)
	conn.SetSuppressAutoReconnect(true)

	called := false
	prev := connectInternalTestHook
	connectInternalTestHook = func(c *SSHConn, ctx context.Context, flags *wconfig.ConnKeywords) error {
		called = true
		return nil
	}
	defer func() { connectInternalTestHook = prev }()

	err := EnsureConnection(context.Background(), conn.GetName())
	if err != nil {
		t.Fatalf("expected nil from suppressed EnsureConnection, got %v", err)
	}
	if called {
		t.Fatal("EnsureConnection must not call Connect when suppress is set")
	}
}

// TestAttemptReconnect_ErrorsWhenSuppressed verifies AttemptReconnect returns
// ErrAutoReconnectSuppressed (sentinel) when suppress is set — H2.
func TestAttemptReconnect_ErrorsWhenSuppressed(t *testing.T) {
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)
	conn.SetSuppressAutoReconnect(true)

	err := AttemptReconnect(context.Background(), conn.GetName())
	if err == nil {
		t.Fatal("expected error from suppressed AttemptReconnect")
	}
	if !errors.Is(err, ErrAutoReconnectSuppressed) {
		t.Fatalf("expected errors.Is(err, ErrAutoReconnectSuppressed), got %v", err)
	}
}

// TestPauseAutoReconnect_ClearsReconnectStateAfterSimulatedAttempt (H1/M2):
// after a failed attempt sets countdown state, Pause must clear it and keep
// it clear (suppress blocks CanAutoReconnect / further auto attempts).
func TestPauseAutoReconnect_ClearsReconnectStateAfterSimulatedAttempt(t *testing.T) {
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)
	conn.cachePassword("still-here")

	// Simulate scheduler mid-failure writing countdown state.
	conn.SetReconnectState(2, time.Now().Add(5*time.Second).UnixMilli(), "dial timeout")
	status := conn.DeriveConnStatus()
	if status.ReconnectAttempt != 2 || status.ReconnectNextAttempt == 0 {
		t.Fatalf("precondition: expected reconnect countdown state, got attempt=%d next=%d",
			status.ReconnectAttempt, status.ReconnectNextAttempt)
	}

	conn.PauseAutoReconnect()

	// After pause: suppress on, countdown cleared, password kept.
	status = conn.DeriveConnStatus()
	if !status.SuppressAutoReconnect {
		t.Fatal("expected suppress after Pause")
	}
	if status.ReconnectAttempt != 0 || status.ReconnectNextAttempt != 0 || status.ReconnectError != "" {
		t.Fatalf("expected reconnect state cleared after Pause, got attempt=%d next=%d err=%q",
			status.ReconnectAttempt, status.ReconnectNextAttempt, status.ReconnectError)
	}
	if status.CanAutoReconnect {
		t.Fatal("expected CanAutoReconnect=false after Pause")
	}
	if pw := conn.getCachedPassword(); pw == nil || *pw != "still-here" {
		t.Fatal("expected password preserved after Pause")
	}

	// AttemptReconnect must return the sentinel (scheduler clean-stop path).
	err := AttemptReconnect(context.Background(), conn.GetName())
	if !errors.Is(err, ErrAutoReconnectSuppressed) {
		t.Fatalf("expected ErrAutoReconnectSuppressed after Pause, got %v", err)
	}
	// Reconnect state must still be clear after the suppressed attempt.
	status = conn.DeriveConnStatus()
	if status.ReconnectAttempt != 0 || status.ReconnectNextAttempt != 0 {
		t.Fatalf("reconnect state re-armed after suppressed AttemptReconnect: attempt=%d next=%d",
			status.ReconnectAttempt, status.ReconnectNextAttempt)
	}
}

// TestClose_InvokesOnUserSuppressCallback (M1): Close fires the registered
// callback so jobcontroller can stop the scheduler without an import cycle.
func TestClose_InvokesOnUserSuppressCallback(t *testing.T) {
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	var calledName string
	prev := OnUserSuppressAutoReconnect
	OnUserSuppressAutoReconnect = func(name string) { calledName = name }
	defer func() { OnUserSuppressAutoReconnect = prev }()

	conn.Close()
	time.Sleep(50 * time.Millisecond)

	if calledName != conn.GetName() {
		t.Fatalf("expected OnUserSuppressAutoReconnect(%q), got %q", conn.GetName(), calledName)
	}
}

// TestCloseInvoluntary_DoesNotInvokeOnUserSuppressCallback.
func TestCloseInvoluntary_DoesNotInvokeOnUserSuppressCallback(t *testing.T) {
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)

	called := false
	prev := OnUserSuppressAutoReconnect
	OnUserSuppressAutoReconnect = func(name string) { called = true }
	defer func() { OnUserSuppressAutoReconnect = prev }()

	conn.CloseInvoluntary()
	time.Sleep(50 * time.Millisecond)

	if called {
		t.Fatal("CloseInvoluntary must not invoke OnUserSuppressAutoReconnect")
	}
}

// --- UX-2.1 hysteresis tests: no red overlay flash for brief flaps ---

// TestShouldDelayDisconnectEvent verifies the hysteresis gate: involuntary
// disconnects defer the disconnected event only when auto-reconnect is possible
// and not suppressed. User-suppressed, interactive-auth, and permanent-error
// connections report immediately. (UX-2.1)
func TestShouldDelayDisconnectEvent(t *testing.T) {
	t.Run("agent-based conn delays", func(t *testing.T) {
		conn := makeTestConn(Status_Connected)
		defer cleanupTestConn(conn)
		conn.authPromptState.Store(authPromptNone)
		if !conn.shouldDelayDisconnectEvent() {
			t.Fatal("expected hysteresis for auto-reconnectable conn")
		}
	})

	t.Run("suppressed conn never delays", func(t *testing.T) {
		conn := makeTestConn(Status_Connected)
		defer cleanupTestConn(conn)
		conn.authPromptState.Store(authPromptNone)
		conn.SetSuppressAutoReconnect(true)
		if conn.shouldDelayDisconnectEvent() {
			t.Fatal("expected no hysteresis when auto-reconnect suppressed")
		}
	})

	t.Run("interactive-auth conn does not delay", func(t *testing.T) {
		conn := makeTestConn(Status_Connected)
		defer cleanupTestConn(conn)
		conn.authPromptState.Store(authPromptUsed)
		if conn.shouldDelayDisconnectEvent() {
			t.Fatal("expected no hysteresis for interactive-auth conn without cached password")
		}
	})

	t.Run("permanent host-key conn does not delay", func(t *testing.T) {
		conn := makeTestConn(Status_Connected)
		defer cleanupTestConn(conn)
		conn.authPromptState.Store(authPromptNone)
		conn.WithLock(func() { conn.LastErrorCode = remote.ConnErrCode_HostKeyChanged })
		if conn.shouldDelayDisconnectEvent() {
			t.Fatal("expected no hysteresis after permanent host-key error")
		}
	})
}

// TestCloseInvoluntary_Hysteresis_SuppressesEventOnReconnect verifies that an
// involuntary disconnect on an auto-reconnectable connection does NOT publish a
// disconnected connchange event when the connection re-establishes within the
// hysteresis window. (UX-2.1)
func TestCloseInvoluntary_Hysteresis_SuppressesEventOnReconnect(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	origHysteresis := ReconnectHysteresisDuration
	ReconnectHysteresisDuration = 300 * time.Millisecond
	defer func() { ReconnectHysteresisDuration = origHysteresis }()

	conn := makeUniqueTestConn("hysuppress-host", Status_Connected)
	defer cleanupTestConn(conn)
	conn.authPromptState.Store(authPromptNone)

	obs, unsubscribe := observeConnEvents(t, conn.GetName())
	defer unsubscribe()

	done := make(chan struct{})
	go func() {
		defer close(done)
		conn.CloseInvoluntary()
	}()

	// Status flips to Disconnected synchronously even though the event is
	// deferred to the hysteresis window.
	waitForStatus(t, conn, Status_Disconnected)

	// Simulate a reconnect within the hysteresis window.
	clientB, _ := newMockSSHClient()
	conn.WithLock(func() {
		conn.Client = clientB
		conn.Status = Status_Connected
	})

	select {
	case <-done:
	case <-time.After(5 * time.Second):
		t.Fatal("closeInternal did not return")
	}

	// Wait past the hysteresis window so the deferred-decision goroutine runs.
	time.Sleep(2 * ReconnectHysteresisDuration)
	if obs.disconnectedCount() != 0 {
		t.Fatalf("expected no disconnected event after reconnect within window, got %d", obs.disconnectedCount())
	}
	if conn.GetStatus() != Status_Connected {
		t.Fatalf("expected Status=Connected, got %s", conn.GetStatus())
	}
}

// TestCloseInvoluntary_Hysteresis_FiresDelayedEvent verifies that when no
// reconnect happens during the window, the disconnected event is published
// (delayed by the hysteresis duration) and the status is Disconnected. (UX-2.1)
func TestCloseInvoluntary_Hysteresis_FiresDelayedEvent(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	origHysteresis := ReconnectHysteresisDuration
	ReconnectHysteresisDuration = 100 * time.Millisecond
	defer func() { ReconnectHysteresisDuration = origHysteresis }()

	conn := makeUniqueTestConn("hydelay-host", Status_Connected)
	defer cleanupTestConn(conn)
	conn.authPromptState.Store(authPromptNone)

	obs, unsubscribe := observeConnEvents(t, conn.GetName())
	defer unsubscribe()

	done := make(chan struct{})
	go func() {
		defer close(done)
		conn.CloseInvoluntary()
	}()

	deadline := time.Now().Add(3 * time.Second)
	for time.Now().Before(deadline) {
		if obs.disconnectedCount() > 0 {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	if obs.disconnectedCount() != 1 {
		t.Fatalf("expected exactly one delayed disconnected event, got %d", obs.disconnectedCount())
	}
	if conn.GetStatus() != Status_Disconnected {
		t.Fatalf("expected Status=Disconnected, got %s", conn.GetStatus())
	}
	// Join the closeInternal goroutine so the deferred ReconnectHysteresisDuration
	// restore is ordered after its read of the global (race-detector hygiene).
	<-done
}

// TestClose_DeliversImmediateEvent verifies user-initiated Disconnect stays
// immediate: Close() publishes the disconnected event synchronously (no
// hysteresis) and sets the sticky suppress flag. (UX-2.1 constraint)
func TestClose_DeliversImmediateEvent(t *testing.T) {
	conn := makeUniqueTestConn("hyuserclose-host", Status_Connected)
	defer cleanupTestConn(conn)
	conn.authPromptState.Store(authPromptNone)

	obs, unsubscribe := observeConnEvents(t, conn.GetName())
	defer unsubscribe()

	err := conn.Close()
	if err != nil {
		t.Fatalf("Close returned error: %v", err)
	}
	if obs.disconnectedCount() != 1 {
		t.Fatalf("expected exactly one immediate disconnected event, got %d", obs.disconnectedCount())
	}
	if conn.GetStatus() != Status_Disconnected {
		t.Fatalf("expected Status=Disconnected, got %s", conn.GetStatus())
	}
	if !conn.IsSuppressAutoReconnect() {
		t.Fatal("expected SuppressAutoReconnect after user Close")
	}
}

// TestWaitForDisconnect_Hysteresis_SuppressesEventOnReconnect verifies the
// client-Wait disconnect path: when auto-reconnect is possible, the disconnect
// event is deferred, and if a new connection is established within the window
// the event is suppressed entirely (no disconnected flash). (UX-2.1)
func TestWaitForDisconnect_Hysteresis_SuppressesEventOnReconnect(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	origHysteresis := ReconnectHysteresisDuration
	ReconnectHysteresisDuration = 300 * time.Millisecond
	defer func() { ReconnectHysteresisDuration = origHysteresis }()

	conn := makeUniqueTestConn("hywait-host", Status_Connected)
	defer cleanupTestConn(conn)
	conn.authPromptState.Store(authPromptNone)

	obs, unsubscribe := observeConnEvents(t, conn.GetName())
	defer unsubscribe()

	clientA, mockConnA := newMockSSHClient()
	conn.WithLock(func() {
		conn.Client = clientA
	})

	wfdDone := make(chan struct{})
	go func() {
		defer close(wfdDone)
		conn.waitForDisconnect()
	}()
	runtime.Gosched()
	time.Sleep(10 * time.Millisecond)

	// Close the old client so Wait() returns; the hysteresis path flips status
	// to Disconnected but must NOT publish the event yet.
	mockConnA.Close()
	waitForStatus(t, conn, Status_Disconnected)

	// Simulate a reconnect within the hysteresis window.
	clientB, _ := newMockSSHClient()
	conn.WithLock(func() {
		conn.Client = clientB
		conn.Status = Status_Connected
	})

	select {
	case <-wfdDone:
	case <-time.After(5 * time.Second):
		t.Fatal("waitForDisconnect did not finish")
	}
	// Wait past the window so the deferred-decision goroutine runs.
	time.Sleep(2 * ReconnectHysteresisDuration)

	if obs.disconnectedCount() != 0 {
		t.Fatalf("expected no disconnected event after reconnect within window, got %d", obs.disconnectedCount())
	}
	if conn.GetStatus() != Status_Connected {
		t.Fatalf("expected Status=Connected, got %s", conn.GetStatus())
	}
}

// TestConnect_ClearsSuppress (0.1.2): explicit Connect clears the flag.
func TestConnect_ClearsSuppress(t *testing.T) {
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)
	conn.SetSuppressAutoReconnect(true)

	prev := connectInternalTestHook
	connectInternalTestHook = func(c *SSHConn, ctx context.Context, flags *wconfig.ConnKeywords) error {
		return nil
	}
	defer func() { connectInternalTestHook = prev }()

	err := conn.Connect(context.Background(), &wconfig.ConnKeywords{})
	if err != nil {
		t.Fatalf("Connect failed: %v", err)
	}
	if conn.IsSuppressAutoReconnect() {
		t.Fatal("expected suppress cleared after explicit Connect")
	}
}

// TestPauseAutoReconnect_KeepsPassword (0.5.4): Stop auto-retry keeps cache.
func TestPauseAutoReconnect_KeepsPassword(t *testing.T) {
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)

	conn.cachePassword("cached-secret")
	conn.WithLock(func() {
		conn.ReconnectAttempt = 3
		conn.ReconnectNextAttempt = time.Now().Add(5 * time.Second).UnixMilli()
		conn.ReconnectError = "dial timeout"
	})

	conn.PauseAutoReconnect()

	if !conn.IsSuppressAutoReconnect() {
		t.Fatal("expected suppress set after PauseAutoReconnect")
	}
	if pw := conn.getCachedPassword(); pw == nil || *pw != "cached-secret" {
		t.Fatal("expected password preserved after PauseAutoReconnect")
	}
	status := conn.DeriveConnStatus()
	if status.ReconnectAttempt != 0 || status.ReconnectNextAttempt != 0 {
		t.Fatalf("expected reconnect state cleared, got attempt=%d next=%d",
			status.ReconnectAttempt, status.ReconnectNextAttempt)
	}
	if status.CanAutoReconnect {
		t.Fatal("expected CanAutoReconnect=false after PauseAutoReconnect")
	}
}

// TestCanAutoReconnect_FalseForPermanentError (UX-0.4).
func TestCanAutoReconnect_FalseForPermanentError(t *testing.T) {
	conn := makeTestConn(Status_Error)
	defer cleanupTestConn(conn)

	// Cached password would normally allow reconnect; permanent error blocks it.
	conn.cachePassword("x")
	conn.WithLock(func() {
		conn.LastErrorCode = remote.ConnErrCode_HostKeyChanged
	})
	status := conn.DeriveConnStatus()
	if status.CanAutoReconnect {
		t.Fatal("expected CanAutoReconnect=false for hostkey-changed")
	}
}

// TestCanAutoReconnect_FalseForUserCancelled (UX-0.5 password Cancel sticky).
func TestCanAutoReconnect_FalseForUserCancelled(t *testing.T) {
	conn := makeTestConn(Status_Error)
	defer cleanupTestConn(conn)
	conn.WithLock(func() {
		conn.LastErrorCode = remote.ConnErrCode_UserCancelled
		conn.SuppressAutoReconnect = true
	})
	status := conn.DeriveConnStatus()
	if status.CanAutoReconnect {
		t.Fatal("expected CanAutoReconnect=false after password cancel")
	}
	if !status.SuppressAutoReconnect {
		t.Fatal("expected SuppressAutoReconnect exposed in status")
	}
}

// TestDeriveConnStatus_ExposesConnectCount verifies that DeriveConnStatus
// exposes ConnectCount and LastConnectTime fields in the returned ConnStatus.
func TestDeriveConnStatus_ExposesConnectCount(t *testing.T) {
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)

	conn.WithLock(func() {
		conn.ConnectCount = 42
		conn.LastConnectTime = 1234567890000
	})

	status := conn.DeriveConnStatus()
	if status.ConnectCount != 42 {
		t.Fatalf("expected ConnectCount=42, got %d", status.ConnectCount)
	}
	if status.LastConnectTime != 1234567890000 {
		t.Fatalf("expected LastConnectTime=1234567890000, got %d", status.LastConnectTime)
	}
}

// TestConnectCount_PersistenceRoundTrip verifies that ConnConnectCount can be
// marshaled/unmarshaled correctly via JSON (the persistence format).
func TestConnectCount_PersistenceRoundTrip(t *testing.T) {
	// Verify ConnKeywords has the ConnConnectCount field with correct JSON tag
	keywords := wconfig.ConnKeywords{
		ConnConnectCount: func() *int64 { v := int64(7); return &v }(),
	}

	// Marshal and check the JSON contains the right key
	data, err := json.Marshal(keywords)
	if err != nil {
		t.Fatalf("error marshaling ConnKeywords: %v", err)
	}

	// Check that conn:connectcount is in the JSON
	if !bytes.Contains(data, []byte("conn:connectcount")) {
		t.Fatalf("expected conn:connectcount in JSON, got: %s", string(data))
	}
	if !bytes.Contains(data, []byte("7")) {
		t.Fatalf("expected value 7 in JSON, got: %s", string(data))
	}

	// Unmarshal back and verify
	var keywords2 wconfig.ConnKeywords
	if err := json.Unmarshal(data, &keywords2); err != nil {
		t.Fatalf("error unmarshaling ConnKeywords: %v", err)
	}
	if keywords2.ConnConnectCount == nil {
		t.Fatal("expected ConnConnectCount to be non-nil after unmarshal")
	}
	if *keywords2.ConnConnectCount != 7 {
		t.Fatalf("expected ConnConnectCount=7, got %d", *keywords2.ConnConnectCount)
	}
}

// TestConnectCount_ZeroByDefault verifies that a newly created SSHConn
// has ConnectCount=0 by default.
func TestConnectCount_ZeroByDefault(t *testing.T) {
	conn := makeTestConn(Status_Init)
	defer cleanupTestConn(conn)

	if conn.ConnectCount != 0 {
		t.Fatalf("expected ConnectCount=0 for new connection, got %d", conn.ConnectCount)
	}
}

// TestRecordConnectionUsage_IncrementsCount verifies that intentional usage
// (CreateTab path) bumps ConnectCount without going through Connect().
func TestRecordConnectionUsage_IncrementsCount(t *testing.T) {
	testOpts := &remote.SSHOpts{SSHHost: "usage-count-test-host", SSHUser: "u", SSHPort: "2222"}
	conn := GetConn(testOpts)
	if conn.ConnectCount != 0 {
		t.Fatalf("expected ConnectCount=0 initially, got %d", conn.ConnectCount)
	}
	RecordConnectionUsage(conn.GetName())
	if conn.ConnectCount != 1 {
		t.Fatalf("expected ConnectCount=1 after RecordConnectionUsage, got %d", conn.ConnectCount)
	}
	if conn.LastConnectTime == 0 {
		t.Fatal("expected LastConnectTime set after RecordConnectionUsage")
	}
	RecordConnectionUsage(conn.GetName())
	if conn.ConnectCount != 2 {
		t.Fatalf("expected ConnectCount=2 after second usage, got %d", conn.ConnectCount)
	}
}

// TestRecordConnectionUsage_SkipsLocal verifies local connections are not tracked.
func TestRecordConnectionUsage_SkipsLocal(t *testing.T) {
	RecordConnectionUsage("")
	RecordConnectionUsage("local")
	RecordConnectionUsage("local:default")
	// no panic / no controller created for empty name
}

// TestConnect_ParentContextCancel_DoesNotSuppress: scheduler/Ensure timeouts must
// NOT set sticky suppress (regression — was freezing auto-retry on all hosts).
func TestConnect_ParentContextCancel_DoesNotSuppress(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConnWithPort(t, "2401", Status_Init)
	defer cleanupTestConn(conn)
	conn.authPromptState.Store(authPromptNone)

	connectInternalTestHook = func(c *SSHConn, ctx context.Context, flags *wconfig.ConnKeywords) error {
		<-ctx.Done()
		return ctx.Err()
	}
	defer func() { connectInternalTestHook = nil }()

	ctx, cancel := context.WithCancel(context.Background())
	// Cancel parent shortly after Connect starts (simulates Ensure/scheduler timeout).
	go func() {
		time.Sleep(20 * time.Millisecond)
		cancel()
	}()
	_ = conn.Connect(ctx, &wconfig.ConnKeywords{})

	if conn.IsSuppressAutoReconnect() {
		t.Fatal("parent context cancel must NOT set SuppressAutoReconnect")
	}
}

// TestConnect_UserAbort_SetsSuppress: AbortConnect during Connect sets suppress.
func TestConnect_UserAbort_SetsSuppress(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConnWithPort(t, "2402", Status_Init)
	defer cleanupTestConn(conn)
	conn.authPromptState.Store(authPromptNone)

	started := make(chan struct{})
	connectInternalTestHook = func(c *SSHConn, ctx context.Context, flags *wconfig.ConnKeywords) error {
		close(started)
		<-ctx.Done()
		return ctx.Err()
	}
	defer func() { connectInternalTestHook = nil }()

	done := make(chan struct{})
	go func() {
		defer close(done)
		_ = conn.Connect(context.Background(), &wconfig.ConnKeywords{})
	}()
	<-started
	conn.AbortConnect()
	<-done

	if !conn.IsSuppressAutoReconnect() {
		t.Fatal("expected SuppressAutoReconnect after user AbortConnect")
	}
}

// TestForceReconnect_StalledClosesAndConnects: UX-1.3 stall path tears down and reconnects
// while preserving the password cache.
func TestForceReconnect_StalledClosesAndConnects(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)
	conn.WithLock(func() {
		conn.ConnHealthStatus = ConnHealthStatus_Stalled
	})
	conn.cachePassword("force-secret")

	connectInternalTestHook = func(c *SSHConn, ctx context.Context, flags *wconfig.ConnKeywords) error {
		return nil
	}
	defer func() { connectInternalTestHook = nil }()

	err := conn.ForceReconnect(context.Background(), &wconfig.ConnKeywords{})
	if err != nil {
		t.Fatalf("ForceReconnect: %v", err)
	}
	if conn.GetStatus() != Status_Connected {
		t.Fatalf("expected Connected after ForceReconnect, got %s", conn.GetStatus())
	}
	if pw := conn.getCachedPassword(); pw == nil || *pw != "force-secret" {
		t.Fatal("expected password cache preserved across ForceReconnect")
	}
}

// TestForceReconnect_HealthyConnectedNoOp: second Force / double-click after heal must not
// tear down a healthy session (Issue 5).
func TestForceReconnect_HealthyConnectedNoOp(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)
	// ConnHealthStatus_Good by default

	called := false
	connectInternalTestHook = func(c *SSHConn, ctx context.Context, flags *wconfig.ConnKeywords) error {
		called = true
		return nil
	}
	defer func() { connectInternalTestHook = nil }()

	err := conn.ForceReconnect(context.Background(), &wconfig.ConnKeywords{})
	if err != nil {
		t.Fatalf("ForceReconnect: %v", err)
	}
	if called {
		t.Fatal("ForceReconnect must no-op when already Connected and not stalled")
	}
	if conn.GetStatus() != Status_Connected {
		t.Fatalf("expected status still Connected, got %s", conn.GetStatus())
	}
}

// TestForceReconnect_HoldsLockSoSchedulerCannotWinRace: while ForceReconnect holds
// lifecycleLock through close+connect, AttemptReconnect must wait (not fail with
// "already connecting/connected") and succeed when Force finishes (Issue 1).
func TestForceReconnect_HoldsLockSoSchedulerCannotWinRace(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConn(Status_Connected)
	defer cleanupTestConn(conn)
	conn.WithLock(func() {
		conn.ConnHealthStatus = ConnHealthStatus_Stalled
	})

	started := make(chan struct{})
	release := make(chan struct{})
	connectInternalTestHook = func(c *SSHConn, ctx context.Context, flags *wconfig.ConnKeywords) error {
		close(started)
		<-release
		return nil
	}
	defer func() { connectInternalTestHook = nil }()

	forceDone := make(chan error, 1)
	go func() {
		forceDone <- conn.ForceReconnect(context.Background(), &wconfig.ConnKeywords{})
	}()
	<-started

	// Force is mid-connect holding lifecycleLock; status is Connecting.
	if status := conn.GetStatus(); status != Status_Connecting {
		t.Fatalf("expected Connecting during Force, got %s", status)
	}

	attemptDone := make(chan error, 1)
	go func() {
		ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
		defer cancel()
		attemptDone <- AttemptReconnect(ctx, conn.GetName())
	}()

	// Let AttemptReconnect observe Connecting and enter WaitForConnect.
	time.Sleep(50 * time.Millisecond)
	close(release)

	if err := <-forceDone; err != nil {
		t.Fatalf("ForceReconnect: %v", err)
	}
	if err := <-attemptDone; err != nil {
		t.Fatalf("AttemptReconnect raced Force and failed: %v", err)
	}
	if conn.GetStatus() != Status_Connected {
		t.Fatalf("expected Connected, got %s", conn.GetStatus())
	}
}

// TestAttemptReconnect_WaitsWhenConnecting: concurrent Connect in progress is not
// treated as a hard failure by the scheduler path.
func TestAttemptReconnect_WaitsWhenConnecting(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	conn := makeTestConn(Status_Disconnected)
	defer cleanupTestConn(conn)

	started := make(chan struct{})
	release := make(chan struct{})
	connectInternalTestHook = func(c *SSHConn, ctx context.Context, flags *wconfig.ConnKeywords) error {
		close(started)
		<-release
		return nil
	}
	defer func() { connectInternalTestHook = nil }()

	connectDone := make(chan error, 1)
	go func() {
		connectDone <- conn.Connect(context.Background(), &wconfig.ConnKeywords{})
	}()
	<-started

	attemptDone := make(chan error, 1)
	go func() {
		ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
		defer cancel()
		attemptDone <- AttemptReconnect(ctx, conn.GetName())
	}()
	time.Sleep(50 * time.Millisecond)
	close(release)

	if err := <-connectDone; err != nil {
		t.Fatalf("Connect: %v", err)
	}
	if err := <-attemptDone; err != nil {
		t.Fatalf("AttemptReconnect while Connecting: %v", err)
	}
}
