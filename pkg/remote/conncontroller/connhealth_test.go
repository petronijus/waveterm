// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

package conncontroller

import (
	"errors"
	"sync/atomic"
	"testing"
	"time"

	"github.com/wavetermdev/waveterm/pkg/wconfig"
	"golang.org/x/crypto/ssh"
)

// keepAliveConn answers keepalives (with a refusal, as sshd does) unless it is silent
type keepAliveConn struct {
	*mockConn
	silent atomic.Bool
	probes atomic.Int32
}

func (c *keepAliveConn) SendRequest(name string, wantReply bool, payload []byte) (bool, []byte, error) {
	c.probes.Add(1)
	if c.silent.Load() {
		<-c.closeCh
		return false, nil, errors.New("closed")
	}
	time.Sleep(30 * time.Millisecond)
	return false, nil, nil
}

func startMonitoredConn(t *testing.T, host string) (*SSHConn, *keepAliveConn) {
	t.Helper()
	conn := makeUniqueTestConn(host, Status_Connected)
	transport := &keepAliveConn{mockConn: newMockConn()}
	client := ssh.NewClient(transport, make(chan ssh.NewChannel), make(chan *ssh.Request))
	conn.WithLock(func() {
		conn.Client = client
		conn.Monitor = MakeConnMonitor(conn, client)
	})
	t.Cleanup(func() {
		conn.GetMonitor().Close()
		transport.Close()
		cleanupTestConn(conn)
	})
	return conn, transport
}

func waitForHealth(conn *SSHConn, status string, timeout time.Duration) bool {
	for deadline := time.Now().Add(timeout); time.Now().Before(deadline); time.Sleep(5 * time.Millisecond) {
		if conn.GetConnHealthStatus() == status {
			return true
		}
	}
	return false
}

// without wsh no output reaches the monitor, only the answers to its own probes do
func TestTypingWithoutWshKeepsTheConnectionHealthy(t *testing.T) {
	t.Parallel()
	conn, transport := startMonitoredConn(t, "health-typing-host")
	stopTyping := time.Now().Add(1500 * time.Millisecond)
	for time.Now().Before(stopTyping) {
		conn.GetMonitor().NotifyInput()
		if waitForHealth(conn, ConnHealthStatus_Degraded, 50*time.Millisecond) {
			t.Fatal("a healthy connection became degraded while typing")
		}
	}
	if waitForHealth(conn, ConnHealthStatus_Degraded, 1500*time.Millisecond) {
		t.Fatal("a healthy connection became degraded after typing")
	}
	if probes := transport.probes.Load(); probes == 0 || probes > 6 {
		t.Fatalf("expected about one probe a second, got %d", probes)
	}
}

func TestUnansweredInputDegradesTheConnection(t *testing.T) {
	t.Parallel()
	conn, transport := startMonitoredConn(t, "health-silent-host")
	transport.silent.Store(true)
	conn.GetMonitor().NotifyInput()
	if !waitForHealth(conn, ConnHealthStatus_Degraded, 3*time.Second) {
		t.Fatal("expected a connection that does not answer to be degraded")
	}
}

func TestCanUseWsh(t *testing.T) {
	reconnectTestMu.Lock()
	defer reconnectTestMu.Unlock()
	var setting *bool
	getConnectionConfigTestHook = func(*SSHConn) (wconfig.ConnKeywords, bool) {
		return wconfig.ConnKeywords{ConnWshEnabled: setting}, true
	}
	defer func() { getConnectionConfigTestHook = nil }()
	conn := makeUniqueTestConn("can-use-wsh-host", Status_Init)
	defer cleanupTestConn(conn)
	allowed, refused := true, false

	for _, test := range []struct {
		status  string
		live    bool
		setting *bool
		want    bool
	}{
		{Status_Init, false, &allowed, true},
		{Status_Init, false, &refused, false},
		{Status_Connected, false, &allowed, false},
		{Status_Connected, true, &refused, true},
		{Status_Disconnected, false, &allowed, true},
		{Status_Disconnected, false, &refused, false},
	} {
		setting = test.setting
		conn.WshEnabled.Store(test.live)
		conn.WithLock(func() { conn.Status = test.status })
		if got := CanUseWsh(conn.GetName()); got != test.want {
			t.Errorf("status %s, wsh running %v, allowed in config %v: got %v", test.status, test.live, *test.setting, got)
		}
	}
}
