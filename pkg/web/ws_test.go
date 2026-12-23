// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

package web

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/gorilla/websocket"
)

// Under continuous output a write often came just after the deadline of the last ping, which broke the connection
func TestWriteLoop_OldDeadlineDoesNotEndConnection(t *testing.T) {
	rpcOutputCh := make(chan []byte)
	outputCh := make(chan any)
	closeCh := make(chan any)
	defer close(closeCh)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		conn, err := WebSocketUpgrader.Upgrade(w, r, nil)
		if err != nil {
			t.Error(err)
			return
		}
		conn.SetWriteDeadline(time.Now().Add(-time.Second))
		WriteLoop(conn, outputCh, rpcOutputCh, closeCh, "test")
	}))
	defer server.Close()
	conn, _, err := websocket.DefaultDialer.Dial("ws"+strings.TrimPrefix(server.URL, "http"), nil)
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	conn.SetReadDeadline(time.Now().Add(5 * time.Second))
	expect := func(want string) {
		t.Helper()
		_, got, err := conn.ReadMessage()
		if err != nil {
			t.Fatal(err)
		}
		if string(got) != want {
			t.Errorf("got %s, want %s", got, want)
		}
	}
	rpcOutputCh <- []byte(`{"command":"eventrecv"}`)
	expect(`{"eventtype":"rpc","data":{"command":"eventrecv"}}`)
	outputCh <- map[string]any{"type": "pong"}
	expect(`{"type":"pong"}`)
}
