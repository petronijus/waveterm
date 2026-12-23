// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

package wshutil

import (
	"bytes"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"testing"
	"time"

	"github.com/wavetermdev/waveterm/pkg/baseds"
	"github.com/wavetermdev/waveterm/pkg/wps"
)

const testRouteId = "tab:test"

type testAppend struct {
	op     string
	offset int64
	data   []byte
}

func makeFileEvent(zoneId string, op string, offset int64, data []byte) wps.WaveEvent {
	return wps.WaveEvent{
		Event:  wps.Event_BlockFile,
		Scopes: []string{"block:" + zoneId},
		Data: &wps.WSFileEventData{
			ZoneId:   zoneId,
			FileName: "term",
			FileOp:   op,
			Data64:   base64.StdEncoding.EncodeToString(data),
			Offset:   offset,
		},
	}
}

func decodeFileEvent(t *testing.T, msgBytes []byte) (string, testAppend) {
	t.Helper()
	var msg struct {
		Command string
		Route   string
		Data    struct {
			Event  string
			Scopes []string
			Data   wps.WSFileEventData
		}
	}
	if err := json.Unmarshal(msgBytes, &msg); err != nil {
		t.Fatalf("bad message %q: %v", msgBytes, err)
	}
	fileData := msg.Data.Data
	if msg.Command != "eventrecv" || msg.Route != testRouteId || msg.Data.Event != wps.Event_BlockFile {
		t.Fatalf("not a file event for the route: %q", msgBytes)
	}
	if len(msg.Data.Scopes) != 1 || msg.Data.Scopes[0] != "block:"+fileData.ZoneId {
		t.Fatalf("wrong scopes: %q", msgBytes)
	}
	data, err := base64.StdEncoding.DecodeString(fileData.Data64)
	if err != nil {
		t.Fatal(err)
	}
	return fileData.ZoneId, testAppend{op: fileData.FileOp, offset: fileData.Offset, data: data}
}

func recvBytes(t *testing.T, proxy *WshRpcProxy) []byte {
	t.Helper()
	select {
	case msgBytes := <-proxy.ToRemoteCh:
		return msgBytes
	case <-time.After(5 * time.Second):
		t.Fatal("no message")
		return nil
	}
}

func waitForQueue(t *testing.T, ob *linkOutbox, what string, cond func() bool) {
	t.Helper()
	deadline := time.Now().Add(5 * time.Second)
	for time.Now().Before(deadline) {
		ob.lock.Lock()
		ok := cond()
		ob.lock.Unlock()
		if ok {
			return
		}
		time.Sleep(time.Millisecond)
	}
	t.Fatalf("timeout waiting for %s", what)
}

func isDone(ch chan struct{}, wait time.Duration) bool {
	select {
	case <-ch:
		return true
	case <-time.After(wait):
		return false
	}
}

func TestLinkOutbox_BulkOutputIsCompleteInOrderAndFast(t *testing.T) {
	proxy := MakeRpcProxyWithSize("test", 8, 8)
	ob := makeLinkOutbox(1, proxy)
	defer ob.close()
	const numChunks = 50000
	zones := []string{"zone-a", "zone-b"}
	want := make(map[string]*bytes.Buffer)
	for _, zone := range zones {
		want[zone] = &bytes.Buffer{}
		for i := range numChunks {
			fmt.Fprintf(want[zone], "%s line %d\r\n", zone, i)
		}
	}
	start := time.Now()
	for _, zone := range zones {
		go func() {
			offset := int64(0)
			for i := range numChunks {
				data := fmt.Appendf(nil, "%s line %d\r\n", zone, i)
				ob.send(makeEventMsg(testRouteId, makeFileEvent(zone, wps.FileOp_Append, offset, data)))
				ob.waitForRoom()
				offset += int64(len(data))
			}
		}()
	}
	got := map[string]*bytes.Buffer{zones[0]: {}, zones[1]: {}}
	numEvents := 0
	for got[zones[0]].Len() < want[zones[0]].Len() || got[zones[1]].Len() < want[zones[1]].Len() {
		zone, ev := decodeFileEvent(t, recvBytes(t, proxy))
		if ev.offset != int64(got[zone].Len()) {
			t.Fatalf("%s: event at offset %d, expected %d", zone, ev.offset, got[zone].Len())
		}
		got[zone].Write(ev.data)
		numEvents++
	}
	for _, zone := range zones {
		if !bytes.Equal(got[zone].Bytes(), want[zone].Bytes()) {
			t.Errorf("%s: output differs", zone)
		}
	}
	// a fixed pause per full queue made this take minutes
	if took := time.Since(start); took > 10*time.Second {
		t.Errorf("took %v", took)
	}
	t.Logf("%d appends in %d events, %v", 2*numChunks, numEvents, time.Since(start))
}

func TestLinkOutbox_JoinsOnlyWhatFollowsDirectly(t *testing.T) {
	proxy := MakeRpcProxyWithSize("test", 1, 1)
	ob := makeLinkOutbox(1, proxy)
	defer ob.close()
	send := func(zone string, op string, offset int64, data string) {
		ob.send(makeEventMsg(testRouteId, makeFileEvent(zone, op, offset, []byte(data))))
	}
	ob.send(&outboxMsg{msgBytes: []byte("first")})
	ob.send(&outboxMsg{msgBytes: []byte("second")})
	waitForQueue(t, ob, "the send loop to hold the second message", func() bool { return ob.sending && len(ob.queue) == 0 })

	big := bytes.Repeat([]byte("x"), OutboxMaxEventOutput)
	send("a", wps.FileOp_Append, 0, "one ")
	send("b", wps.FileOp_Append, 7, "other")
	ob.send(&outboxMsg{msgBytes: []byte("third")})
	send("a", wps.FileOp_Append, 4, "two")
	send("a", wps.FileOp_Append, 100, "after a gap")
	send("a", wps.FileOp_Truncate, 0, "")
	send("a", wps.FileOp_Append, 0, "new")
	send("a", wps.FileOp_Append, 3, string(big))

	for _, want := range []string{"first", "second"} {
		if got := string(recvBytes(t, proxy)); got != want {
			t.Fatalf("got %q, want %q", got, want)
		}
	}
	type fileEvent struct {
		zone string
		testAppend
	}
	expectFileEvent := func(want fileEvent) {
		t.Helper()
		zone, got := decodeFileEvent(t, recvBytes(t, proxy))
		if zone != want.zone || got.op != want.op || got.offset != want.offset || !bytes.Equal(got.data, want.data) {
			t.Errorf("got %s %s at %d with %d bytes, want %s %s at %d with %d bytes", zone, got.op, got.offset, len(got.data), want.zone, want.op, want.offset, len(want.data))
		}
	}
	expectFileEvent(fileEvent{"a", testAppend{wps.FileOp_Append, 0, []byte("one two")}})
	expectFileEvent(fileEvent{"b", testAppend{wps.FileOp_Append, 7, []byte("other")}})
	if got := string(recvBytes(t, proxy)); got != "third" {
		t.Fatalf("got %q, want third", got)
	}
	expectFileEvent(fileEvent{"a", testAppend{wps.FileOp_Append, 100, []byte("after a gap")}})
	expectFileEvent(fileEvent{"a", testAppend{wps.FileOp_Truncate, 0, nil}})
	expectFileEvent(fileEvent{"a", testAppend{wps.FileOp_Append, 0, []byte("new")}})
	expectFileEvent(fileEvent{"a", testAppend{wps.FileOp_Append, 3, big}})
}

func TestLinkOutbox_StuckClientHoldsBoundedOutput(t *testing.T) {
	proxy := MakeRpcProxyWithSize("test", 1, 1)
	ob := makeLinkOutbox(1, proxy)
	defer ob.close()
	chunk := bytes.Repeat([]byte("x"), 1000)
	offset := int64(0)
	for offset < 3*OutboxMaxOutput {
		ob.send(makeEventMsg(testRouteId, makeFileEvent("a", wps.FileOp_Append, offset, chunk)))
		offset += int64(len(chunk))
	}
	waitForQueue(t, ob, "bounded output", func() bool { return ob.outputBytes <= OutboxMaxOutput && ob.droppedBytes > 0 })
	end := int64(0)
	gaps := 0
	for end < offset {
		_, ev := decodeFileEvent(t, recvBytes(t, proxy))
		if ev.offset < end {
			t.Fatalf("event at %d after %d", ev.offset, end)
		}
		if ev.offset > end {
			gaps++
		}
		end = ev.offset + int64(len(ev.data))
	}
	if gaps != 1 {
		t.Errorf("the client sees %d gaps, expected one with the newest output after it", gaps)
	}
}

func TestLinkOutbox_WaitForRoom(t *testing.T) {
	// takes one message at once and one in the send loop, the rest waits
	makeFull := func() (*linkOutbox, *WshRpcProxy) {
		proxy := MakeRpcProxyWithSize("test", 1, 1)
		ob := makeLinkOutbox(1, proxy)
		chunk := bytes.Repeat([]byte("x"), OutboxMaxEventOutput)
		for i := range OutboxOutputHighMark/OutboxMaxEventOutput + 3 {
			ob.send(makeEventMsg(testRouteId, makeFileEvent("a", wps.FileOp_Append, int64(i*len(chunk)), chunk)))
		}
		return ob, proxy
	}
	startWait := func(ob *linkOutbox) chan struct{} {
		doneCh := make(chan struct{})
		go func() {
			ob.waitForRoom()
			close(doneCh)
		}()
		return doneCh
	}

	t.Run("room", func(t *testing.T) {
		ob, proxy := makeFull()
		defer ob.close()
		doneCh := startWait(ob)
		if isDone(doneCh, 50*time.Millisecond) {
			t.Fatal("did not wait")
		}
		numRecv := 0
		for !isDone(doneCh, 10*time.Millisecond) {
			recvBytes(t, proxy)
			numRecv++
		}
		if minRecv := (OutboxOutputHighMark - OutboxOutputLowMark) / OutboxMaxEventOutput; numRecv < minRecv {
			t.Errorf("went on after %d messages, expected at least %d", numRecv, minRecv)
		}
	})
	t.Run("link gone", func(t *testing.T) {
		ob, _ := makeFull()
		doneCh := startWait(ob)
		if isDone(doneCh, 50*time.Millisecond) {
			t.Fatal("did not wait")
		}
		ob.close()
		if !isDone(doneCh, 5*time.Second) {
			t.Fatal("still waits for a link that is gone")
		}
	})
	t.Run("stalled", func(t *testing.T) {
		ob, _ := makeFull()
		defer ob.close()
		ob.lock.Lock()
		ob.stallTimeout = 100 * time.Millisecond
		ob.lock.Unlock()
		if !isDone(startWait(ob), 5*time.Second) {
			t.Fatal("waits forever for a client that takes nothing")
		}
	})
}

func TestLinkOutbox_ClosedChannelEndsSendLoop(t *testing.T) {
	proxy := MakeRpcProxyWithSize("test", 1, 1)
	ob := makeLinkOutbox(1, proxy)
	close(proxy.ToRemoteCh)
	ob.send(&outboxMsg{msgBytes: []byte("x")})
	if !isDone(ob.doneCh, 5*time.Second) {
		t.Fatal("the outbox is still open")
	}
	ob.send(&outboxMsg{msgBytes: []byte("x")})
}

func TestWshRouter_EventsReachSlowLink(t *testing.T) {
	router := NewWshRouter()
	proxy := MakeRpcProxyWithSize("test", 2, 2)
	linkId, err := router.RegisterTrustedLeaf(proxy, testRouteId)
	if err != nil {
		t.Fatal(err)
	}
	const numEvents = 2000
	for i := range numEvents {
		router.SendEvent(testRouteId, wps.WaveEvent{Event: "test", Data: i})
	}
	for i := range numEvents {
		var msg struct{ Data struct{ Data int } }
		if err := json.Unmarshal(recvBytes(t, proxy), &msg); err != nil {
			t.Fatal(err)
		}
		if msg.Data.Data != i {
			t.Fatalf("got event %d, expected %d", msg.Data.Data, i)
		}
	}
	router.UnregisterLink(linkId)
	router.SendEvent(testRouteId, wps.WaveEvent{Event: "test"})
	router.WaitForEventCapacity(testRouteId)
	if router.GetLinkIdForRoute(testRouteId) != baseds.NoLinkId {
		t.Error("the route is still there")
	}
}
