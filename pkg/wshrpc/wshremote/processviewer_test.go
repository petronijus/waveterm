// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

package wshremote

import (
	"context"
	"os"
	"slices"
	"sync"
	"sync/atomic"
	"testing"
	"testing/synctest"
	"time"

	"github.com/wavetermdev/waveterm/pkg/wshrpc"
)

func makeCountingCache(delay time.Duration) (*procCacheState, *atomic.Int32) {
	var count atomic.Int32
	s := &procCacheState{}
	s.collectFn = func() *wshrpc.ProcessListResponse {
		time.Sleep(delay)
		return &wshrpc.ProcessListResponse{Ts: int64(count.Add(1))}
	}
	return s, &count
}

func mustSnapshot(t *testing.T, s *procCacheState) *wshrpc.ProcessListResponse {
	t.Helper()
	rtn, err := s.getSnapshot(context.Background())
	if err != nil {
		t.Fatalf("getSnapshot: %v", err)
	}
	return rtn
}

func TestProcCacheSamplingFollowsClientInterval(t *testing.T) {
	for _, interval := range []time.Duration{time.Second, 2 * time.Second, 5 * time.Second} {
		synctest.Test(t, func(t *testing.T) {
			s, count := makeCountingCache(20 * time.Millisecond)
			for i := 1; i <= 10; i++ {
				if rtn := mustSnapshot(t, s); rtn.Ts != int64(i) {
					t.Fatalf("interval %v: request %d got snapshot %d", interval, i, rtn.Ts)
				}
				time.Sleep(interval)
			}
			if got := count.Load(); got != 10 {
				t.Fatalf("interval %v: want 10 snapshots, got %d", interval, got)
			}
			time.Sleep(2 * ProcCacheIdleTimeout)
		})
	}
}

func TestProcCacheConcurrentRequestsShareRefresh(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		s, count := makeCountingCache(50 * time.Millisecond)
		var wg sync.WaitGroup
		for range 8 {
			wg.Go(func() { mustSnapshot(t, s) })
		}
		wg.Wait()
		mustSnapshot(t, s)
		if got := count.Load(); got != 1 {
			t.Fatalf("want 1 snapshot, got %d", got)
		}
		time.Sleep(2 * ProcCacheIdleTimeout)
	})
}

func TestProcCacheReleasesWhenIdle(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		s, count := makeCountingCache(0)
		mustSnapshot(t, s)
		time.Sleep(2 * ProcCacheIdleTimeout)
		synctest.Wait()
		if s.getCached() != nil {
			t.Fatal("cache not released after idle timeout")
		}
		if got := count.Load(); got != 1 {
			t.Fatalf("sampled %d times without a client asking", got)
		}
		s.keepAlive("w1")
		synctest.Wait()
		if got := count.Load(); got != 1 {
			t.Fatal("keepalive must not revive a released cache")
		}
	})
}

func TestProcCacheKeepAliveHoldsPausedState(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		s, count := makeCountingCache(0)
		mustSnapshot(t, s)
		s.storeWidgetPidOrder("w1", []int32{3, 1, 2}, 3)
		for range 30 {
			time.Sleep(10 * time.Second)
			s.keepAlive("w1")
			synctest.Wait()
		}
		if order, _ := s.getWidgetPidOrder("w1"); !slices.Equal(order, []int32{3, 1, 2}) {
			t.Fatalf("pid order lost during pause: %v", order)
		}
		if got := count.Load(); got != 31 {
			t.Fatalf("want one snapshot per keepalive, got %d", got)
		}
		time.Sleep(2 * ProcCacheIdleTimeout)
	})
}

func TestProcCacheRecoversFromFailedRefresh(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		s, _ := makeCountingCache(0)
		collect := s.collectFn
		s.collectFn = func() *wshrpc.ProcessListResponse { panic("boom") }
		if _, err := s.getSnapshot(context.Background()); err == nil {
			t.Fatal("want an error when the first refresh fails")
		}
		s.collectFn = collect
		mustSnapshot(t, s)
		time.Sleep(2 * ProcCacheIdleTimeout)
	})
}

func TestProcCacheRealSnapshot(t *testing.T) {
	s := &procCacheState{}
	first := mustSnapshot(t, s)
	if first.HasCPU {
		t.Fatal("first snapshot has nothing to diff CPU against")
	}
	time.Sleep(ProcCacheFreshness)
	second := mustSnapshot(t, s)
	if !second.HasCPU {
		t.Fatal("second snapshot should carry CPU")
	}
	self := slices.IndexFunc(second.Processes, func(p wshrpc.ProcessInfo) bool { return p.Pid == int32(os.Getpid()) })
	if self < 0 {
		t.Fatal("own process missing from the snapshot")
	}
	if second.Processes[self].Cpu < 0 {
		t.Fatal("own process has no CPU value")
	}
}

func TestListPidsSkipsProcessGroupPid(t *testing.T) {
	pids, err := listPids(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if !slices.Contains(pids, int32(os.Getpid())) {
		t.Fatal("own pid missing")
	}
	if os.PathSeparator == '/' && slices.ContainsFunc(pids, func(pid int32) bool { return pid <= 0 }) {
		t.Fatal("pid <= 0 must not be listed on unix")
	}
}
