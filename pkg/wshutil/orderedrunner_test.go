// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

package wshutil

import (
	"context"
	"encoding/json"
	"slices"
	"sync"
	"testing"
	"time"

	"github.com/wavetermdev/waveterm/pkg/baseds"
	"github.com/wavetermdev/waveterm/pkg/wshrpc"
)

func TestOrderedRunner(t *testing.T) {
	runner := makeOrderedRunner()
	const numPerKey = 2000
	keys := []string{"a", "b", "c"}
	var lock sync.Mutex
	got := make(map[string][]int)
	var wg sync.WaitGroup
	for i := range numPerKey {
		for _, key := range keys {
			wg.Add(1)
			runner.run(key, func(release func()) {
				defer wg.Done()
				lock.Lock()
				defer lock.Unlock()
				got[key] = append(got[key], i)
			})
		}
	}
	wg.Wait()
	for _, key := range keys {
		if len(got[key]) != numPerKey || !slices.IsSorted(got[key]) {
			t.Errorf("key %s: not all functions ran, or not in order", key)
		}
	}
	deadline := time.Now().Add(5 * time.Second)
	for runner.isBusy("a") || runner.isBusy("b") || runner.isBusy("c") {
		if time.Now().After(deadline) {
			t.Fatal("keys are kept after the last function")
		}
		time.Sleep(time.Millisecond)
	}
}

func (r *orderedRunner) isBusy(key string) bool {
	r.lock.Lock()
	defer r.lock.Unlock()
	_, busy := r.waiting[key]
	return busy
}

func TestOrderedRunner_ReleaseAndOtherKeysDoNotWait(t *testing.T) {
	runner := makeOrderedRunner()
	blockCh := make(chan struct{})
	defer close(blockCh)
	nextCh, otherCh, heldCh := make(chan struct{}), make(chan struct{}), make(chan struct{})
	runner.run("a", func(release func()) {
		release()
		<-blockCh
	})
	runner.run("a", func(release func()) {
		close(nextCh)
		<-blockCh
	})
	runner.run("a", func(release func()) { close(heldCh) })
	runner.run("b", func(release func()) { close(otherCh) })
	if !isDone(nextCh, 5*time.Second) || !isDone(otherCh, 5*time.Second) {
		t.Fatal("waited for a function that released the order, or for another key")
	}
	if isDone(heldCh, 50*time.Millisecond) {
		t.Fatal("did not wait for a function that holds the order")
	}
}

type orderTestServer struct {
	lock sync.Mutex
	got  []string
	done chan struct{}
	want int
}

func (*orderTestServer) WshServerImpl() {}

func (*orderTestServer) GetRequestOrderKey(command string, source string, data any) string {
	dataMap, _ := data.(map[string]any)
	blockId, _ := dataMap["blockid"].(string)
	return blockId
}

func (s *orderTestServer) ControllerInputCommand(ctx context.Context, data wshrpc.CommandBlockInputData) error {
	s.lock.Lock()
	defer s.lock.Unlock()
	s.got = append(s.got, data.InputData64)
	if len(s.got) == s.want {
		close(s.done)
	}
	return nil
}

func TestWshRpc_RequestsWithOrderKeyKeepTheirOrder(t *testing.T) {
	const numInputs = 3000
	server := &orderTestServer{done: make(chan struct{}), want: numInputs}
	rpc := MakeWshRpc(wshrpc.RpcContext{}, server, "test")
	var want []string
	for i := range numInputs {
		text := string(rune('a' + i%26))
		want = append(want, text)
		msgBytes, err := json.Marshal(RpcMessage{
			Command: wshrpc.Command_ControllerInput,
			Data:    wshrpc.CommandBlockInputData{BlockId: "block", InputData64: text},
		})
		if err != nil {
			t.Fatal(err)
		}
		if !rpc.SendRpcMessageWait(msgBytes, baseds.NoLinkId, nil) {
			t.Fatal("message not taken")
		}
	}
	if !isDone(server.done, 10*time.Second) {
		t.Fatal("not all inputs were handled")
	}
	if !slices.Equal(server.got, want) {
		t.Error("inputs were handled out of order")
	}
}
