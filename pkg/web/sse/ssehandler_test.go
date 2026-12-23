// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

package sse

import (
	"context"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"
	"time"
)

// slowWriter takes a moment for every write, so a fast producer fills the queue.
type slowWriter struct {
	*httptest.ResponseRecorder
	delay time.Duration
	fail  bool
}

func (w *slowWriter) Write(data []byte) (int, error) {
	if w.fail && strings.HasPrefix(string(data), "data:") {
		return 0, fmt.Errorf("connection is gone")
	}
	time.Sleep(w.delay)
	return w.ResponseRecorder.Write(data)
}

func (w *slowWriter) SetWriteDeadline(time.Time) error { return nil }

func makeTestHandler(t *testing.T, w http.ResponseWriter, ctx context.Context) *SSEHandlerCh {
	t.Helper()
	h := MakeSSEHandlerCh(w, ctx)
	if err := h.SetupSSE(); err != nil {
		t.Fatalf("SetupSSE: %v", err)
	}
	return h
}

func TestFastProducerLosesNothing(t *testing.T) {
	w := &slowWriter{ResponseRecorder: httptest.NewRecorder(), delay: 100 * time.Microsecond}
	h := makeTestHandler(t, w, context.Background())
	var want strings.Builder
	want.WriteString(SSEStreamStartMsg)
	for i := 0; i < 500; i++ {
		if err := h.WriteData(fmt.Sprintf("%d", i)); err != nil {
			t.Fatalf("message %d: %v", i, err)
		}
		fmt.Fprintf(&want, "data: %d\n\n", i)
	}
	h.Close()
	want.WriteString("data: [DONE]\n\n")
	if got := strings.ReplaceAll(w.Body.String(), SSEKeepaliveMsg, ""); got != want.String() {
		t.Fatalf("stream differs: %d bytes, want %d", len(got), want.Len())
	}
}

func TestSenderIsReleased(t *testing.T) {
	for _, how := range []string{"cancel", "failed write", "close"} {
		t.Run(how, func(t *testing.T) {
			ctx, cancel := context.WithCancel(context.Background())
			defer cancel()
			w := &slowWriter{ResponseRecorder: httptest.NewRecorder(), delay: time.Millisecond, fail: how == "failed write"}
			h := makeTestHandler(t, w, ctx)
			var wg sync.WaitGroup
			for i := 0; i < 4; i++ {
				wg.Add(1)
				go func() {
					defer wg.Done()
					for h.WriteData("x") == nil {
					}
				}()
			}
			time.Sleep(20 * time.Millisecond)
			switch how {
			case "cancel":
				cancel()
			case "close":
				h.Close()
			}
			released := make(chan struct{})
			go func() { wg.Wait(); close(released) }()
			select {
			case <-released:
			case <-time.After(5 * time.Second):
				t.Fatal("a sender still waits")
			}
			h.Close()
		})
	}
}

func TestOnCloseHandlerMayWrite(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	h := makeTestHandler(t, &slowWriter{ResponseRecorder: httptest.NewRecorder()}, ctx)
	ran := make(chan struct{})
	h.RegisterOnClose(func() {
		for i := 0; i < 50; i++ {
			h.WriteData("late")
		}
		close(ran)
	})
	cancel()
	select {
	case <-ran:
	case <-time.After(5 * time.Second):
		t.Fatal("the handler hangs")
	}
}

func TestWriteBeforeSetupDoesNotBlock(t *testing.T) {
	h := MakeSSEHandlerCh(httptest.NewRecorder(), context.Background())
	var err error
	for i := 0; i < 50 && err == nil; i++ {
		err = h.WriteData("x")
	}
	if err == nil {
		t.Fatal("expected an error for a full queue without a writer")
	}
}
