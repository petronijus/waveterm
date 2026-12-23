// Copyright 2025, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

package conncontroller

import (
	"context"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"log"
	"net"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/kevinburke/ssh_config"
	"github.com/skeema/knownhosts"
	"github.com/wavetermdev/waveterm/pkg/blocklogger"
	"github.com/wavetermdev/waveterm/pkg/genconn"
	"github.com/wavetermdev/waveterm/pkg/panichandler"
	"github.com/wavetermdev/waveterm/pkg/remote"
	"github.com/wavetermdev/waveterm/pkg/telemetry"
	"github.com/wavetermdev/waveterm/pkg/telemetry/telemetrydata"
	"github.com/wavetermdev/waveterm/pkg/userinput"
	"github.com/wavetermdev/waveterm/pkg/util/envutil"
	"github.com/wavetermdev/waveterm/pkg/util/shellutil"
	"github.com/wavetermdev/waveterm/pkg/util/utilfn"
	"github.com/wavetermdev/waveterm/pkg/wavebase"
	"github.com/wavetermdev/waveterm/pkg/waveobj"
	"github.com/wavetermdev/waveterm/pkg/wconfig"
	"github.com/wavetermdev/waveterm/pkg/wps"
	"github.com/wavetermdev/waveterm/pkg/wshrpc"
	"github.com/wavetermdev/waveterm/pkg/wshrpc/wshclient"
	"github.com/wavetermdev/waveterm/pkg/wshutil"
	"github.com/wavetermdev/waveterm/pkg/wstore"
	"golang.org/x/crypto/ssh"
	"golang.org/x/mod/semver"
)

const (
	Status_Init         = "init"
	Status_Connecting   = "connecting"
	Status_Connected    = "connected"
	Status_Disconnected = "disconnected"
	Status_Error        = "error"
)

const (
	NoWshCode_Disabled              = "disabled"
	NoWshCode_PermissionError       = "permission-error"
	NoWshCode_UserDeclined          = "user-declined"
	NoWshCode_DomainSocketError     = "domainsocket-error"
	NoWshCode_ConnServerStartError  = "connserver-start-error"
	NoWshCode_InstallError          = "install-error"
	NoWshCode_PostInstallStartError = "postinstall-start-error"
	NoWshCode_InstallVerifyError    = "install-verify-error"
)

const (
	ConnHealthStatus_Good     = "good"
	ConnHealthStatus_Degraded = "degraded"
	ConnHealthStatus_Stalled  = "stalled"
)

// authPromptState values for SSHConn.authPromptState. Records whether the last
// successful SSH handshake required an interactive user prompt.
const (
	authPromptUnknown = 0 // never connected, or cleared after an auth failure
	authPromptNone    = 1 // last successful connect used no interactive prompt (replayable)
	authPromptUsed    = 2 // last successful connect used an interactive prompt (password/passphrase/kbd)
)

// ReconnectHysteresisDuration is the delay before propagating a disconnect event
// when auto-reconnect is possible. Sub-second Wi-Fi flaps are suppressed: if the
// connection comes back within this window, the disconnect event is never
// published and no overlay flash occurs. A var (not a const) so tests can
// shorten the window. (UX-2.1)
var ReconnectHysteresisDuration = 1500 * time.Millisecond

var globalLock = &sync.Mutex{}
var clientControllerMap = make(map[remote.SSHOpts]*SSHConn)
var activeConnCounter = &atomic.Int32{}

// test hook for connectInternal — allows mocking SSH connection in tests
var connectInternalTestHook func(conn *SSHConn, ctx context.Context, connFlags *wconfig.ConnKeywords) error

// test hook for getConnectionConfig — allows mocking per-connection settings in tests
var getConnectionConfigTestHook func(conn *SSHConn) (wconfig.ConnKeywords, bool)

// ErrAutoReconnectSuppressed is returned by AttemptReconnect when the sticky
// SuppressAutoReconnect flag is set (user Disconnect, Stop auto-retry, password
// Cancel, or permanent failure). Callers must treat this as a clean stop, not a
// transient dial failure — do not re-arm reconnect countdown UI.
var ErrAutoReconnectSuppressed = errors.New("auto-reconnect suppressed")

// OnUserSuppressAutoReconnect is invoked after user-initiated suppress is set
// (Close / Disconnect, PauseAutoReconnect). jobcontroller registers
// StopReconnectScheduler here to avoid an import cycle (conncontroller must
// not import jobcontroller). Nil-safe; optional.
var OnUserSuppressAutoReconnect func(connName string)

// OnInvoluntaryDisconnect is invoked when an involuntary disconnect settles
// (the disconnect hysteresis window expired without a reconnect) on a
// connection that can auto-reconnect. jobcontroller registers onConnectionDown
// here so the reconnect scheduler starts retrying immediately instead of
// waiting for the (possibly suppressed) disconnect event. Nil-safe; optional.
// (UX-2.1)
var OnInvoluntaryDisconnect func(connName string)

func init() {
	// UX-1.6: surface "Waiting to sign in…" while blocked on the password queue.
	// Registered here to avoid userinput → conncontroller import cycle.
	userinput.OnAuthQueueWait = SetAuthQueueWaitingByName
}

type SSHConn struct {
	lock          *sync.Mutex // this lock protects the fields in the struct from concurrent access
	lifecycleLock *sync.Mutex // this protects the lifecycle from concurrent calls

	Status               string
	ConnHealthStatus     string
	WshEnabled           *atomic.Bool
	Opts                 *remote.SSHOpts
	Client               *ssh.Client
	ForwardAgent         bool
	DomainSockName       string // if "", then no domain socket
	DomainSockListener   net.Listener
	ConnController       *ssh.Session
	Error                string
	WshError             string
	NoWshReason          string
	WshVersion           string
	LastConnectTime      int64
	ConnectCount         int64
	ActiveConnNum        int
	Monitor              *ConnMonitor // will not be nil
	ReconnectAttempt     int
	ReconnectNextAttempt int64
	ReconnectError       string
	ReconnectGaveUp      bool   // true when scheduler exhausted retries (max duration, auth-failed, etc.)
	ReconnectStopReason  string // reason: "max-duration", "auth-failed", "connection-refused", "no-jobs"
	FlappingMode         bool   // ≥3 reconnect attempts in last 30s (UX-2.2)

	LocalForwardListeners  []ForwardingRule
	RemoteForwardListeners []ForwardingRule

	PendingAuth     bool          // true while waiting for user auth input
	pendingAuthDone chan struct{} // closed when PendingAuth transitions to false
	// AuthQueueWaiting is true while this conn is blocked on the per-window
	// password-prompt lock (another conn is actively prompting). UX-1.6.
	AuthQueueWaiting bool
	CachedPassword   *string // cached password for reconnect (in-memory only)
	LastConnectTryAt int64   // UnixMilli of last Connect() attempt (cooldown guard)
	LastErrorCode    string  // error code from last failed Connect() (e.g., "auth-failed")

	// SuppressAutoReconnect is a sticky "do not auto-reconnect" flag. Set by
	// user-initiated Disconnect (Close), Stop auto-retry (PauseAutoReconnect),
	// password Cancel (user-cancelled), and permanent handshake failures
	// (host-key, etc.). Cleared only by an explicit Connect() (Reconnect button,
	// ConnConnectCommand, typeahead connect). Scheduler, HandleSystemResume,
	// and visibility ConnEnsure must no-op while this is set.
	SuppressAutoReconnect bool

	// authPromptState records whether the last successful SSH handshake required
	// an interactive user prompt (password typed, key passphrase, or
	// keyboard-interactive). Used by CanReconnectWithoutPrompt to decide whether
	// auto-reconnect can run without user involvement. See authPrompt* constants.
	authPromptState atomic.Int32

	// connectCancel cancels the in-flight Connect() context (A2 hard-abort Stop).
	// Set while Connect runs under lifecycleLock; cleared when Connect returns.
	connectCancel context.CancelFunc
	// userAbortConnect is set only by AbortConnect (Stop / password Cancel).
	// Distinguishes user hard-abort from parent-context deadline (scheduler /
	// EnsureConnection timeout) — the latter must NOT set sticky suppress.
	userAbortConnect bool
}

type ForwardingRule struct {
	Listener net.Listener
	Rule     string // e.g., "127.0.0.1:8080 -> localhost:80"
	Error    string // non-empty if the listener failed to bind (UX-2.8)
}

var ConnServerCmdTemplate = strings.TrimSpace(
	strings.Join([]string{
		"%s version 2> /dev/null || (echo -n \"not-installed \"; uname -sm; exit 0);",
		"exec %s connserver --conn %s %s %s",
	}, "\n"))

func IsLocalConnName(connName string) bool {
	return strings.HasPrefix(connName, "local:") || connName == "local" || connName == ""
}

func IsWslConnName(connName string) bool {
	return strings.HasPrefix(connName, "wsl://")
}

func GetAllConnStatus() []wshrpc.ConnStatus {
	globalLock.Lock()
	defer globalLock.Unlock()

	var connStatuses []wshrpc.ConnStatus
	for _, conn := range clientControllerMap {
		connStatuses = append(connStatuses, conn.DeriveConnStatus())
	}
	return connStatuses
}

func GetNumSSHHasConnected() int {
	globalLock.Lock()
	defer globalLock.Unlock()

	var numConnected int
	for _, conn := range clientControllerMap {
		if conn.LastConnectTime > 0 {
			numConnected++
		}
	}
	return numConnected
}

func (conn *SSHConn) SetReconnectState(attempt int, nextAttempt int64, err string) {
	conn.WithLock(func() {
		conn.ReconnectAttempt = attempt
		conn.ReconnectNextAttempt = nextAttempt
		conn.ReconnectError = err
	})
}

func (conn *SSHConn) ClearReconnectState() {
	conn.WithLock(func() {
		conn.ReconnectAttempt = 0
		conn.ReconnectNextAttempt = 0
		// UX-1.1: keep last reconnect error after give-up so GaveUpOverlay can
		// show "Last error: …". Clear it once give-up is reset or a new attempt arms.
		if !conn.ReconnectGaveUp {
			conn.ReconnectError = ""
		}
	})
}

// SetReconnectGaveUp marks the scheduler as having given up with the given reason.
// UX-1.1: persisted state so the frontend can show contextual copy.
// When lastError is non-empty it is stored as ReconnectError (survives ClearReconnectState).
func (conn *SSHConn) SetReconnectGaveUp(gaveUp bool, reason string, lastError string) {
	conn.WithLock(func() {
		conn.ReconnectGaveUp = gaveUp
		conn.ReconnectStopReason = reason
		if lastError != "" {
			conn.ReconnectError = lastError
		} else if gaveUp && conn.ReconnectError == "" && conn.Error != "" {
			// Fall back to the last connect error when no scheduler error was recorded.
			conn.ReconnectError = conn.Error
		}
	})
	conn.FireConnChangeEvent()
}

// ClearReconnectGaveUp resets gave-up state (called on explicit Reconnect / successful Connect).
func (conn *SSHConn) ClearReconnectGaveUp() {
	conn.WithLock(func() {
		conn.ReconnectGaveUp = false
		conn.ReconnectStopReason = ""
	})
	conn.FireConnChangeEvent()
}

// SetFlappingMode sets the flapping mode flag. When true, the frontend shows
// a single stable "Network unstable — retrying…" overlay instead of cycling
// through RetryingOverlay → CountdownOverlay → DisconnectedOverlay. (UX-2.2)
func (conn *SSHConn) SetFlappingMode(flapping bool) {
	conn.WithLock(func() {
		conn.FlappingMode = flapping
	})
}

// WasAgentBasedAuth returns true if the last successful SSH handshake
// used no interactive prompt (authPromptNone), indicating key-based or
// SSH-agent authentication. Used by the reconnect scheduler to detect
// agent/keychain unavailability after sleep/wake. (UX-2.5)
func (conn *SSHConn) WasAgentBasedAuth() bool {
	return conn.authPromptState.Load() == authPromptNone
}

// SetConnError sets a persistent error message on the connection.
// Unlike ClearReconnectState which only clears transient retry tracking,
// this sets conn.Error which appears in the disconnected overlay. (UX-2.5)
func (conn *SSHConn) SetConnError(errMsg string) {
	conn.WithLock(func() {
		conn.Error = errMsg
	})
}

// shouldDelayDisconnectEvent reports whether an involuntary disconnect should
// defer publishing the disconnected connchange event by the hysteresis window:
// auto-reconnect is possible without a prompt and has not been suppressed.
// User Disconnect (suppress set), permanent host-key/known_hosts failures, and
// interactive-auth connections report immediately. (UX-2.1)
func (conn *SSHConn) shouldDelayDisconnectEvent() bool {
	conn.lock.Lock()
	defer conn.lock.Unlock()
	if conn.SuppressAutoReconnect {
		return false
	}
	return conn.canAutoReconnectLocked()
}

// kickReconnectScheduler notifies the jobcontroller (via OnInvoluntaryDisconnect)
// that an involuntary disconnect has settled (the hysteresis window expired
// without a reconnect) so the reconnect scheduler starts retrying. Idempotent —
// the scheduler dedupes on connection name. Nil-safe when the callback is not
// registered (e.g. unit tests). (UX-2.1)
func (conn *SSHConn) kickReconnectScheduler() {
	if OnInvoluntaryDisconnect != nil {
		OnInvoluntaryDisconnect(conn.GetName())
	}
}

func (conn *SSHConn) DeriveConnStatus() wshrpc.ConnStatus {
	conn.lock.Lock()
	defer conn.lock.Unlock()
	var lastActivityBeforeStalledTime int64
	var keepAliveSentTime int64
	monitor := conn.Monitor
	if conn.ConnHealthStatus == ConnHealthStatus_Stalled && monitor != nil {
		lastActivityBeforeStalledTime = monitor.LastActivityTime.Load()
		keepAliveSentTime = monitor.KeepAliveSentTime.Load()
	}
	var forwardingRules []string
	for _, rule := range conn.LocalForwardListeners {
		entry := "L: " + rule.Rule
		if rule.Error != "" {
			entry += " [ERROR: " + rule.Error + "]"
		}
		forwardingRules = append(forwardingRules, entry)
	}
	for _, rule := range conn.RemoteForwardListeners {
		entry := "R: " + rule.Rule
		if rule.Error != "" {
			entry += " [ERROR: " + rule.Error + "]"
		}
		forwardingRules = append(forwardingRules, entry)
	}
	// Determine if auto-reconnect is possible without user input:
	// - Password is cached from a previous session, OR
	// - Connection doesn't require interactive auth (key-based only)
	// - And SuppressAutoReconnect is not set (user Disconnect / Stop retry / cancel)
	canAutoReconnect := conn.canAutoReconnectLocked()
	return wshrpc.ConnStatus{
		Status:     conn.Status,
		Connected:  conn.Status == Status_Connected,
		Connection: conn.Opts.String(),
		// ConnectCount is persisted across restarts; LastConnectTime is session-scoped.
		// Either signal means this host has been used and belongs in ConnList.
		HasConnected:                  (conn.LastConnectTime > 0 || conn.ConnectCount > 0),
		ConnectCount:                  conn.ConnectCount,
		LastConnectTime:               conn.LastConnectTime,
		ActiveConnNum:                 conn.ActiveConnNum,
		Error:                         conn.Error,
		ErrorCode:                     conn.LastErrorCode,
		WshEnabled:                    conn.WshEnabled.Load(),
		WshError:                      conn.WshError,
		NoWshReason:                   conn.NoWshReason,
		WshVersion:                    conn.WshVersion,
		ConnHealthStatus:              conn.ConnHealthStatus,
		LastActivityBeforeStalledTime: lastActivityBeforeStalledTime,
		KeepAliveSentTime:             keepAliveSentTime,
		ReconnectAttempt:              conn.ReconnectAttempt,
		ReconnectNextAttempt:          conn.ReconnectNextAttempt,
		ReconnectError:                conn.ReconnectError,
		ReconnectGaveUp:               conn.ReconnectGaveUp,
		ReconnectStopReason:           conn.ReconnectStopReason,
		ForwardingRules:               forwardingRules,
		CanAutoReconnect:              canAutoReconnect,
		SuppressAutoReconnect:         conn.SuppressAutoReconnect,
		FlappingMode:                  conn.FlappingMode,
		AuthQueueWaiting:              conn.AuthQueueWaiting,
	}
}

func (conn *SSHConn) Infof(ctx context.Context, format string, args ...any) {
	log.Print(fmt.Sprintf("[conn:%s] ", conn.GetName()) + fmt.Sprintf(format, args...))
	blocklogger.Infof(ctx, "[conndebug] "+format, args...)
}

func (conn *SSHConn) Debugf(ctx context.Context, format string, args ...any) {
	blocklogger.Debugf(ctx, "[conndebug] "+format, args...)
}

func (conn *SSHConn) FireConnChangeEvent() {
	status := conn.DeriveConnStatus()
	event := wps.WaveEvent{
		Event: wps.Event_ConnChange,
		Scopes: []string{
			fmt.Sprintf("connection:%s", conn.GetName()),
		},
		Data: status,
	}
	log.Printf("sending event: %+#v", event)
	wps.Broker.Publish(event)
}

func (conn *SSHConn) Close() error {
	return conn.closeInternal(true /* clearPassword */)
}

// CloseInvoluntary disconnects the connection WITHOUT clearing the cached
// password. It is used by non-user-initiated disconnect paths (stall
// auto-disconnect, system-resume stall handling) so that a subsequent
// reconnect can reuse the cached password silently. Only explicit user
// disconnect (Close) and auth-failed (clearCachedPassword called directly
// from Connect) should clear the cached password.
func (conn *SSHConn) CloseInvoluntary() error {
	return conn.closeInternal(false /* clearPassword */)
}

// closeInternal is the shared disconnect path. When clearPassword is true,
// the cached password is wiped (explicit user disconnect) and
// SuppressAutoReconnect is set so scheduler/resume/visibility do not
// reconnect until the user clicks Reconnect. When clearPassword is false
// (involuntary disconnect — stall, sleep/wake), password is preserved and
// suppress is NOT set so auto-heal continues.
func (conn *SSHConn) closeInternal(clearPassword bool) error {
	conn.lifecycleLock.Lock()
	defer conn.lifecycleLock.Unlock()
	conn.closeWithLifecycleLock(clearPassword)
	return nil
}

// closeWithLifecycleLock performs disconnect assuming lifecycleLock is held.
// Used by closeInternal and ForceReconnect (close+connect under one lock).
func (conn *SSHConn) closeWithLifecycleLock(clearPassword bool) {
	// UX-2.1: involuntary disconnects (stall, sleep/wake) on auto-reconnectable
	// connections defer publishing the disconnected connchange event by
	// ReconnectHysteresisDuration so brief flaps don't flash the red overlay.
	// User Disconnect (clearPassword) stays immediate. The status itself is
	// still flipped synchronously — only the event is delayed.
	delayEvent := !clearPassword && conn.shouldDelayDisconnectEvent()

	conn.WithLock(func() {
		if conn.Status == Status_Connected || conn.Status == Status_Connecting {
			conn.Status = Status_Disconnected
		}
		conn.ConnHealthStatus = ConnHealthStatus_Good
		if clearPassword {
			// Sticky suppress after user Disconnect (UX-0.1).
			conn.SuppressAutoReconnect = true
			// Clear reconnect countdown UI state.
			conn.ReconnectAttempt = 0
			conn.ReconnectNextAttempt = 0
			conn.ReconnectError = ""
		}
	})
	if clearPassword {
		// Clear cached password on explicit disconnect
		conn.clearCachedPassword()
	}
	if delayEvent {
		// Free dead resources now so a reconnect can start immediately (e.g.
		// HandleSystemResume's fast-path reconnect), then defer the disconnect
		// event by the hysteresis window. If a reconnect re-establishes the
		// connection within the window, the event is suppressed entirely — no
		// red overlay flash for brief flaps. (UX-2.1)
		conn.closeInternal_withlifecyclelock(nil)
		// Capture the window into a local before spawning the goroutine so the
		// goroutine never re-reads the package var (avoids data races when
		// tests shorten the window).
		hysteresisDelay := ReconnectHysteresisDuration
		go func() {
			defer func() {
				panichandler.PanicHandler("conncontroller:closeInternal-hysteresis", recover())
			}()
			time.Sleep(hysteresisDelay)
			conn.lifecycleLock.Lock()
			defer conn.lifecycleLock.Unlock()
			if conn.GetClient() != nil {
				// Connection re-established within the window — suppress the
				// disconnect event (the reconnect's own events carry the UI).
				log.Printf("[conn:%s] disconnect event suppressed by hysteresis: connection re-established within %v window",
					conn.GetName(), hysteresisDelay)
				return
			}
			// Keep auto-retry going even if the delayed event does not drive
			// onConnectionDown (e.g. an in-flight attempt already failed into
			// Status_Error during the window).
			conn.kickReconnectScheduler()
			if conn.GetStatus() == Status_Disconnected {
				conn.FireConnChangeEvent()
			}
		}()
		return
	}
	// Fire event BEFORE closeInternal_withlifecyclelock so the UI updates
	// even if client.Close() blocks on a dead network connection.
	conn.FireConnChangeEvent()
	// Stop reconnect scheduler via registered callback (jobcontroller). Covers
	// Close, DisconnectClient, ConnDisconnectCommand without import cycle.
	if clearPassword && OnUserSuppressAutoReconnect != nil {
		OnUserSuppressAutoReconnect(conn.GetName())
	}
	conn.closeInternal_withlifecyclelock(nil)
}

// IsSuppressAutoReconnect reports whether auto-reconnect paths must no-op.
func (conn *SSHConn) IsSuppressAutoReconnect() bool {
	conn.lock.Lock()
	defer conn.lock.Unlock()
	return conn.SuppressAutoReconnect
}

// SetSuppressAutoReconnect sets the sticky do-not-auto-reconnect flag.
// Used by PauseAutoReconnect and permanent-failure / password-cancel paths.
func (conn *SSHConn) SetSuppressAutoReconnect(v bool) {
	conn.WithLock(func() {
		conn.SuppressAutoReconnect = v
	})
}

// PauseAutoReconnect stops scheduler/visibility reconnect-retry without
// clearing the cached password (UX-0.5 Stop auto-retry). Distinct from Close(),
// which clears the password. Sets SuppressAutoReconnect, hard-aborts any
// in-flight Connect (A2), cancels pending auth prompts for this conn, and
// clears reconnect countdown so the overlay shows static disconnected + Reconnect.
//
// Note: this is auto-reconnect / dial-retry only — not SSH keepalive heartbeats.
func (conn *SSHConn) PauseAutoReconnect() {
	conn.WithLock(func() {
		conn.SuppressAutoReconnect = true
		conn.ReconnectAttempt = 0
		conn.ReconnectNextAttempt = 0
		conn.ReconnectError = ""
		// Immediately leave "connecting" so the overlay does not wait for dial timeout.
		if conn.Status == Status_Connecting {
			conn.Status = Status_Disconnected
			conn.Error = ""
			conn.LastErrorCode = remote.ConnErrCode_UserCancelled
		}
	})
	conn.AbortConnect()
	userinput.CancelAllAuthPromptsForConn(conn.GetName())
	conn.FireConnChangeEvent()
	if OnUserSuppressAutoReconnect != nil {
		OnUserSuppressAutoReconnect(conn.GetName())
	}
}

// AbortConnect cancels the in-flight Connect() context, if any (A2).
// Marks userAbortConnect so Connect's error path applies sticky suppress only
// for real user Stop/Cancel — not for scheduler/Ensure timeouts on the parent ctx.
func (conn *SSHConn) AbortConnect() {
	conn.lock.Lock()
	conn.userAbortConnect = true
	cancel := conn.connectCancel
	conn.connectCancel = nil
	conn.lock.Unlock()
	if cancel != nil {
		cancel()
	}
}

// staleConnectingThreshold: if a Connect has been "connecting" longer than this
// with no active password prompt, EnsureConnection may soft-cancel and retry.
// Covers hung dials while a packet filter (e.g. Little Snitch on unsigned builds)
// blocks the binary — after the user allows network, focus/Ensure can abandon
// the dead dial instead of waiting up to DefaultConnectionTimeout (60s).
const staleConnectingThreshold = 8 * time.Second

// softCancelInFlightConnect abandons a hung dial/handshake without sticky
// suppress. Distinct from AbortConnect (user Stop), which sets userAbortConnect
// and causes SuppressAutoReconnect. Context cancel alone is classified as a
// transient dial/network failure so visibility and scheduler can retry.
func (conn *SSHConn) softCancelInFlightConnect() {
	conn.lock.Lock()
	cancel := conn.connectCancel
	// Do NOT set userAbortConnect — this is not a user Stop/Cancel.
	conn.lock.Unlock()
	if cancel != nil {
		log.Printf("[conn:%s] softCancelInFlightConnect: canceling stale in-flight connect", conn.GetName())
		cancel()
	}
}

// isStaleConnecting reports whether Connect has been in-flight long enough to
// treat as a hung dial (network blocked at launch, etc.). Never true while a
// password/passphrase prompt is waiting — the user may be typing.
func (conn *SSHConn) isStaleConnecting() bool {
	conn.lock.Lock()
	status := conn.Status
	started := conn.LastConnectTryAt
	conn.lock.Unlock()
	if status != Status_Connecting || started == 0 {
		return false
	}
	if time.Now().UnixMilli()-started < staleConnectingThreshold.Milliseconds() {
		return false
	}
	// Active auth UI: do not kill the attempt the user is answering.
	if userinput.HasActiveAuthPromptForConn(conn.GetName()) {
		return false
	}
	return true
}

// CancelAuthForConnection handles password/passphrase Cancel for a shared
// connection (A3): suppress auto-reconnect, abort in-flight Connect, fail all
// pending auth prompts for this connName, stop scheduler. Password cache is
// left alone (user may Reconnect and type again). Does not clear suppress on
// the next EnsureConnection — only explicit Connect() clears suppress.
func CancelAuthForConnection(connName string) {
	if connName == "" || IsLocalConnName(connName) {
		return
	}
	// Cancel every pending password/passphrase UI waiter first so a second
	// tab does not show another dialog after the first Cancel.
	n := userinput.CancelAllAuthPromptsForConn(connName)
	if n > 0 {
		log.Printf("[conn:%s] CancelAuthForConnection: canceled %d pending auth prompt(s)", connName, n)
	}
	connOpts, err := remote.ParseOpts(connName)
	if err != nil {
		return
	}
	conn := MaybeGetConn(connOpts)
	if conn == nil {
		return
	}
	conn.WithLock(func() {
		conn.SuppressAutoReconnect = true
		conn.ReconnectAttempt = 0
		conn.ReconnectNextAttempt = 0
		conn.ReconnectError = ""
		conn.LastErrorCode = remote.ConnErrCode_UserCancelled
		if conn.Status == Status_Connecting {
			conn.Status = Status_Disconnected
			conn.Error = "Canceled by the user"
		}
	})
	conn.AbortConnect()
	conn.FireConnChangeEvent()
	if OnUserSuppressAutoReconnect != nil {
		OnUserSuppressAutoReconnect(conn.GetName())
	}
}

// ClearSuppressAutoReconnect clears the sticky suppress flag. Called at the
// start of an explicit Connect() so future involuntary drops auto-heal again.
func (conn *SSHConn) ClearSuppressAutoReconnect() {
	conn.WithLock(func() {
		conn.SuppressAutoReconnect = false
	})
}

func (conn *SSHConn) closeInternal_withlifecyclelock(expectedClient *ssh.Client) {
	// does not set status (that should happen at another level)

	// Capture old references and nil them out immediately under the lock
	// so that Connect() sees a clean state and can proceed without waiting
	// for the potentially-blocking Close() calls below.
	//
	// The expectedClient guard protects all resources (Monitor, Client,
	// DomainSockListener, ConnController) from being stolen by a stale
	// waitForDisconnect goroutine that raced against a new Connect().
	var oldClient *ssh.Client
	var oldListener net.Listener
	var oldController *ssh.Session
	var oldMonitor *ConnMonitor
	var oldLocalForwardListeners []ForwardingRule
	var oldRemoteForwardListeners []ForwardingRule
	conn.WithLock(func() {
		// If expectedClient is provided and does not match the current Client,
		// a new connection has been established — do not steal its resources.
		if expectedClient != nil && conn.Client != expectedClient {
			return
		}
		oldClient = conn.Client
		conn.Client = nil
		oldListener = conn.DomainSockListener
		conn.DomainSockListener = nil
		conn.DomainSockName = ""
		oldController = conn.ConnController
		conn.ConnController = nil
		oldMonitor = conn.Monitor
		conn.Monitor = nil
		oldLocalForwardListeners = conn.LocalForwardListeners
		conn.LocalForwardListeners = nil
		oldRemoteForwardListeners = conn.RemoteForwardListeners
		conn.RemoteForwardListeners = nil
	})

	// Run potentially-blocking cleanup in a goroutine so lifecycleLock
	// is freed immediately. This prevents HandleSystemResume/AttemptReconnect
	// from deadlocking when the network is down and client.Close() blocks.
	go func() {
		if oldClient != nil {
			// this MUST go first to force close the connection.
			// the DomainSockListener.Close() sends SSH protocol packets which can block on a dead network conn
			startTime := time.Now()
			oldClient.Close()
			duration := time.Since(startTime).Milliseconds()
			if duration > 100 {
				log.Printf("[conncontroller] conn:%s Client.Close() took %d ms", conn.GetName(), duration)
			}
		}
		if oldListener != nil {
			startTime := time.Now()
			oldListener.Close()
			duration := time.Since(startTime).Milliseconds()
			if duration > 100 {
				log.Printf("[conncontroller] conn:%s DomainSockListener.Close() took %d ms", conn.GetName(), duration)
			}
		}
		if oldController != nil {
			startTime := time.Now()
			oldController.Close()
			duration := time.Since(startTime).Milliseconds()
			if duration > 100 {
				log.Printf("[conncontroller] conn:%s ConnController.Close() took %d ms", conn.GetName(), duration)
			}
		}
		if oldMonitor != nil {
			oldMonitor.Close()
		}
		for _, rule := range oldLocalForwardListeners {
			rule.Listener.Close()
		}
		for _, rule := range oldRemoteForwardListeners {
			rule.Listener.Close()
		}
	}()
}

func (conn *SSHConn) GetDomainSocketName() string {
	conn.lock.Lock()
	defer conn.lock.Unlock()
	return conn.DomainSockName
}

func (conn *SSHConn) GetStatus() string {
	conn.lock.Lock()
	defer conn.lock.Unlock()
	return conn.Status
}

func (conn *SSHConn) GetName() string {
	// no lock required because opts is immutable
	return conn.Opts.String()
}

func (conn *SSHConn) GetLastErrorCode() string {
	conn.lock.Lock()
	defer conn.lock.Unlock()
	return conn.LastErrorCode
}

func (conn *SSHConn) OpenDomainSocketListener(ctx context.Context) error {
	conn.Infof(ctx, "running OpenDomainSocketListener...\n")
	allowed := WithLockRtn(conn, func() bool {
		return conn.Status == Status_Connecting
	})
	if !allowed {
		return fmt.Errorf("cannot open domain socket for %q when status is %q", conn.GetName(), conn.GetStatus())
	}
	client := conn.GetClient()
	randStr, err := utilfn.RandomHexString(16) // 64-bits of randomness
	if err != nil {
		return fmt.Errorf("error generating random string: %w", err)
	}
	sockName := fmt.Sprintf("/tmp/waveterm-%s.sock", randStr)
	conn.Infof(ctx, "generated domain socket name %s\n", sockName)
	listener, err := client.ListenUnix(sockName)
	if err != nil {
		return fmt.Errorf("unable to request connection domain socket: %v", err)
	}
	conn.WithLock(func() {
		conn.DomainSockName = sockName
		conn.DomainSockListener = listener
	})
	conn.Infof(ctx, "successfully connected domain socket\n")
	go func() {
		defer func() {
			panichandler.PanicHandler("conncontroller:OpenDomainSocketListener", recover())
		}()
		defer conn.WithLock(func() {
			conn.DomainSockListener = nil
			conn.DomainSockName = ""
		})
		monitor := conn.GetMonitor()
		var updateCallback func()
		if monitor != nil {
			updateCallback = monitor.UpdateLastActivityTime
		}
		wshutil.RunWshRpcOverListener(listener, updateCallback)
	}()
	return nil
}

// expects the output of `wsh version` which looks like `wsh v0.10.4` or "not-installed [os] [arch]"
// returns (up-to-date, semver, osArchStr, error)
// if not up to date, or error, version might be ""
func IsWshVersionUpToDate(logCtx context.Context, wshVersionLine string) (bool, string, string, error) {
	wshVersionLine = strings.TrimSpace(wshVersionLine)
	if strings.HasPrefix(wshVersionLine, "not-installed") {
		return false, "not-installed", strings.TrimSpace(strings.TrimPrefix(wshVersionLine, "not-installed")), nil
	}
	parts := strings.Fields(wshVersionLine)
	if len(parts) != 2 {
		return false, "", "", fmt.Errorf("unexpected version format: %s", wshVersionLine)
	}
	clientVersion := parts[1]
	expectedVersion := fmt.Sprintf("v%s", wavebase.WaveVersion)
	if semver.Compare(clientVersion, expectedVersion) < 0 {
		return false, clientVersion, "", nil
	}
	return true, clientVersion, "", nil
}

// for testing only -- trying to determine the env difference when attaching or not attaching a pty to an ssh session
func (conn *SSHConn) GetEnvironmentMaps(ctx context.Context) (map[string]string, map[string]string, error) {
	client := conn.GetClient()
	if client == nil {
		return nil, nil, fmt.Errorf("ssh client is not connected")
	}

	noPtyEnv, err := conn.getEnvironmentNoPty(ctx, client)
	if err != nil {
		return nil, nil, fmt.Errorf("error getting environment without PTY: %w", err)
	}

	ptyEnv, err := conn.getEnvironmentWithPty(ctx, client)
	if err != nil {
		return nil, nil, fmt.Errorf("error getting environment with PTY: %w", err)
	}

	return noPtyEnv, ptyEnv, nil
}

func runSessionWithContext(ctx context.Context, session *ssh.Session, cmd string) error {
	errCh := make(chan error, 1)

	go func() {
		errCh <- session.Run(cmd)
	}()

	select {
	case <-ctx.Done():
		session.Close()
		return ctx.Err()
	case err := <-errCh:
		return err
	}
}

func (conn *SSHConn) getEnvironmentNoPty(ctx context.Context, client *ssh.Client) (map[string]string, error) {
	session, err := client.NewSession()
	if err != nil {
		return nil, fmt.Errorf("unable to create ssh session: %w", err)
	}
	defer session.Close()

	outputBuf := &strings.Builder{}
	session.Stdout = outputBuf
	session.Stderr = outputBuf

	err = runSessionWithContext(ctx, session, "env -0")
	if err != nil {
		return nil, fmt.Errorf("error running env command: %w", err)
	}

	return envutil.EnvToMap(outputBuf.String()), nil
}

func (conn *SSHConn) getEnvironmentWithPty(ctx context.Context, client *ssh.Client) (map[string]string, error) {
	session, err := client.NewSession()
	if err != nil {
		return nil, fmt.Errorf("unable to create ssh session: %w", err)
	}
	defer session.Close()

	termSize := waveobj.TermSize{Rows: 24, Cols: 80}
	err = session.RequestPty("xterm-256color", termSize.Rows, termSize.Cols, nil)
	if err != nil {
		return nil, fmt.Errorf("unable to request PTY: %w", err)
	}

	outputBuf := &strings.Builder{}
	session.Stdout = outputBuf
	session.Stderr = outputBuf

	err = runSessionWithContext(ctx, session, "env -0")
	if err != nil {
		return nil, fmt.Errorf("error running env command: %w", err)
	}

	return envutil.EnvToMap(outputBuf.String()), nil
}

func (conn *SSHConn) getWshPath() string {
	config, ok := conn.getConnectionConfig()
	if ok && config.ConnWshPath != "" {
		return config.ConnWshPath
	}
	return wavebase.RemoteFullWshBinPath
}

func (conn *SSHConn) GetConfigShellPath() string {
	config, ok := conn.getConnectionConfig()
	if !ok {
		return ""
	}
	return config.ConnShellPath
}

// returns (needsInstall, clientVersion, osArchStr, error)
// if wsh is not installed, the clientVersion will be "not-installed", and it will also return an osArchStr
// if clientVersion is set, then no osArchStr will be returned
// if useRouterMode is true, will start connserver with --router-domainsocket flag
func (conn *SSHConn) StartConnServer(ctx context.Context, afterUpdate bool, useRouterMode bool) (bool, string, string, error) {
	conn.Infof(ctx, "running StartConnServer (routerMode=%v)...\n", useRouterMode)
	allowed := WithLockRtn(conn, func() bool {
		return conn.Status == Status_Connecting
	})
	if !allowed {
		return false, "", "", fmt.Errorf("cannot start conn server for %q when status is %q", conn.GetName(), conn.GetStatus())
	}
	client := conn.GetClient()
	wshPath := conn.getWshPath()
	sockName := conn.GetDomainSocketName()
	var rpcCtx wshrpc.RpcContext
	if useRouterMode {
		rpcCtx = wshrpc.RpcContext{
			IsRouter: true,
			SockName: sockName,
			Conn:     conn.GetName(),
		}
	} else {
		rpcCtx = wshrpc.RpcContext{
			RouteId:  wshutil.MakeConnectionRouteId(conn.GetName()),
			SockName: sockName,
			Conn:     conn.GetName(),
		}
	}
	jwtToken, err := wshutil.MakeClientJWTToken(rpcCtx)
	if err != nil {
		return false, "", "", fmt.Errorf("unable to create jwt token for conn controller: %w", err)
	}
	conn.Infof(ctx, "SSH-NEWSESSION (StartConnServer)\n")
	sshSession, err := client.NewSession()
	if err != nil {
		return false, "", "", fmt.Errorf("unable to create ssh session for conn controller: %w", err)
	}
	pipeRead, pipeWrite := io.Pipe()
	sshSession.Stdout = pipeWrite
	sshSession.Stderr = pipeWrite
	stdinPipe, err := sshSession.StdinPipe()
	if err != nil {
		return false, "", "", fmt.Errorf("unable to get stdin pipe: %w", err)
	}
	devFlag := ""
	if wavebase.IsDevMode() {
		devFlag = "--dev"
	}
	routerFlag := ""
	if useRouterMode {
		routerFlag = "--router-domainsocket"
	}
	cmdStr := fmt.Sprintf(ConnServerCmdTemplate, wshPath, wshPath, shellutil.HardQuote(conn.GetName()), devFlag, routerFlag)
	log.Printf("starting conn controller: %q\n", cmdStr)
	shWrappedCmdStr := fmt.Sprintf("sh -c %s", shellutil.HardQuote(cmdStr))
	blocklogger.Debugf(ctx, "[conndebug] wrapped command:\n%s\n", shWrappedCmdStr)
	err = sshSession.Start(shWrappedCmdStr)
	if err != nil {
		return false, "", "", fmt.Errorf("unable to start conn controller command: %w", err)
	}
	linesChan := utilfn.StreamToLinesChan(pipeRead)
	if ctx.Err() != nil {
		sshSession.Close()
		return false, "", "", fmt.Errorf("error reading wsh version: %w", ctx.Err())
	}
	versionLine, err := utilfn.ReadLineWithTimeout(linesChan, utilfn.TimeoutFromContext(ctx, 30*time.Second))
	if err != nil {
		sshSession.Close()
		return false, "", "", fmt.Errorf("error reading wsh version: %w", err)
	}
	conn.Infof(ctx, "actual connnserverversion: %q\n", versionLine)
	conn.Infof(ctx, "got connserver version: %s\n", strings.TrimSpace(versionLine))
	isUpToDate, clientVersion, osArchStr, err := IsWshVersionUpToDate(ctx, versionLine)
	if err != nil {
		sshSession.Close()
		return false, "", "", fmt.Errorf("error checking wsh version: %w", err)
	}
	if isUpToDate && !afterUpdate && os.Getenv(wavebase.WaveWshForceUpdateVarName) != "" {
		isUpToDate = false
		conn.Infof(ctx, "%s set, forcing wsh update\n", wavebase.WaveWshForceUpdateVarName)
	}
	conn.Infof(ctx, "connserver up-to-date: %v\n", isUpToDate)
	if !isUpToDate {
		sshSession.Close()
		return true, clientVersion, osArchStr, nil
	}
	jwtLine, err := utilfn.ReadLineWithTimeout(linesChan, 3*time.Second)
	if err != nil {
		sshSession.Close()
		return false, clientVersion, "", fmt.Errorf("error reading jwt status line: %w", err)
	}
	conn.Infof(ctx, "got jwt status line: %s\n", jwtLine)
	if strings.TrimSpace(jwtLine) == wavebase.NeedJwtConst {
		// write the jwt
		conn.Infof(ctx, "writing jwt token to connserver\n")
		_, err = fmt.Fprintf(stdinPipe, "%s\n", jwtToken)
		if err != nil {
			sshSession.Close()
			return false, clientVersion, "", fmt.Errorf("failed to write JWT token: %w", err)
		}
	}
	conn.WithLock(func() {
		conn.ConnController = sshSession
	})
	// service the I/O
	go func() {
		defer func() {
			panichandler.PanicHandler("conncontroller:sshSession.Wait", recover())
		}()
		// wait for termination, clear the controller
		var waitErr error
		defer conn.WithLock(func() {
			if conn.ConnController != nil {
				conn.WshEnabled.Store(false)
				conn.NoWshReason = "connserver terminated"
				if waitErr != nil {
					conn.WshError = fmt.Sprintf("connserver terminated unexpectedly with error: %v", waitErr)
				}
			}
			conn.ConnController = nil
		})
		waitErr = sshSession.Wait()
		log.Printf("conn controller (%q) terminated: %v", conn.GetName(), waitErr)
	}()
	go func() {
		defer func() {
			panichandler.PanicHandler("conncontroller:sshSession-output", recover())
		}()
		for output := range linesChan {
			if output.Error != nil {
				log.Printf("[conncontroller:%s:output] error: %v\n", conn.GetName(), output.Error)
				continue
			}
			monitor := conn.GetMonitor()
			if monitor != nil {
				monitor.UpdateLastActivityTime()
			}
			line := output.Line
			if !strings.HasSuffix(line, "\n") {
				line += "\n"
			}
			log.Printf("[conncontroller:%s:output] %s", conn.GetName(), line)
		}
	}()
	conn.Infof(ctx, "connserver started, waiting for route to be registered\n")
	regCtx, cancelFn := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancelFn()
	connRoute := wshutil.MakeConnectionRouteId(rpcCtx.Conn)
	err = wshutil.DefaultRouter.WaitForRegister(regCtx, connRoute)
	if err != nil {
		return false, clientVersion, "", fmt.Errorf("timeout waiting for connserver to register")
	}
	time.Sleep(300 * time.Millisecond) // TODO remove this sleep (but we need to wait until connserver is "ready")
	err = wshclient.ConnServerInitCommand(
		wshclient.GetBareRpcClient(),
		wshrpc.CommandConnServerInitData{ClientId: wstore.GetClientId()},
		&wshrpc.RpcOpts{Route: connRoute},
	)
	if err != nil {
		return false, clientVersion, "", fmt.Errorf("connserver init failed: %w", err)
	}
	conn.Infof(ctx, "connserver is registered and ready\n")
	return false, clientVersion, "", nil
}

const wshStartupMaxRetries = 3

// wshStartupTimeout is the timeout for the wsh startup phase (tryEnableWsh),
// decoupled from the connect context timeout. The connect context (typically 5s
// for reconnects) bounds only the SSH handshake; wsh startup (SSH NewSession,
// version read, JWT exchange, route registration) gets its own generous timeout
// so post-wake reconnects have room to start the connserver without the connect
// deadline expiring mid-backoff.
const wshStartupTimeout = 30 * time.Second

// startConnServerWithRetry wraps StartConnServer with retry logic to handle
// transient failures (e.g., context deadline during sleep/wake cycles).
// Retries up to wshStartupMaxRetries times with linear backoff.
func (conn *SSHConn) startConnServerWithRetry(ctx context.Context, afterUpdate bool, useRouterMode bool) (bool, string, string, error) {
	var lastErr error
	for attempt := 0; attempt < wshStartupMaxRetries; attempt++ {
		if deadline, ok := ctx.Deadline(); ok {
			conn.Infof(ctx, "wsh startup attempt %d/%d (ctx remaining: %v)\n", attempt+1, wshStartupMaxRetries, time.Until(deadline))
		} else {
			conn.Infof(ctx, "wsh startup attempt %d/%d (no ctx deadline)\n", attempt+1, wshStartupMaxRetries)
		}
		if attempt > 0 {
			conn.Infof(ctx, "wsh startup retry %d/%d (previous error: %v)\n", attempt+1, wshStartupMaxRetries, lastErr)
			select {
			case <-ctx.Done():
				return false, "", "", fmt.Errorf("context canceled during wsh retry backoff: %w", ctx.Err())
			case <-time.After(time.Duration(attempt) * time.Second):
			}
		}
		needsInstall, clientVersion, osArchStr, err := conn.StartConnServer(ctx, afterUpdate, useRouterMode)
		if err == nil {
			return needsInstall, clientVersion, osArchStr, nil
		}
		lastErr = err
	}
	return false, "", "", fmt.Errorf("wsh startup failed after %d attempts: %w", wshStartupMaxRetries, lastErr)
}

type WshInstallOpts struct {
	Force        bool
	NoUserPrompt bool
}

var queryTextTemplate = strings.TrimSpace(`
Wave requires Wave Shell Extensions to be
installed on %q
to ensure a seamless experience.

Would you like to install them?
`)

func (conn *SSHConn) UpdateWsh(ctx context.Context, clientDisplayName string, remoteInfo *wshrpc.RemoteInfo) error {
	conn.Infof(ctx, "attempting to update wsh for connection %s (os:%s arch:%s version:%s)\n",
		conn.GetName(), remoteInfo.ClientOs, remoteInfo.ClientArch, remoteInfo.ClientVersion)
	client := conn.GetClient()
	if client == nil {
		return fmt.Errorf("cannot update wsh: ssh client is not connected")
	}
	err := remote.CpWshToRemote(ctx, client, remoteInfo.ClientOs, remoteInfo.ClientArch)
	if err != nil {
		return fmt.Errorf("error installing wsh to remote: %w", err)
	}
	conn.Infof(ctx, "successfully updated wsh on %s\n", conn.GetName())
	return nil

}

// returns (allowed, error)
func (conn *SSHConn) getPermissionToInstallWsh(ctx context.Context, clientDisplayName string) (bool, error) {
	conn.Infof(ctx, "running getPermissionToInstallWsh...\n")
	queryText := fmt.Sprintf(queryTextTemplate, clientDisplayName)
	title := "Install Wave Shell Extensions"
	request := &userinput.UserInputRequest{
		ResponseType: "confirm",
		QueryText:    queryText,
		Title:        title,
		Markdown:     true,
		CheckBoxMsg:  "Automatically install for all connections",
		OkLabel:      "Install wsh",
		CancelLabel:  "No wsh",
	}
	conn.Infof(ctx, "requesting user confirmation...\n")
	response, err := userinput.GetUserInput(ctx, request)
	if err != nil {
		conn.Infof(ctx, "error getting user input: %v\n", err)
		return false, err
	}
	conn.Infof(ctx, "user response to allowing wsh: %v\n", response.Confirm)
	meta := make(map[string]any)
	meta["conn:wshenabled"] = response.Confirm
	conn.Infof(ctx, "writing conn:wshenabled=%v to connections.json\n", response.Confirm)
	err = wconfig.SetConnectionsConfigValue(conn.GetName(), meta)
	if err != nil {
		log.Printf("warning: error writing to connections file: %v", err)
	}
	if !response.Confirm {
		return false, nil
	}
	if response.CheckboxStat {
		conn.Infof(ctx, "writing conn:askbeforewshinstall=false to settings.json\n")
		meta := waveobj.MetaMapType{
			wconfig.ConfigKey_ConnAskBeforeWshInstall: false,
		}
		setConfigErr := wconfig.SetBaseConfigValue(meta)
		if setConfigErr != nil {
			// this is not a critical error, just log and continue
			log.Printf("warning: error writing to base config file: %v", err)
		}
	}
	return true, nil
}

func (conn *SSHConn) InstallWsh(ctx context.Context, osArchStr string) error {
	conn.Infof(ctx, "running installWsh...\n")
	client := conn.GetClient()
	if client == nil {
		conn.Infof(ctx, "ERROR ssh client is not connected, cannot install\n")
		return fmt.Errorf("ssh client is not connected, cannot install")
	}
	var clientOs, clientArch string
	var err error
	if osArchStr != "" {
		clientOs, clientArch, err = remote.GetClientPlatformFromOsArchStr(ctx, osArchStr)
	} else {
		clientOs, clientArch, err = remote.GetClientPlatform(ctx, genconn.MakeSSHShellClient(client))
	}
	if err != nil {
		conn.Infof(ctx, "ERROR detecting client platform: %v\n", err)
		return fmt.Errorf("error detecting client platform: %w", err)
	}
	conn.Infof(ctx, "detected remote platform os:%s arch:%s\n", clientOs, clientArch)
	err = remote.CpWshToRemote(ctx, client, clientOs, clientArch)
	if err != nil {
		conn.Infof(ctx, "ERROR copying wsh binary to remote: %v\n", err)
		return fmt.Errorf("error copying wsh binary to remote: %w", err)
	}
	conn.Infof(ctx, "successfully installed wsh\n")
	return nil
}

func (conn *SSHConn) GetClient() *ssh.Client {
	conn.lock.Lock()
	defer conn.lock.Unlock()
	return conn.Client
}

func (conn *SSHConn) GetForwardAgent() bool {
	conn.lock.Lock()
	defer conn.lock.Unlock()
	return conn.ForwardAgent
}

func (conn *SSHConn) GetMonitor() *ConnMonitor {
	conn.lock.Lock()
	defer conn.lock.Unlock()
	return conn.Monitor
}

func (conn *SSHConn) WaitForConnect(ctx context.Context) error {
	for {
		status := conn.DeriveConnStatus()
		if status.Status == Status_Connected {
			return nil
		}
		if status.Status == Status_Connecting {
			select {
			case <-ctx.Done():
				return fmt.Errorf("context timeout")
			case <-time.After(100 * time.Millisecond):
				continue
			}
		}
		if status.Status == Status_Init || status.Status == Status_Disconnected {
			return fmt.Errorf("disconnected")
		}
		if status.Status == Status_Error {
			return fmt.Errorf("error: %v", status.Error)
		}
		return fmt.Errorf("unknown status: %q", status.Status)
	}
}

// ForceReconnect performs an involuntary close (preserves password cache) then
// Connect under a single lifecycleLock hold. Used by stalled "Reconnect Now"
// (UX-1.3) so a healthy-looking but stalled connection can be healed without
// ConnDisconnect clearing credentials.
//
// Holding the lock across close+connect closes the race where CloseInvoluntary
// fires ConnChange → scheduler AttemptReconnect acquires lifecycleLock before
// the user's Force Connect (which then hits "already connecting/connected").
// Concurrent Force calls serialize on the same lock; a second call that finds
// the conn already healthy after the first finishes is a no-op (double-click).
func (conn *SSHConn) ForceReconnect(ctx context.Context, connFlags *wconfig.ConnKeywords) error {
	conn.lifecycleLock.Lock()
	defer conn.lifecycleLock.Unlock()

	status := conn.GetStatus()
	health := conn.GetConnHealthStatus()

	// Double-click / serialized second Force after a successful heal: do not
	// tear down a just-reconnected healthy session. Stall path is Connected+Stalled.
	if status == Status_Connected && health != ConnHealthStatus_Stalled {
		conn.Infof(ctx, "ForceReconnect: already connected (health=%q), no-op\n", health)
		return nil
	}

	if status == Status_Connected || status == Status_Connecting {
		conn.Infof(ctx, "ForceReconnect: involuntary close while status=%q health=%q (preserve password cache)\n", status, health)
		conn.closeWithLifecycleLock(false /* clearPassword */)
	}
	return conn.connectWithLifecycleLock(ctx, connFlags)
}

// SetAuthQueueWaiting marks whether this connection is blocked waiting for the
// per-window auth prompt lock (UX-1.6 "Waiting to sign in…").
func (conn *SSHConn) SetAuthQueueWaiting(waiting bool) {
	changed := false
	conn.WithLock(func() {
		if conn.AuthQueueWaiting != waiting {
			conn.AuthQueueWaiting = waiting
			changed = true
		}
	})
	if changed {
		conn.FireConnChangeEvent()
	}
}

// SetAuthQueueWaitingByName looks up a connection by name and sets AuthQueueWaiting.
// Safe no-op when the name is empty/local/unknown (used from userinput package).
func SetAuthQueueWaitingByName(connName string, waiting bool) {
	if connName == "" || IsLocalConnName(connName) {
		return
	}
	connOpts, err := remote.ParseOpts(connName)
	if err != nil {
		return
	}
	conn := MaybeGetConn(connOpts)
	if conn == nil {
		return
	}
	conn.SetAuthQueueWaiting(waiting)
}

// does not return an error since that error is stored inside of SSHConn
func (conn *SSHConn) Connect(ctx context.Context, connFlags *wconfig.ConnKeywords) error {
	conn.lifecycleLock.Lock()
	defer conn.lifecycleLock.Unlock()
	return conn.connectWithLifecycleLock(ctx, connFlags)
}

// connectWithLifecycleLock performs Connect assuming lifecycleLock is held.
// Callers: Connect and ForceReconnect (close+connect under one lock).
func (conn *SSHConn) connectWithLifecycleLock(ctx context.Context, connFlags *wconfig.ConnKeywords) error {
	blocklogger.Infof(ctx, "\n")
	var connectAllowed bool
	conn.WithLock(func() {
		if conn.Status == Status_Connecting || conn.Status == Status_Connected {
			connectAllowed = false
		} else {
			conn.Status = Status_Connecting
			conn.Error = ""
			// Explicit Connect clears sticky suppress (UX-0.1 / UX-0.5).
			// Auto paths (EnsureConnection, AttemptReconnect) must check
			// SuppressAutoReconnect before calling Connect so they no-op.
			conn.SuppressAutoReconnect = false
			// Clear stale give-up state at the start of any Connect so a manual
			// retry does not keep old max-duration / refused copy if it fails again.
			conn.ReconnectGaveUp = false
			conn.ReconnectStopReason = ""
			connectAllowed = true
		}
	})
	if !connectAllowed {
		conn.Infof(ctx, "cannot connect to %q when status is %q\n", conn.GetName(), conn.GetStatus())
		return fmt.Errorf("cannot connect to %q when status is %q", conn.GetName(), conn.GetStatus())
	}
	conn.Infof(ctx, "trying to connect to %q...\n", conn.GetName())
	conn.FireConnChangeEvent()

	// Inject cached password into connFlags so sshclient uses it without prompting
	cachedPw := conn.getCachedPassword()
	if cachedPw != nil && connFlags.SshPasswordSecretName == nil {
		conn.Infof(ctx, "using cached password for reconnection\n")
	}

	conn.WithLock(func() {
		conn.LastConnectTryAt = time.Now().UnixMilli()
	})

	// Mark PendingAuth before the SSH handshake so other goroutines for the same
	// connection wait instead of queuing up additional Connect() calls.
	conn.setPendingAuth()
	defer conn.clearPendingAuth()

	// Child context so PauseAutoReconnect / CancelAuth can hard-abort the dial
	// and password wait (A2 / A3) without waiting for network timeouts.
	// IMPORTANT: parent ctx deadline (scheduler / EnsureConnection) must NOT be
	// treated as user Cancel — that was setting sticky suppress on every timed-out
	// reconnect and freezing auto-retry for all hosts that hit a timeout.
	connectCtx, connectCancel := context.WithCancel(ctx)
	conn.lock.Lock()
	conn.userAbortConnect = false
	conn.connectCancel = connectCancel
	conn.lock.Unlock()
	defer func() {
		connectCancel()
		conn.lock.Lock()
		conn.connectCancel = nil
		conn.lock.Unlock()
	}()

	err := conn.connectInternal(connectCtx, connFlags)

	if err != nil {
		errorCode, errorSubCode := remote.ClassifyConnError(err)
		isContextError := errors.Is(err, context.Canceled) || errors.Is(err, context.DeadlineExceeded)
		conn.lock.Lock()
		userAbort := conn.userAbortConnect
		conn.userAbortConnect = false
		conn.lock.Unlock()

		// Sticky suppress only for:
		//  - userAbort (Stop / AbortConnect), or
		//  - coded user-cancelled from password UI Cancel ("Canceled by the user").
		// Parent scheduler/Ensure timeouts must NOT suppress.
		if userAbort {
			errorCode = remote.ConnErrCode_UserCancelled
		} else if errorCode != remote.ConnErrCode_UserCancelled {
			if strings.Contains(err.Error(), "Canceled by the user") {
				errorCode = remote.ConnErrCode_UserCancelled
			}
		}
		conn.Infof(ctx, "ERROR [%s/%s] %v\n\n", errorCode, errorSubCode, err)
		conn.WithLock(func() {
			// If PauseAutoReconnect already moved us to Disconnected, keep it.
			if conn.Status == Status_Connecting {
				conn.Status = Status_Error
			}
			if conn.Error == "" {
				conn.Error = err.Error()
			}
			conn.LastErrorCode = errorCode
			// Sticky suppress ONLY for real user Stop/Cancel or permanent failures.
			// Never for dial timeouts / network errors (those must keep auto-retrying).
			if remote.IsPermanentConnError(errorCode) || errorCode == remote.ConnErrCode_UserCancelled {
				conn.SuppressAutoReconnect = true
			}
		})
		// Clear cached password / authPromptState ONLY when the server rejected
		// credentials (wrong password/key). Network flaps ("handshake failed",
		// EOF, reset) must keep the cache so reconnect is silent when the path returns.
		if remote.IsCredentialRejected(errorCode, errorSubCode) {
			conn.clearCachedPassword()
			conn.authPromptState.Store(authPromptUnknown)
			// Re-prompt for a new password (not after user Cancel/Stop suppress).
			if !conn.IsSuppressAutoReconnect() {
				go conn.requestPasswordRePrompt()
			}
		}
		// User-input timeout with no cached password (cold start UI race): re-prompt.
		// Do not clear cache here — timeout is not credential rejection.
		if errorCode == remote.ConnErrCode_UserTimeout && !conn.IsSuppressAutoReconnect() && conn.getCachedPassword() == nil {
			go conn.requestPasswordRePrompt()
		}
		conn.closeInternal_withlifecyclelock(nil)
		telemetry.GoUpdateActivityWrap(wshrpc.ActivityUpdate{
			Conn: map[string]int{"ssh:connecterror": 1},
		}, "ssh-connconnect")
		telemetry.GoRecordTEventWrap(&telemetrydata.TEvent{
			Event: "conn:connecterror",
			Props: telemetrydata.TEventProps{
				ConnType:         "ssh",
				ConnErrorCode:    errorCode,
				ConnSubErrorCode: errorSubCode,
				ConnContextError: isContextError,
			},
		})
	} else {
		conn.Infof(ctx, "successfully connected (wsh:%v)\n\n", conn.WshEnabled.Load())
		var connName string
		var interactivePromptUsed bool
		conn.WithLock(func() {
			conn.Status = Status_Connected
			// Recency for frecency (session-scoped). ConnectCount is NOT bumped
			// here — durable reconnects / password re-auth would inflate the
			// ranking. Count is recorded via RecordConnectionUsage on CreateTab.
			conn.LastConnectTime = time.Now().UnixMilli()
			connName = conn.GetName()
			conn.LastErrorCode = "" // clear error code on success
			// Any successful connect clears give-up (manual, scheduler, Ensure).
			conn.ReconnectGaveUp = false
			conn.ReconnectStopReason = ""
			conn.ReconnectError = ""
			conn.AuthQueueWaiting = false
			// authPromptState is set in connectInternal before we get here.
			interactivePromptUsed = conn.authPromptState.Load() == authPromptUsed
			if conn.ActiveConnNum == 0 {
				conn.ActiveConnNum = int(activeConnCounter.Add(1))
			}
		})
		telemetry.GoUpdateActivityWrap(wshrpc.ActivityUpdate{
			Conn: map[string]int{"ssh:connect": 1},
		}, "ssh-connconnect")
		telemetry.GoRecordTEventWrap(&telemetrydata.TEvent{
			Event: "conn:connect",
			Props: telemetrydata.TEventProps{
				ConnType: "ssh",
			},
		})
		// Persist authpromptused (cold-start password classification). ConnectCount
		// is persisted from RecordConnectionUsage when the user opens a new tab.
		persistErr := wconfig.SetConnectionsConfigValue(connName, waveobj.MetaMapType{
			"conn:authpromptused": interactivePromptUsed,
		})
		if persistErr != nil {
			log.Printf("warning: error writing connection persistence fields to connections file: %v\n", persistErr)
		}
	}
	conn.FireConnChangeEvent()
	if err != nil {
		return err
	}

	// logic for saving connection and potential flags (we only save once a connection has been made successfully)
	// at the moment, identity files is the only saved flag
	var identityFiles []string
	existingConnection, ok := conn.getConnectionConfig()
	if ok {
		identityFiles = existingConnection.SshIdentityFile
	}
	if err != nil {
		// i do not consider this a critical failure
		log.Printf("config read error: unable to save connection %s: %v", conn.GetName(), err)
	}

	meta := make(map[string]any)
	if connFlags.SshIdentityFile != nil {
		for _, identityFile := range connFlags.SshIdentityFile {
			if utilfn.ContainsStr(identityFiles, identityFile) {
				continue
			}
			identityFiles = append(identityFiles, connFlags.SshIdentityFile...)
		}
		meta["ssh:identityfile"] = identityFiles
	}
	err = wconfig.SetConnectionsConfigValue(conn.GetName(), meta)
	if err != nil {
		// i do not consider this a critical failure
		log.Printf("config write error: unable to save connection %s: %v", conn.GetName(), err)
	}
	return nil
}

// setPendingAuth marks the connection as waiting for user auth input.
// Returns true if this call set the flag (caller should proceed with auth).
// Returns false if another goroutine already set it (caller should wait).
func (conn *SSHConn) setPendingAuth() bool {
	set := false
	conn.WithLock(func() {
		if !conn.PendingAuth {
			conn.PendingAuth = true
			conn.pendingAuthDone = make(chan struct{})
			set = true
		}
	})
	return set
}

// clearPendingAuth clears the PendingAuth flag and wakes any waiters.
func (conn *SSHConn) clearPendingAuth() {
	conn.WithLock(func() {
		conn.PendingAuth = false
		if conn.pendingAuthDone != nil {
			close(conn.pendingAuthDone)
			conn.pendingAuthDone = nil
		}
	})
}

// waitForPendingAuth blocks until PendingAuth is cleared or ctx expires.
func (conn *SSHConn) waitForPendingAuth(ctx context.Context) error {
	conn.lock.Lock()
	ch := conn.pendingAuthDone
	conn.lock.Unlock()
	if ch == nil {
		return nil
	}
	select {
	case <-ch:
		return nil
	case <-ctx.Done():
		return ctx.Err()
	}
}

// isWithinConnectCooldown returns true if a Connect() was attempted within the last N seconds.
func (conn *SSHConn) isWithinConnectCooldown() bool {
	conn.lock.Lock()
	last := conn.LastConnectTryAt
	conn.lock.Unlock()
	if last == 0 {
		return false
	}
	return time.Now().UnixMilli()-last < 5000
}

// cachePassword stores the password for future reconnect attempts.
func (conn *SSHConn) cachePassword(password string) {
	conn.WithLock(func() {
		conn.CachedPassword = &password
	})
}

// clearCachedPassword removes the cached password (on auth failure or explicit disconnect).
func (conn *SSHConn) clearCachedPassword() {
	conn.WithLock(func() {
		conn.CachedPassword = nil
	})
}

// getCachedPassword returns the cached password, or nil if none.
func (conn *SSHConn) getCachedPassword() *string {
	conn.lock.Lock()
	defer conn.lock.Unlock()
	return conn.CachedPassword
}

// requestPasswordRePrompt launches a background goroutine that independently
// prompts the user for a password. It is NOT tied to any Connect() lifecycle.
// When the user submits a password, it is cached and a new Connect() is triggered.
// On timeout or user cancel, the goroutine exits silently.
func (conn *SSHConn) requestPasswordRePrompt() {
	go func() {
		defer func() {
			panichandler.PanicHandler("conncontroller:requestPasswordRePrompt", recover())
		}()
		// Do not re-prompt after user Cancel / Stop (A3).
		if conn.IsSuppressAutoReconnect() {
			log.Printf("[conn:%s] requestPasswordRePrompt: suppressed, skip", conn.GetName())
			return
		}
		ctx, cancelFn := context.WithTimeout(context.Background(), 120*time.Second)
		defer cancelFn()
		request := &userinput.UserInputRequest{
			ResponseType: "text",
			// UX-1.4: Add "Incorrect password" feedback so the user knows why
			// they're being re-prompted (auth-failed triggered this path).
			QueryText:  fmt.Sprintf("Incorrect password — please try again.\n\nPassword for connection  \n%s\n\nPassword:", conn.GetName()),
			Markdown:   true,
			Title:      "Password Authentication",
			PromptType: "password",
			ConnName:   conn.GetName(),
		}
		response, err := userinput.GetUserInput(ctx, request)
		if err != nil {
			log.Printf("[conn:%s] requestPasswordRePrompt: user input error: %v", conn.GetName(), err)
			return
		}
		if response.Text == "" {
			return
		}
		if conn.IsSuppressAutoReconnect() {
			log.Printf("[conn:%s] requestPasswordRePrompt: suppressed after prompt, skip connect", conn.GetName())
			return
		}
		conn.cachePassword(response.Text)
		log.Printf("[conn:%s] requestPasswordRePrompt: password cached, triggering reconnect", conn.GetName())
		// Trigger reconnect with the newly cached password. Use background context
		// since this is a new, independent connection attempt.
		_ = conn.Connect(context.Background(), &wconfig.ConnKeywords{})
	}()
}

// canAutoReconnectLocked returns true if the scheduler can auto-reconnect
// without user input. Must be called with conn.lock held. Delegates to the
// single source of truth in canReconnectWithoutPromptLocked.
func (conn *SSHConn) canAutoReconnectLocked() bool {
	return conn.canReconnectWithoutPromptLocked()
}

// canReconnectWithoutPromptLocked returns true if the connection can be
// re-established without an interactive user prompt (password entry, key
// passphrase, or keyboard-interactive challenge). Must be called with
// conn.lock held. This is the single source of truth for auto-reconnect
// eligibility used by the reconnect scheduler, system resume fast-path, and
// the UI CanAutoReconnect flag.
//
// Decision order:
//  1. Cached password (in-memory, from a prior successful prompt) — replayable.
//  2. Last error was auth-failed — credential is wrong; retry won't help, so
//     skip the scheduler and wait for the user to re-auth.
//  3. Runtime auth-prompt flag (set after a successful handshake, or seeded
//     from connections.json conn:authpromptused on cold start):
//     - authPromptNone: no prompt was needed (unencrypted key, agent key, or
//     replayable secret) — auto-reconnect is safe.
//     - authPromptUsed: a prompt was needed and no password was cached (cached
//     password is checked in step 1) — not replayable, skip auto-reconnect.
//  4. Flag unknown (never connected, or cleared after auth failure): fall back
//     to the config-based check in canReconnectFromConfig, which inspects
//     ~/.ssh/config for a publickey (covers key-based connections that only set
//     conn:wshenabled in connections.json).
func (conn *SSHConn) canReconnectWithoutPromptLocked() bool {
	// User Disconnect / Stop auto-retry / password Cancel / permanent failure
	// — no auto-reconnect until explicit Reconnect (UX-0.1, UX-0.4, UX-0.5).
	if conn.SuppressAutoReconnect {
		return false
	}
	// Permanent handshake failures (host-key, known_hosts, config) never auto-retry.
	if remote.IsPermanentConnError(conn.LastErrorCode) {
		return false
	}
	// A cached password can be replayed without prompting.
	if conn.CachedPassword != nil {
		return true
	}
	// If the last connect failed with auth-failed, the credential is wrong.
	// Retry won't help — wait for the user to re-auth (requestPasswordRePrompt)
	// or fix the key. This prevents a retry storm for revoked keys/credentials.
	if conn.LastErrorCode == "auth-failed" {
		return false
	}
	// Password Cancel: sticky until manual Reconnect (also sets suppress above,
	// but keep the code check for safety if suppress was cleared incorrectly).
	if conn.LastErrorCode == remote.ConnErrCode_UserCancelled {
		return false
	}
	// Re-seed from connections.json if still unknown (covers test conns created
	// without going through getConnInternal, and late-written config values).
	conn.seedAuthPromptStateFromConfig_nolock()
	switch conn.authPromptState.Load() {
	case authPromptNone:
		// Last successful connect used no prompt (replayable key/secret).
		return true
	case authPromptUsed:
		// Last successful connect needed a prompt and no password was cached
		// (cached password is checked above). Not replayable.
		return false
	default:
		// Unknown (never connected, or cleared after auth failure): fall back to
		// the config-based check, which inspects connections.json and ~/.ssh/config
		// for a publickey. Uses conn.getConnectionConfig() so the connections.json
		// settings (batch mode, password secret, preferred auth) are respected.
		return conn.canReconnectFromKeywordsOrPubkey()
	}
}

// ForceAuthPromptNoneForTest marks a connection as last-connected without an
// interactive prompt. Used by startup reconnect tests so EnsureConnection is
// not deferred by the interactive-auth cold-start path.
func ForceAuthPromptNoneForTest(conn *SSHConn) {
	if conn == nil {
		return
	}
	conn.authPromptState.Store(authPromptNone)
}

// ForceAuthPromptUsedForTest marks a connection as needing an interactive prompt
// (password/passphrase). Used by tests of the deferred-startup path.
func ForceAuthPromptUsedForTest(conn *SSHConn) {
	if conn == nil {
		return
	}
	conn.authPromptState.Store(authPromptUsed)
}

// seedAuthPromptStateFromConfig_nolock loads conn:authpromptused from
// connections.json into authPromptState when the runtime flag is still unknown.
// Must be called with conn.lock held (or before the conn is shared).
func (conn *SSHConn) seedAuthPromptStateFromConfig_nolock() {
	if conn.authPromptState.Load() != authPromptUnknown {
		return
	}
	connConfig, ok := conn.getConnectionConfig()
	if !ok || connConfig.ConnAuthPromptUsed == nil {
		return
	}
	if *connConfig.ConnAuthPromptUsed {
		conn.authPromptState.Store(authPromptUsed)
	} else {
		conn.authPromptState.Store(authPromptNone)
	}
}

// canReconnectFromKeywordsOrPubkey is the config-based fallback for a conn that
// exists in the controller map. It checks connections.json (via the conn's
// getConnectionConfig, which respects the test hook) and ~/.ssh/config (via
// HasPublicKeyAuth) to determine if a non-interactive auth method is available.
// Must be called with conn.lock held.
func (conn *SSHConn) canReconnectFromKeywordsOrPubkey() bool {
	connConfig, ok := conn.getConnectionConfig()
	if ok && connKeywordsAllowReconnect(&connConfig) {
		return true
	}
	return hasPublicKeyAuthForConn(conn.GetName())
}

// CanReconnectWithoutPrompt returns true if a connection can be re-established
// without an interactive user prompt. This is the single source of truth for
// auto-reconnect eligibility used by the reconnect scheduler (onConnectionDown),
// the system resume fast-path (HandleSystemResume), and the UI CanAutoReconnect
// flag (via DeriveConnStatus -> canAutoReconnectLocked).
func CanReconnectWithoutPrompt(connName string) bool {
	if IsLocalConnName(connName) {
		return true
	}
	connOpts, err := remote.ParseOpts(connName)
	if err != nil {
		return canReconnectFromConfigByName(connName)
	}
	conn := MaybeGetConn(connOpts)
	if conn != nil {
		conn.lock.Lock()
		defer conn.lock.Unlock()
		return conn.canReconnectWithoutPromptLocked()
	}
	return canReconnectFromConfigByName(connName)
}

// connKeywordsAllowReconnect checks connections.json settings (batch mode,
// password secret, preferred auth, password/kbd disabled) for the config-based
// fallback. Returns true if the connections.json settings indicate a non-
// interactive auth method. Does NOT check ~/.ssh/config (use HasPublicKeyAuth
// for that). A nil connConfig returns false.
func connKeywordsAllowReconnect(connConfig *wconfig.ConnKeywords) bool {
	if connConfig == nil {
		return false
	}
	if utilfn.SafeDeref(connConfig.SshBatchMode) {
		return true
	}
	if connConfig.SshPasswordSecretName != nil && *connConfig.SshPasswordSecretName != "" {
		return true
	}
	if connConfig.SshPreferredAuthentications != nil {
		hasInteractive := false
		for _, method := range connConfig.SshPreferredAuthentications {
			if method == "password" || method == "keyboard-interactive" {
				hasInteractive = true
				break
			}
		}
		if !hasInteractive {
			return true
		}
	}
	passwordAuth := connConfig.SshPasswordAuthentication == nil || utilfn.SafeDeref(connConfig.SshPasswordAuthentication)
	kbdAuth := connConfig.SshKbdInteractiveAuthentication == nil || utilfn.SafeDeref(connConfig.SshKbdInteractiveAuthentication)
	return !(passwordAuth || kbdAuth)
}

// hasPublicKeyAuthForTest, when non-nil, overrides the ~/.ssh/config publickey
// check so tests are deterministic (independent of the host's ssh config).
var hasPublicKeyAuthForTest func(connName string) bool

// hasPublicKeyAuthForConn checks ~/.ssh/config for a publickey (IdentityFile
// with PubkeyAuthentication enabled). It parses the connName to extract the
// host and delegates to remote.HasPublicKeyAuth.
func hasPublicKeyAuthForConn(connName string) bool {
	if hasPublicKeyAuthForTest != nil {
		return hasPublicKeyAuthForTest(connName)
	}
	opts, err := remote.ParseOpts(connName)
	if err != nil {
		return false
	}
	return remote.HasPublicKeyAuth(opts.SSHHost)
}

// canReconnectFromConfigByName is the config-based fallback for a connection
// that does NOT exist in the controller map (e.g., cold start before GetConn).
// It reads connections.json directly and checks ~/.ssh/config for a publickey.
//
// Order:
//  1. conn:authpromptused=true → cannot silent-reconnect (needs a prompt)
//  2. conn:authpromptused=false → can silent-reconnect (prior key/secret auth)
//  3. connections.json keywords (batch mode, password secret, preferred auth)
//  4. ~/.ssh/config publickey (IdentityFile present)
func canReconnectFromConfigByName(connName string) bool {
	config := wconfig.GetWatcher().GetFullConfig()
	connConfig, ok := config.Connections[connName]
	if ok {
		if connConfig.ConnAuthPromptUsed != nil {
			// Persisted from a prior successful handshake — trust it over the
			// publickey false-positive (local IdentityFiles that this host
			// does not accept).
			return !*connConfig.ConnAuthPromptUsed
		}
		if connKeywordsAllowReconnect(&connConfig) {
			return true
		}
	}
	return hasPublicKeyAuthForConn(connName)
}

func (conn *SSHConn) WithLock(fn func()) {
	conn.lock.Lock()
	defer conn.lock.Unlock()
	fn()
}

func WithLockRtn[T any](conn *SSHConn, fn func() T) T {
	conn.lock.Lock()
	defer conn.lock.Unlock()
	return fn()
}

func isWshEnabledInConfig(config wconfig.FullConfigType, connSettings wconfig.ConnKeywords) bool {
	if connSettings.ConnWshEnabled != nil {
		return *connSettings.ConnWshEnabled
	}
	return config.Settings.ConnWshEnabled
}

// CanUseWsh tells whether the shells of a remote connection can rely on wsh. Only a live connection knows
// for sure; before that (and between two connects) the config decides, which is also where the user's
// refusal to install wsh is stored.
func CanUseWsh(connName string) bool {
	opts, err := remote.ParseOpts(connName)
	if err != nil {
		return false
	}
	config := wconfig.GetWatcher().GetFullConfig()
	conn := MaybeGetConn(opts)
	if conn == nil {
		return isWshEnabledInConfig(config, config.Connections[connName])
	}
	if conn.GetStatus() == Status_Connected {
		return conn.WshEnabled.Load()
	}
	connSettings, _ := conn.getConnectionConfig()
	return isWshEnabledInConfig(config, connSettings)
}

// returns (enable-wsh, ask-before-install)
func (conn *SSHConn) getConnWshSettings() (bool, bool) {
	config := wconfig.GetWatcher().GetFullConfig()
	askBeforeInstall := wconfig.DefaultBoolPtr(config.Settings.ConnAskBeforeWshInstall, true)
	connSettings, ok := conn.getConnectionConfig()
	enableWsh := isWshEnabledInConfig(config, connSettings)
	if ok {
		// if the connection object exists, and conn:askbeforewshinstall is not set, the user must have allowed it
		// TODO: in v0.12+ this should be removed.  we'll explicitly write a "false" into the connection object on successful connection
		if connSettings.ConnAskBeforeWshInstall == nil {
			askBeforeInstall = false
		} else {
			askBeforeInstall = *connSettings.ConnAskBeforeWshInstall
		}
	}
	return enableWsh, askBeforeInstall
}

type WshCheckResult struct {
	WshEnabled    bool
	ClientVersion string
	NoWshReason   string
	NoWshCode     string
	WshError      error
}

// returns (wsh-enabled, clientVersion, text-reason, wshError)
func (conn *SSHConn) tryEnableWsh(ctx context.Context, clientDisplayName string) WshCheckResult {
	conn.Infof(ctx, "running tryEnableWsh...\n")
	enableWsh, askBeforeInstall := conn.getConnWshSettings()
	conn.Infof(ctx, "wsh settings enable:%v ask:%v\n", enableWsh, askBeforeInstall)
	if !enableWsh {
		return WshCheckResult{NoWshReason: "conn:wshenabled set to false", NoWshCode: NoWshCode_Disabled}
	}
	if askBeforeInstall {
		allowInstall, err := conn.getPermissionToInstallWsh(ctx, clientDisplayName)
		if err != nil {
			log.Printf("error getting permission to install wsh: %v\n", err)
			return WshCheckResult{NoWshReason: "error getting user permission to install", NoWshCode: NoWshCode_PermissionError, WshError: err}
		}
		if !allowInstall {
			return WshCheckResult{NoWshReason: "user selected not to install wsh extensions", NoWshCode: NoWshCode_UserDeclined}
		}
	}
	err := conn.OpenDomainSocketListener(ctx)
	if err != nil {
		conn.Infof(ctx, "ERROR opening domain socket listener: %v\n", err)
		err = fmt.Errorf("error opening domain socket listener: %w", err)
		return WshCheckResult{NoWshReason: "error opening domain socket", NoWshCode: NoWshCode_DomainSocketError, WshError: err}
	}
	needsInstall, clientVersion, osArchStr, err := conn.startConnServerWithRetry(ctx, false, true)
	if err != nil {
		conn.Infof(ctx, "ERROR starting conn server: %v\n", err)
		return WshCheckResult{NoWshReason: "error starting connserver", NoWshCode: NoWshCode_ConnServerStartError, WshError: fmt.Errorf("error starting conn server: %w", err)}
	}
	if needsInstall {
		conn.Infof(ctx, "connserver needs to be (re)installed\n")
		err = conn.InstallWsh(ctx, osArchStr)
		if err != nil {
			conn.Infof(ctx, "ERROR installing wsh: %v\n", err)
			return WshCheckResult{NoWshReason: "error installing wsh/connserver", NoWshCode: NoWshCode_InstallError, WshError: fmt.Errorf("error installing wsh: %w", err)}
		}
		needsInstall, clientVersion, _, err = conn.startConnServerWithRetry(ctx, true, true)
		if err != nil {
			conn.Infof(ctx, "ERROR starting conn server (after install): %v\n", err)
			return WshCheckResult{NoWshReason: "error starting connserver", NoWshCode: NoWshCode_PostInstallStartError, WshError: fmt.Errorf("error starting conn server (after install): %w", err)}
		}
		if needsInstall {
			conn.Infof(ctx, "conn server not installed correctly (after install)\n")
			err = fmt.Errorf("conn server not installed correctly (after install)")
			return WshCheckResult{NoWshReason: "connserver not installed properly", NoWshCode: NoWshCode_InstallVerifyError, WshError: err}
		}
		return WshCheckResult{WshEnabled: true, ClientVersion: clientVersion}
	} else {
		return WshCheckResult{WshEnabled: true, ClientVersion: clientVersion}
	}
}

func (conn *SSHConn) getConnectionConfig() (wconfig.ConnKeywords, bool) {
	if getConnectionConfigTestHook != nil {
		return getConnectionConfigTestHook(conn)
	}
	config := wconfig.GetWatcher().GetFullConfig()
	connSettings, ok := config.Connections[conn.GetName()]
	if !ok {
		return wconfig.ConnKeywords{}, false
	}
	return connSettings, true
}

func (conn *SSHConn) persistWshInstalled(ctx context.Context, result WshCheckResult) {
	conn.WshEnabled.Store(result.WshEnabled)
	conn.SetWshError(result.WshError)
	conn.WithLock(func() {
		conn.NoWshReason = result.NoWshReason
		conn.WshVersion = result.ClientVersion
	})
	// Don't persist conn:wshenabled=false if wsh failed due to a technical error.
	// This allows the next connection attempt to retry wsh startup instead of
	// permanently recording a transient failure as a user decision.
	if result.WshError != nil && !result.WshEnabled {
		return
	}
	connConfig, ok := conn.getConnectionConfig()
	if ok && connConfig.ConnWshEnabled != nil {
		return
	}
	meta := make(map[string]any)
	meta["conn:wshenabled"] = result.WshEnabled
	err := wconfig.SetConnectionsConfigValue(conn.GetName(), meta)
	if err != nil {
		conn.Infof(ctx, "WARN could not write conn:wshenabled=%v to connections.json: %v\n", result.WshEnabled, err)
		log.Printf("warning: error writing to connections file: %v", err)
	}
	// doesn't return an error since none of this is required for connection to work
}

// halfCloser is the interface for connections that support half-close
// (shutting down the write side while keeping the read side open).
// This is implemented by *net.TCPConn (sends TCP FIN) and ssh.Channel
// (sends SSH_MSG_CHANNEL_EOF via CloseWrite).
type halfCloser interface {
	CloseWrite() error
}

// copyBoth performs bidirectional copying between two connections.
// It spawns two goroutines (one per direction). When one direction
// reaches EOF, it does a half-close (CloseWrite) on the destination
// so the peer knows no more data is coming. This is critical for
// protocols like HTTP that reuse connections — without the half-close,
// the browser would think the connection is still alive and try to
// reuse a dead tunnel, causing subsequent requests to silently fail.
//
// Both sides support half-close:
//   - *net.TCPConn (from listener.Accept / net.Dial) — sends TCP FIN
//   - chanConn (from ssh.Client.Dial, embeds ssh.Channel) — sends SSH_MSG_CHANNEL_EOF
//
// After both directions complete, both connections are fully closed.
func copyBoth(a net.Conn, b net.Conn) {
	copyBothWithName(nil, nil, a, b, "", "")
}

// copyBothWithName is like copyBoth but logs via conn.Debugf when verbose
// mode is enabled on the connection block.
func copyBothWithName(ctx context.Context, conn *SSHConn, a net.Conn, b net.Conn, nameA, nameB string) {
	var wg sync.WaitGroup
	wg.Add(2)

	copyAndHalfClose := func(dst, src net.Conn, dstName, srcName string) {
		defer wg.Done()
		n, err := io.Copy(dst, src)
		if conn != nil {
			if err != nil {
				conn.Debugf(ctx, "[portforward] %s→%s: copy ended after %d bytes, error: %v", srcName, dstName, n, err)
			} else {
				conn.Debugf(ctx, "[portforward] %s→%s: copy ended after %d bytes (EOF)", srcName, dstName, n)
			}
		}
		// Half-close: signal to dst that no more data will be written.
		// For TCP: sends FIN so the peer knows the write side is done.
		// For SSH channels: sends SSH_MSG_CHANNEL_EOF.
		// Without this, the peer does not know the stream ended and may
		// attempt to reuse a dead channel for subsequent requests.
		if hc, ok := dst.(halfCloser); ok {
			hcerr := hc.CloseWrite()
			if hcerr != nil && conn != nil {
				conn.Debugf(ctx, "[portforward] %s→%s: CloseWrite error: %v", srcName, dstName, hcerr)
			}
		}
	}

	go copyAndHalfClose(a, b, nameA, nameB) // b→a: half-close a when b sends EOF
	go copyAndHalfClose(b, a, nameB, nameA) // a→b: half-close b when a sends EOF

	wg.Wait()
	a.Close()
	b.Close()
	if conn != nil {
		conn.Debugf(ctx, "[portforward] tunnel %s↔%s: both directions done, connections closed", nameA, nameB)
	}
}

// sshForwardType describes the kind of forwarding endpoint.
type sshForwardType string

const (
	forwardTCPListen sshForwardType = "tcp-listen"
	forwardTCPDial   sshForwardType = "tcp-dial"
	forwardUnix      sshForwardType = "unix"
	forwardSOCKS     sshForwardType = "socks"
)

// sshForwardDirection indicates whether the rule is LocalForward or RemoteForward.
type sshForwardDirection int

const (
	forwardLocal  sshForwardDirection = iota // LocalForward
	forwardRemote                            // RemoteForward
)

// sshForwardParsed is the result of parsing a LocalForward/RemoteForward rule.
type sshForwardParsed struct {
	ListenType sshForwardType
	ListenAddr string // "host:port" for tcp, path for unix
	DialType   sshForwardType
	DialAddr   string // "host:port" for tcp, path for unix, "" for socks
}

// parseForwardRule parses a LocalForward/RemoteForward ssh_config rule.
// The rule is space-separated: <listen_spec> <dial_spec>
// For RemoteForward, dial_spec is optional (SOCKS proxy mode).
//
// Each spec is either:
//   - Unix socket path (contains '/')
//   - TCP [bind_address:]port (listen side) or host:hostport (dial side)
//   - Plain port number (listen side only, defaults to 127.0.0.1:port)
func parseForwardRule(rule string, direction sshForwardDirection) (sshForwardParsed, error) {
	parts := strings.Fields(rule)
	switch len(parts) {
	case 0:
		return sshForwardParsed{}, fmt.Errorf("empty forwarding rule")
	case 1:
		if direction == forwardLocal {
			return sshForwardParsed{}, fmt.Errorf("localforward requires <listen_spec> <dial_spec>, got only one argument")
		}
		// RemoteForward with one arg = SOCKS proxy mode
		listenAddr := normalizeTcpListenAddr(parts[0])
		return sshForwardParsed{
			ListenType: forwardTCPListen,
			ListenAddr: listenAddr,
			DialType:   forwardSOCKS,
		}, nil
	case 2:
		return parseTwoPartRule(parts[0], parts[1])
	default:
		return sshForwardParsed{}, fmt.Errorf("forwarding rule has %d arguments, expected 1 or 2", len(parts))
	}
}

// parseTwoPartRule handles the common case of <listen_spec> <dial_spec>.
func parseTwoPartRule(listenSpec, dialSpec string) (sshForwardParsed, error) {
	var listenType sshForwardType
	var listenAddr string

	if isUnixSocket(listenSpec) {
		listenType = forwardUnix
		listenAddr = listenSpec
	} else {
		listenType = forwardTCPListen
		listenAddr = normalizeTcpListenAddr(listenSpec)
	}

	var dialType sshForwardType
	var dialAddr string

	if isUnixSocket(dialSpec) {
		dialType = forwardUnix
		dialAddr = dialSpec
	} else {
		dialType = forwardTCPDial
		dialAddr = dialSpec
	}

	return sshForwardParsed{
		ListenType: listenType,
		ListenAddr: listenAddr,
		DialType:   dialType,
		DialAddr:   dialAddr,
	}, nil
}

// isUnixSocket returns true if the spec looks like a Unix domain socket path.
// Per ssh_config(5): if the argument contains '/', it's a Unix socket.
func isUnixSocket(spec string) bool {
	return strings.Contains(spec, "/")
}

// normalizeTcpListenAddr handles the listen-side TCP address format.
// SSH allows "[bind_address:]port" where bind_address is optional.
// If only a port number is given (e.g. "8765"), we default to "127.0.0.1:8765".
func normalizeTcpListenAddr(addr string) string {
	if strings.Contains(addr, ":") {
		return addr
	}
	// Check if it's a plain port number
	for _, c := range addr {
		if c < '0' || c > '9' {
			return addr // contains non-digit, return as-is
		}
	}
	return "127.0.0.1:" + addr
}

// startPortForwarding sets up local and remote port forwarding tunnels
// based on the merged SSH config keywords.
func (conn *SSHConn) startPortForwarding(ctx context.Context, keywords *wconfig.ConnKeywords) {
	client := conn.GetClient()
	if client == nil {
		return
	}

	// LocalForward: listen locally, dial through SSH to remote
	for _, fwd := range keywords.SshLocalForward {
		parsed, err := parseForwardRule(fwd, forwardLocal)
		if err != nil {
			conn.Infof(ctx, "LocalForward: skipping malformed rule %q: %v\n", fwd, err)
			log.Printf("LocalForward: skipping malformed rule %q: %v", fwd, err)
			continue
		}
		switch {
		case parsed.ListenType == forwardUnix || parsed.DialType == forwardUnix:
			conn.Infof(ctx, "LocalForward: skipping rule %q: Unix socket forwarding not supported\n", fwd)
			log.Printf("LocalForward: skipping rule %q: Unix socket forwarding not supported", fwd)
			continue
		case parsed.DialType == forwardSOCKS:
			// Shouldn't happen for LocalForward, but handle gracefully
			conn.Infof(ctx, "LocalForward: skipping rule %q: SOCKS proxy mode not supported\n", fwd)
			continue
		case parsed.ListenType == forwardTCPListen && parsed.DialType == forwardTCPDial:
			conn.startLocalForwardTCP(ctx, client, fwd, parsed.ListenAddr, parsed.DialAddr)
		}
	}

	// RemoteForward: listen on remote via SSH, dial locally
	for _, fwd := range keywords.SshRemoteForward {
		parsed, err := parseForwardRule(fwd, forwardRemote)
		if err != nil {
			conn.Infof(ctx, "RemoteForward: skipping malformed rule %q: %v\n", fwd, err)
			log.Printf("RemoteForward: skipping malformed rule %q: %v", fwd, err)
			continue
		}
		switch {
		case parsed.ListenType == forwardUnix || parsed.DialType == forwardUnix:
			conn.Infof(ctx, "RemoteForward: skipping rule %q: Unix socket forwarding not supported\n", fwd)
			log.Printf("RemoteForward: skipping rule %q: Unix socket forwarding not supported", fwd)
			continue
		case parsed.DialType == forwardSOCKS:
			conn.Infof(ctx, "RemoteForward: skipping rule %q: SOCKS proxy mode not supported\n", fwd)
			log.Printf("RemoteForward: skipping rule %q: SOCKS proxy mode not supported", fwd)
			continue
		case parsed.ListenType == forwardTCPListen && parsed.DialType == forwardTCPDial:
			conn.startRemoteForwardTCP(ctx, client, fwd, parsed.ListenAddr, parsed.DialAddr)
		}
	}
}

// startLocalForwardTCP starts a TCP LocalForward tunnel.
// Listens on localAddr, dials dialAddr through the SSH client.
func (conn *SSHConn) startLocalForwardTCP(ctx context.Context, client *ssh.Client, rule, localAddr, dialAddr string) {
	listener, err := net.Listen("tcp", localAddr)
	if err != nil {
		conn.Infof(ctx, "LocalForward %s: failed to listen on %s: %v\n", rule, localAddr, err)
		// UX-2.8: Store the failed rule so the frontend can display the error.
		conn.WithLock(func() {
			conn.LocalForwardListeners = append(conn.LocalForwardListeners, ForwardingRule{
				Rule:  fmt.Sprintf("%s -> %s", localAddr, dialAddr),
				Error: err.Error(),
			})
		})
		return
	}
	conn.WithLock(func() {
		conn.LocalForwardListeners = append(conn.LocalForwardListeners, ForwardingRule{
			Listener: listener,
			Rule:     fmt.Sprintf("%s -> %s", localAddr, dialAddr),
		})
	})
	conn.Infof(ctx, "LocalForward started: %s -> %s\n", localAddr, dialAddr)
	conn.Debugf(ctx, "[portforward] LocalForward listening: %s -> %s", localAddr, dialAddr)
	go func() {
		defer panichandler.PanicHandler("conncontroller:localforward-accept", recover())
		for {
			localConn, err := listener.Accept()
			if err != nil {
				conn.Debugf(ctx, "[portforward] LocalForward %s: accept error: %v", localAddr, err)
				return
			}
			conn.Debugf(ctx, "[portforward] LocalForward %s: new connection from %s", localAddr, localConn.RemoteAddr())
			go func(dialAddr string, localConn net.Conn) {
				defer panichandler.PanicHandler("conncontroller:localforward-tunnel", recover())
				defer localConn.Close()
				remoteConn, err := client.Dial("tcp", dialAddr)
				if err != nil {
					conn.Debugf(ctx, "[portforward] LocalForward %s: failed to dial remote %s: %v", localAddr, dialAddr, err)
					return
				}
				defer remoteConn.Close()
				conn.Debugf(ctx, "[portforward] LocalForward %s: tunnel established %s <-> %s", localAddr, localConn.RemoteAddr(), dialAddr)
				copyBothWithName(ctx, conn, localConn, remoteConn, "local", "ssh")
			}(dialAddr, localConn)
		}
	}()
}

// startRemoteForwardTCP starts a TCP RemoteForward tunnel.
// Listens on remoteAddr via SSH client, dials localAddr locally.
func (conn *SSHConn) startRemoteForwardTCP(ctx context.Context, client *ssh.Client, rule, remoteAddr, localAddr string) {
	listener, err := client.Listen("tcp", remoteAddr)
	if err != nil {
		conn.Infof(ctx, "RemoteForward %s: failed to listen on %s: %v\n", rule, remoteAddr, err)
		// UX-2.8: Store the failed rule so the frontend can display the error.
		conn.WithLock(func() {
			conn.RemoteForwardListeners = append(conn.RemoteForwardListeners, ForwardingRule{
				Rule:  fmt.Sprintf("%s -> %s", remoteAddr, localAddr),
				Error: err.Error(),
			})
		})
		return
	}
	conn.WithLock(func() {
		conn.RemoteForwardListeners = append(conn.RemoteForwardListeners, ForwardingRule{
			Listener: listener,
			Rule:     fmt.Sprintf("%s -> %s", remoteAddr, localAddr),
		})
	})
	conn.Infof(ctx, "RemoteForward started: %s -> %s\n", remoteAddr, localAddr)
	conn.Debugf(ctx, "[portforward] RemoteForward listening: %s -> %s", remoteAddr, localAddr)
	go func() {
		defer panichandler.PanicHandler("conncontroller:remoteforward-accept", recover())
		for {
			remoteConn, err := listener.Accept()
			if err != nil {
				conn.Debugf(ctx, "[portforward] RemoteForward %s: accept error: %v", remoteAddr, err)
				return
			}
			conn.Debugf(ctx, "[portforward] RemoteForward %s: new connection from %s", remoteAddr, remoteConn.RemoteAddr())
			go func(localAddr string, remoteConn net.Conn) {
				defer panichandler.PanicHandler("conncontroller:remoteforward-tunnel", recover())
				defer remoteConn.Close()
				localConn, err := net.Dial("tcp", localAddr)
				if err != nil {
					conn.Debugf(ctx, "[portforward] RemoteForward %s: failed to dial local %s: %v", remoteAddr, localAddr, err)
					return
				}
				defer localConn.Close()
				conn.Debugf(ctx, "[portforward] RemoteForward %s: tunnel established %s <-> %s", remoteAddr, remoteConn.RemoteAddr(), localAddr)
				copyBothWithName(ctx, conn, localConn, remoteConn, "local", "ssh")
			}(localAddr, remoteConn)
		}
	}()
}

// returns (connect-error)
func (conn *SSHConn) connectInternal(ctx context.Context, connFlags *wconfig.ConnKeywords) error {
	if connectInternalTestHook != nil {
		return connectInternalTestHook(conn, ctx, connFlags)
	}
	conn.Infof(ctx, "connectInternal %s\n", conn.GetName())
	// Inject connection name into context so GetUserInput can set request.ConnName
	// for proper scoping of password prompts to the right tabs.
	ctx = genconn.ContextWithConnDataAndName(ctx, "", conn.GetName())
	// Inject cached password into context so the password callback uses it
	cachedPw := conn.getCachedPassword()
	// Also check for orphaned passwords (user submitted after previous prompt timed out)
	if cachedPw == nil {
		if orphanedPw := userinput.GetOrphanedPassword(conn.GetName()); orphanedPw != nil {
			conn.cachePassword(*orphanedPw)
			cachedPw = orphanedPw
			conn.Infof(ctx, "using orphaned password from timed-out prompt\n")
		}
	}
	if cachedPw != nil {
		ctx = remote.ContextWithCachedPassword(ctx, cachedPw)
	}
	// When a previous successful handshake needed an interactive prompt and we
	// have no cached password, try password/kbd-interactive before publickey.
	// Otherwise cold-start reconnect burns MaxAuthTries on local IdentityFiles
	// that this host does not accept, fails once, and only then shows the
	// password prompt (feels like "wait one retry").
	// Also prefer interactive when state is unknown and no publickey is configured
	// (password-only hosts on first cold start after a network block).
	conn.WithLock(func() {
		conn.seedAuthPromptStateFromConfig_nolock()
	})
	if cachedPw == nil {
		state := conn.authPromptState.Load()
		preferInteractive := state == authPromptUsed
		if state == authPromptUnknown {
			// No prior session flag: only skip publickey-first when we have no
			// key path (password-only). Key hosts keep default order.
			preferInteractive = !hasPublicKeyAuthForConn(conn.GetName())
		}
		if preferInteractive {
			flagsCopy := *connFlags
			// Override PreferredAuthentications so password methods run first.
			// mergeKeywords in ConnectToClient applies connFlags after ssh config.
			flagsCopy.SshPreferredAuthentications = []string{"password", "keyboard-interactive", "publickey"}
			connFlags = &flagsCopy
			conn.Infof(ctx, "preferring interactive auth methods (state=%d)\n", state)
		}
	}
	connectStart := time.Now()
	client, forwardAgent, _, sshKeywords, authTracker, err := remote.ConnectToClient(ctx, conn.Opts, nil, 0, connFlags)
	connectDuration := time.Since(connectStart)
	if err != nil {
		errorCode, _ := remote.ClassifyConnError(err)
		conn.Infof(ctx, "ERROR ConnectToClient [%s]: %s (duration=%v)\n", errorCode, remote.SimpleMessageFromPossibleConnectionError(err), connectDuration)
		// Cache password even on non-auth failure (timeout, network error)
		// so retry works without re-prompting. Only skip on auth-failed (wrong password).
		if errorCode != "auth-failed" && authTracker != nil && authTracker.PasswordUsed && authTracker.Password != "" {
			conn.cachePassword(authTracker.Password)
			conn.Infof(ctx, "cached password despite connection failure (will be reused on retry)\n")
		}
		return err
	}
	// Cache the password that was used during the handshake (if user entered one)
	if authTracker != nil && authTracker.PasswordUsed && authTracker.Password != "" {
		conn.cachePassword(authTracker.Password)
		conn.Infof(ctx, "cached password for future reconnection\n")
	}
	// Record whether the handshake required an interactive prompt. This drives
	// CanReconnectWithoutPrompt: if no prompt was needed (unencrypted key, agent
	// key, or replayable secret/cache), auto-reconnect can run unattended. If a
	// prompt was used (password typed, key passphrase, keyboard-interactive),
	// auto-reconnect is skipped unless the password was cached (replayable).
	if authTracker.InteractivePromptUsed() {
		conn.authPromptState.Store(authPromptUsed)
		conn.Infof(ctx, "auth: interactive prompt was used during handshake\n")
	} else {
		conn.authPromptState.Store(authPromptNone)
		conn.Infof(ctx, "auth: no interactive prompt needed (replayable credentials)\n")
	}
	conn.Infof(ctx, "ConnectToClient completed in %v\n", connectDuration)
	conn.WithLock(func() {
		if conn.Monitor != nil {
			conn.Monitor.Close()
			conn.Monitor = nil
		}
		conn.Client = client
		conn.ForwardAgent = forwardAgent
		conn.ConnHealthStatus = ConnHealthStatus_Good
		conn.Monitor = MakeConnMonitor(conn, client)
	})
	go func() {
		defer func() {
			panichandler.PanicHandler("conncontroller:waitForDisconnect", recover())
		}()
		conn.waitForDisconnect()
	}()
	fmtAddr := knownhosts.Normalize(fmt.Sprintf("%s@%s", client.User(), client.RemoteAddr().String()))
	conn.Infof(ctx, "normalized knownhosts address: %s\n", fmtAddr)
	clientDisplayName := fmt.Sprintf("%s (%s)", conn.GetName(), fmtAddr)
	// Use a fresh, generous context for wsh startup, decoupled from the connect
	// context. The connect context (typically 5s for reconnects) bounds only the
	// SSH handshake; wsh startup (SSH NewSession, version read, JWT exchange,
	// route registration) needs its own timeout so post-wake reconnects have room
	// to start the connserver without the connect deadline expiring mid-backoff.
	wshCtx, wshCancel := context.WithTimeout(context.Background(), wshStartupTimeout)
	wshStart := time.Now()
	wshResult := conn.tryEnableWsh(wshCtx, clientDisplayName)
	wshCancel()
	conn.Infof(ctx, "tryEnableWsh completed in %v (enabled=%v, code=%s, err=%v)\n", time.Since(wshStart), wshResult.WshEnabled, wshResult.NoWshCode, wshResult.WshError)
	conn.persistWshInstalled(ctx, wshResult)
	if !wshResult.WshEnabled {
		if wshResult.NoWshCode == NoWshCode_Disabled || wshResult.NoWshCode == NoWshCode_UserDeclined {
			// User explicitly opted out of wsh — OK to continue without it
			conn.Infof(ctx, "wsh not enabled: %s\n", wshResult.NoWshReason)
		} else if wshResult.WshError != nil {
			// wsh startup failed with a technical error. Fail the connection so the
			// scheduler retries with a fresh context, rather than leaving the conn in
			// a zombie "Connected-without-wsh" state where durable jobs can never
			// reconnect (no route registered, RemoteReconnectToJobManagerCommand fails).
			// closeInternal_withlifecyclelock (called by Connect on error) cleans up
			// the SSH client, domain socket listener, and monitor.
			conn.Infof(ctx, "wsh startup failed, failing connection (will retry): %v\n", wshResult.WshError)
			return fmt.Errorf("wsh startup failed: %w", wshResult.WshError)
		} else {
			conn.Infof(ctx, "wsh not enabled: %s\n", wshResult.NoWshReason)
		}
		telemetry.GoRecordTEventWrap(&telemetrydata.TEvent{
			Event: "conn:nowsh",
			Props: telemetrydata.TEventProps{
				ConnType:         "ssh",
				ConnWshErrorCode: wshResult.NoWshCode,
			},
		})
	}
	// Start port forwarding with merged SSH config keywords
	if sshKeywords != nil {
		conn.Infof(ctx, "port forwarding keywords: LocalForward=%v RemoteForward=%v\n",
			sshKeywords.SshLocalForward, sshKeywords.SshRemoteForward)
		conn.startPortForwarding(ctx, sshKeywords)
	} else {
		conn.Infof(ctx, "skipping port forwarding: sshKeywords is nil\n")
	}
	return nil
}

func (conn *SSHConn) waitForDisconnect() {
	client := conn.GetClient()
	if client == nil {
		conn.FireConnChangeEvent()
		return
	}
	err := client.Wait()
	if err != nil {
		log.Printf("[conn:%s] client.Wait() returned error: %v", conn.GetName(), err)
	} else {
		log.Printf("[conn:%s] client.Wait() completed (clean disconnect)", conn.GetName())
	}
	conn.lifecycleLock.Lock()

	// Guard: if a new SSH client has been established since we started waiting
	// on this old client, do not disrupt the new connection. This happens when
	// Close() triggers a reconnect that completes before this stale waitForDisconnect
	// goroutine acquires lifecycleLock. Without this guard, we would overwrite
	// Status=Connected with Status=Disconnected and close the new connection's
	// resources (Client, DomainSockListener, ConnController), causing a
	// connection flap and cascading reconnect failures.
	currentClient := conn.GetClient()
	if currentClient != nil && currentClient != client {
		// A new SSH connection is active; this is a stale Wait() on an old
		// client. The new connection's own waitForDisconnect goroutine will
		// handle the new client when it eventually disconnects.
		conn.lifecycleLock.Unlock()
		log.Printf("[conn:%s] stale waitForDisconnect detected, new connection is active; skipping disconnect", conn.GetName())
		return
	}

	// UX-2.1: Overlay hysteresis for brief blips.
	// When auto-reconnect is possible (cached password or replayable key) and
	// not suppressed, defer publishing the disconnected connchange event by
	// ReconnectHysteresisDuration. Status is flipped to Disconnected immediately
	// (without an event) so IsConnected / EnsureConnection / GetAllConnStatus
	// observe the real state during the window, but the event itself is
	// deferred: if a new connection establishes within the window (or an
	// in-flight reconnect attempt succeeds), the event is suppressed entirely —
	// no red overlay flash for sub-second Wi-Fi flaps.
	if conn.shouldDelayDisconnectEvent() {
		conn.WithLock(func() {
			if err != nil && conn.Error == "" {
				conn.Error = err.Error()
			}
			if conn.Status == Status_Connected || conn.Status == Status_Connecting {
				conn.Status = Status_Disconnected
			}
			conn.ConnHealthStatus = ConnHealthStatus_Good
		})
		// Free the dead connection's resources now (a reconnect can start
		// immediately); the delayed event fires from the expiry goroutine below.
		conn.closeInternal_withlifecyclelock(client)
		conn.lifecycleLock.Unlock()
		// Capture the window into a local before spawning the goroutine so the
		// goroutine never re-reads the package var (avoids data races when
		// tests shorten the window).
		hysteresisDelay := ReconnectHysteresisDuration
		go func() {
			defer func() {
				panichandler.PanicHandler("conncontroller:waitForDisconnect-hysteresis", recover())
			}()
			time.Sleep(hysteresisDelay)
			// Re-check under lifecycleLock: any in-flight Connect holds this
			// lock for its whole duration, so by the time we acquire it the
			// reconnect has either established a client or concluded in
			// Error/Disconnected.
			conn.lifecycleLock.Lock()
			defer conn.lifecycleLock.Unlock()
			currentClient = conn.GetClient()
			if currentClient != nil && currentClient != client {
				log.Printf("[conn:%s] disconnect suppressed by hysteresis: new connection active within %v window",
					conn.GetName(), hysteresisDelay)
				return
			}
			// Keep auto-retry going even if the delayed event does not drive
			// onConnectionDown (e.g. status already Error from a failed attempt
			// during the window).
			conn.kickReconnectScheduler()
			if conn.GetStatus() == Status_Disconnected {
				conn.FireConnChangeEvent()
			}
		}()
		return
	}

	defer conn.lifecycleLock.Unlock()

	statusChanged := false
	conn.WithLock(func() {
		// disconnects happen for a variety of reasons (like network, etc. and are typically transient)
		// so we just set the status to "disconnected" here (not error)
		// don't overwrite any existing error (or error status)
		if err != nil && conn.Error == "" {
			conn.Error = err.Error()
		}
		if conn.Status != Status_Error {
			if conn.Status != Status_Disconnected {
				statusChanged = true
			}
			conn.Status = Status_Disconnected
		}
		conn.ConnHealthStatus = ConnHealthStatus_Good
	})
	// Only fire event if we actually changed status (avoid duplicate after explicit Close())
	if statusChanged {
		conn.FireConnChangeEvent()
	}
	conn.closeInternal_withlifecyclelock(client)
}

func (conn *SSHConn) SetWshError(err error) {
	conn.WithLock(func() {
		if err == nil {
			conn.WshError = ""
		} else {
			conn.WshError = err.Error()
		}
	})
}

func (conn *SSHConn) ClearWshError() {
	conn.WithLock(func() {
		conn.WshError = ""
	})
}

func (conn *SSHConn) SetConnHealthStatus(client *ssh.Client, status string) {
	changed := false
	conn.WithLock(func() {
		if conn.Client != client {
			return
		}
		if conn.ConnHealthStatus != status {
			conn.ConnHealthStatus = status
			changed = true
		}
	})
	if changed {
		conn.FireConnChangeEvent()
	}
}

func (conn *SSHConn) GetConnHealthStatus() string {
	var status string
	conn.WithLock(func() {
		status = conn.ConnHealthStatus
	})
	return status
}

func getConnInternal(opts *remote.SSHOpts, createIfNotExists bool) *SSHConn {
	globalLock.Lock()
	defer globalLock.Unlock()
	rtn := clientControllerMap[*opts]
	if rtn == nil && createIfNotExists {
		// Load persisted ConnectCount and auth-prompt flag from connections.json
		var connectCount int64
		var authPromptSeed int32 = authPromptUnknown
		config := wconfig.GetWatcher().GetFullConfig()
		if connSettings, ok := config.Connections[opts.String()]; ok {
			if connSettings.ConnConnectCount != nil {
				connectCount = *connSettings.ConnConnectCount
			}
			// Seed authPromptState so cold-start reconnect knows whether the last
			// successful handshake needed a password/passphrase prompt. Without
			// this, password-auth hosts that also have local IdentityFiles are
			// misclassified as silent-reconnectable via the publickey fallback.
			if connSettings.ConnAuthPromptUsed != nil {
				if *connSettings.ConnAuthPromptUsed {
					authPromptSeed = authPromptUsed
				} else {
					authPromptSeed = authPromptNone
				}
			}
		}
		rtn = &SSHConn{
			lock:             &sync.Mutex{},
			lifecycleLock:    &sync.Mutex{},
			Status:           Status_Init,
			ConnHealthStatus: ConnHealthStatus_Good,
			WshEnabled:       &atomic.Bool{},
			Opts:             opts,
			ConnectCount:     connectCount,
		}
		rtn.authPromptState.Store(authPromptSeed)
		clientControllerMap[*opts] = rtn
	}
	return rtn
}

// does NOT connect, does not return nil
func GetConn(opts *remote.SSHOpts) *SSHConn {
	conn := getConnInternal(opts, true)
	return conn
}

// RecordConnectionUsage bumps ConnectCount + LastConnectTime for a remote
// connection when the user intentionally opens it (e.g. + New Tab / CreateTab).
// Durable-session auto-reconnect does NOT call this — only user-driven tab
// creation — so password re-auth on restart does not dominate the new-tab list.
func RecordConnectionUsage(connName string) {
	if connName == "" || IsLocalConnName(connName) {
		return
	}
	// WSL names are not SSHOpts — skip structured SSH map (no ConnectCount path today).
	if IsWslConnName(connName) {
		return
	}
	connOpts, err := remote.ParseOpts(connName)
	if err != nil {
		return
	}
	conn := GetConn(connOpts)
	var connectCount int64
	conn.WithLock(func() {
		conn.ConnectCount++
		conn.LastConnectTime = time.Now().UnixMilli()
		connectCount = conn.ConnectCount
	})
	persistErr := wconfig.SetConnectionsConfigValue(connName, waveobj.MetaMapType{
		"conn:connectcount": connectCount,
	})
	if persistErr != nil {
		log.Printf("warning: error writing conn:connectcount for %q: %v\n", connName, persistErr)
	}
	conn.FireConnChangeEvent()
}

// does NOT connect, can return nil
func MaybeGetConn(opts *remote.SSHOpts) *SSHConn {
	conn := getConnInternal(opts, false)
	return conn
}

func IsConnected(connName string) (bool, error) {
	if IsLocalConnName(connName) {
		return true, nil
	}
	connOpts, err := remote.ParseOpts(connName)
	if err != nil {
		return false, fmt.Errorf("error parsing connection name: %w", err)
	}
	conn := getConnInternal(connOpts, false)
	if conn == nil {
		return false, nil
	}
	return conn.GetStatus() == Status_Connected, nil
}

// Convenience function for ensuring a connection is established
// HasCachedPassword returns true if the connection has a cached password for reconnection.
func HasCachedPassword(connName string) bool {
	if IsLocalConnName(connName) {
		return false
	}
	connOpts, err := remote.ParseOpts(connName)
	if err != nil {
		return false
	}
	conn := MaybeGetConn(connOpts)
	if conn == nil {
		return false
	}
	return conn.getCachedPassword() != nil
}

// NeedsInteractiveAuth checks if a connection might require an interactive
// prompt (password, key passphrase, or keyboard-interactive) to connect. Used
// by startup reconnect to decide whether to use a timeout context (interactive
// prompts need no deadline so the user has time to respond).
//
// This is intentionally conservative: it only trusts the runtime auth-prompt
// flag and cached password, NOT the ~/.ssh/config publickey fallback, because a
// configured key may be passphrase-encrypted (which requires a prompt). When the
// flag is unknown (cold start), it assumes a prompt might be needed so the user
// has time to enter a passphrase. Use CanReconnectWithoutPrompt for the
// scheduler/resume path, which uses the config fallback for key-based conns.
func NeedsInteractiveAuth(connName string) bool {
	return !sureNoPromptNeeded(connName)
}

// sureNoPromptNeeded returns true only when we are CERTAIN no interactive prompt
// is needed: a cached password (replayable) or a prior successful connect that
// used no prompt. When unknown, it returns false (conservative — assume a prompt
// might be needed). This is used by NeedsInteractiveAuth for the startup timeout
// decision, where a generous/no-deadline context is safe for unencrypted keys
// (they connect in <1s) and necessary for passphrase-encrypted keys.
func sureNoPromptNeeded(connName string) bool {
	if IsLocalConnName(connName) {
		return true
	}
	if HasCachedPassword(connName) {
		return true
	}
	connOpts, err := remote.ParseOpts(connName)
	if err != nil {
		return false
	}
	// Prefer GetConn so cold-start seeds authPromptState from connections.json
	// before we decide on a startup timeout.
	conn := GetConn(connOpts)
	if conn != nil {
		conn.lock.Lock()
		conn.seedAuthPromptStateFromConfig_nolock()
		state := conn.authPromptState.Load()
		conn.lock.Unlock()
		if state == authPromptNone {
			return true
		}
		if state == authPromptUsed {
			return false
		}
	}
	return false
}

func EnsureConnection(ctx context.Context, connName string) error {
	if IsLocalConnName(connName) {
		return nil
	}
	connOpts, err := remote.ParseOpts(connName)
	if err != nil {
		return fmt.Errorf("error parsing connection name: %w", err)
	}
	conn := GetConn(connOpts)
	if conn == nil {
		return fmt.Errorf("connection not found: %s", connName)
	}
	// UX-0.1 / UX-0.5: visibility and other auto Ensure paths must not
	// reconnect after user Disconnect, Stop auto-retry, password Cancel, or
	// permanent failures. Explicit ConnConnectCommand calls Connect() directly.
	if conn.IsSuppressAutoReconnect() {
		log.Printf("[conn:%s] EnsureConnection: auto-reconnect suppressed, no-op", connName)
		return nil
	}
	connStatus := conn.DeriveConnStatus()
	switch connStatus.Status {
	case Status_Connected:
		return nil
	case Status_Connecting:
		// Hung dial (e.g. Little Snitch blocked unsigned binary at launch): after
		// the user allows network, focus/visibility fires Ensure again. Soft-cancel
		// the stale attempt and retry so the password prompt is not deferred until
		// the original 60s dial timeout. Fresh connects and active password prompts
		// are never treated as stale (isStaleConnecting).
		if conn.isStaleConnecting() {
			log.Printf("[conn:%s] EnsureConnection: stale connecting attempt (>%v), soft-cancel and retry", connName, staleConnectingThreshold)
			conn.softCancelInFlightConnect()
			// Wait for the in-flight Connect to exit and release lifecycleLock.
			waitCtx, waitCancel := context.WithTimeout(ctx, 5*time.Second)
			waitErr := conn.WaitForConnect(waitCtx)
			waitCancel()
			if waitErr == nil {
				return nil // connected during wait
			}
			if conn.IsSuppressAutoReconnect() {
				return nil
			}
			// Fall through to a fresh Connect from Error/Disconnected.
			status := conn.GetStatus()
			if status == Status_Connected {
				return nil
			}
			if status == Status_Connecting {
				// Another Connect started; wait for it.
				return conn.WaitForConnect(ctx)
			}
			return conn.Connect(ctx, &wconfig.ConnKeywords{})
		}
		return conn.WaitForConnect(ctx)
	case Status_Init, Status_Disconnected:
		// Cooldown guard: don't re-enter Connect() within 5 seconds of last attempt
		if conn.isWithinConnectCooldown() {
			// If another goroutine is already waiting for auth, wait for it to complete
			pendingAuth := false
			conn.WithLock(func() { pendingAuth = conn.PendingAuth })
			if pendingAuth {
				return conn.waitForPendingAuth(ctx)
			}
			return conn.WaitForConnect(ctx)
		}
		return conn.Connect(ctx, &wconfig.ConnKeywords{})
	case Status_Error:
		// Always retry connecting from error state. If no cached password,
		// the decoupled password callback will prompt the user independently.
		// Permanent / cancel paths already set SuppressAutoReconnect above.
		return conn.Connect(ctx, &wconfig.ConnKeywords{})
	default:
		return fmt.Errorf("unknown connection status %q", connStatus.Status)
	}
}

// AttemptReconnect tries to reconnect a disconnected or errored connection by name.
// Returns nil if already connected or local. Returns error if connection does not
// exist or connect fails. When SuppressAutoReconnect is set, returns
// ErrAutoReconnectSuppressed (clean stop — do not treat as a transient failure
// or re-arm countdown UI).
func AttemptReconnect(ctx context.Context, connName string) error {
	if IsLocalConnName(connName) {
		return nil
	}
	connOpts, err := remote.ParseOpts(connName)
	if err != nil {
		return fmt.Errorf("error parsing connection name: %w", err)
	}
	conn := MaybeGetConn(connOpts)
	if conn == nil {
		return fmt.Errorf("connection %q does not exist", connName)
	}
	if conn.IsSuppressAutoReconnect() {
		log.Printf("[conn:%s] AttemptReconnect: auto-reconnect suppressed", connName)
		return ErrAutoReconnectSuppressed
	}
	status := conn.GetStatus()
	if status == Status_Connected {
		return nil
	}
	// Another path (ForceReconnect, EnsureConnection) may already be connecting;
	// wait for it instead of racing Connect and treating "already connecting" as failure.
	if status == Status_Connecting {
		return conn.WaitForConnect(ctx)
	}
	err = conn.Connect(ctx, &wconfig.ConnKeywords{})
	if err == nil {
		return nil
	}
	// Lost the lifecycleLock race to ForceReconnect/another Connect: treat an
	// in-flight or completed peer connect as success for the scheduler.
	status = conn.GetStatus()
	if status == Status_Connected {
		return nil
	}
	if status == Status_Connecting {
		return conn.WaitForConnect(ctx)
	}
	return err
}

// IsSuppressAutoReconnectByName returns true if the named connection has the
// sticky do-not-auto-reconnect flag set. Used by the jobcontroller scheduler
// and HandleSystemResume.
func IsSuppressAutoReconnectByName(connName string) bool {
	if IsLocalConnName(connName) {
		return false
	}
	connOpts, err := remote.ParseOpts(connName)
	if err != nil {
		return false
	}
	conn := MaybeGetConn(connOpts)
	if conn == nil {
		return false
	}
	return conn.IsSuppressAutoReconnect()
}

// WasAgentBasedAuthByName returns true if the named connection's last
// successful handshake used no interactive prompt (SSH agent / unencrypted
// key). Used by the reconnect scheduler to detect agent/keychain unavailability
// after sleep/wake. (UX-2.5)
func WasAgentBasedAuthByName(connName string) bool {
	if IsLocalConnName(connName) {
		return false
	}
	connOpts, err := remote.ParseOpts(connName)
	if err != nil {
		return false
	}
	conn := MaybeGetConn(connOpts)
	if conn == nil {
		return false
	}
	return conn.WasAgentBasedAuth()
}

// DisconnectClient performs a user-initiated disconnect (Close). Suppress is
// set and OnUserSuppressAutoReconnect (scheduler stop) runs from Close.
func DisconnectClient(opts *remote.SSHOpts) error {
	conn := getConnInternal(opts, false)
	if conn == nil {
		return fmt.Errorf("client %q not found", opts.String())
	}
	return conn.Close()
}

func resolveSshConfigPatterns(configFiles []string) ([]string, error) {
	// using two separate containers to track order and have O(1) lookups
	// since go does not have an ordered map primitive
	var discoveredPatterns []string
	alreadyUsed := make(map[string]bool)
	alreadyUsed[""] = true // this excludes the empty string from potential alias
	var openedFiles []fs.File

	defer func() {
		for _, openedFile := range openedFiles {
			openedFile.Close()
		}
	}()

	var errs []error
	for _, configFile := range configFiles {
		fd, openErr := os.Open(configFile)
		openedFiles = append(openedFiles, fd)
		if fd == nil {
			errs = append(errs, openErr)
			continue
		}

		cfg, _ := ssh_config.Decode(fd, true)
		for _, host := range cfg.Hosts {
			// for each host, find the first good alias
			for _, hostPattern := range host.Patterns {
				hostPatternStr := hostPattern.String()
				if hostPatternStr == "" || strings.Contains(hostPatternStr, "*") || strings.Contains(hostPatternStr, "?") || strings.Contains(hostPatternStr, "!") {
					continue
				}
				normalized := remote.NormalizeConfigPattern(hostPatternStr)
				if !alreadyUsed[normalized] {
					discoveredPatterns = append(discoveredPatterns, normalized)
					alreadyUsed[normalized] = true
					break
				}
			}
		}
	}
	if len(errs) == len(configFiles) {
		errs = append([]error{fmt.Errorf("no ssh config files could be opened: ")}, errs...)
		return nil, errors.Join(errs...)
	}
	if len(discoveredPatterns) == 0 {
		return nil, fmt.Errorf("no compatible hostnames found in ssh config files")
	}

	return discoveredPatterns, nil
}

func GetConnectionsList() ([]string, error) {
	existing := GetAllConnStatus()
	var currentlyRunning []string
	var hasConnected []string

	// populate all lists
	for _, stat := range existing {
		if stat.Connected {
			currentlyRunning = append(currentlyRunning, stat.Connection)
		}

		if stat.HasConnected {
			hasConnected = append(hasConnected, stat.Connection)
		}
	}

	fromInternal := GetConnectionsFromInternalConfig()

	fromConfig, err := GetConnectionsFromConfig()
	if err != nil {
		// this is not a fatal error. do not return
		log.Printf("warning: no connections from ssh config found: %v", err)
	}

	// sort into one final list and remove duplicates
	alreadyUsed := make(map[string]struct{})
	var connList []string

	for _, subList := range [][]string{currentlyRunning, hasConnected, fromInternal, fromConfig} {
		for _, pattern := range subList {
			if _, used := alreadyUsed[pattern]; !used {
				connList = append(connList, pattern)
				alreadyUsed[pattern] = struct{}{}
			}
		}
	}

	return connList, nil
}

func GetConnectionsFromInternalConfig() []string {
	var internalNames []string
	config := wconfig.GetWatcher().GetFullConfig()
	for internalName := range config.Connections {
		if strings.HasPrefix(internalName, "wsl://") {
			// don't add wsl conns to this list
			continue
		}
		internalNames = append(internalNames, internalName)
	}
	return internalNames
}

func GetConnectionsFromConfig() ([]string, error) {
	home := wavebase.GetHomeDir()
	localConfig := filepath.Join(home, ".ssh", "config")
	systemConfig := filepath.Join("/etc", "ssh", "config")
	sshConfigFiles := []string{localConfig, systemConfig}
	remote.WaveSshConfigUserSettings().ReloadConfigs()

	return resolveSshConfigPatterns(sshConfigFiles)
}
