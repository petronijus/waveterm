// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

package wshutil

import (
	"sync"
)

// orderedRunner runs functions in goroutines of their own, but those with the same key one after another
// and in the order they were added. A function that calls release lets the next one start before it returns.
type orderedRunner struct {
	lock    sync.Mutex
	waiting map[string][]func(release func()) // has an entry for every key that is busy
}

func makeOrderedRunner() *orderedRunner {
	return &orderedRunner{waiting: make(map[string][]func(release func()))}
}

func (r *orderedRunner) run(key string, fn func(release func())) {
	if r.queueIfBusy(key, fn) {
		return
	}
	r.start(key, fn)
}

func (r *orderedRunner) start(key string, fn func(release func())) {
	release := sync.OnceFunc(func() {
		if next := r.next(key); next != nil {
			r.start(key, next)
		}
	})
	go func() {
		defer release()
		fn(release)
	}()
}

func (r *orderedRunner) queueIfBusy(key string, fn func(release func())) bool {
	r.lock.Lock()
	defer r.lock.Unlock()
	waiting, busy := r.waiting[key]
	if busy {
		r.waiting[key] = append(waiting, fn)
	} else {
		r.waiting[key] = nil
	}
	return busy
}

func (r *orderedRunner) next(key string) func(release func()) {
	r.lock.Lock()
	defer r.lock.Unlock()
	waiting := r.waiting[key]
	if len(waiting) == 0 {
		delete(r.waiting, key)
		return nil
	}
	fn := waiting[0]
	waiting[0] = nil
	r.waiting[key] = waiting[1:]
	return fn
}
