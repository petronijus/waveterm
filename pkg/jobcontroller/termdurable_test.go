// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

package jobcontroller

import (
	"testing"

	"github.com/wavetermdev/waveterm/pkg/remote"
	"github.com/wavetermdev/waveterm/pkg/remote/conncontroller"
	"github.com/wavetermdev/waveterm/pkg/waveobj"
)

func TestIsBlockTermDurableNeedsWsh(t *testing.T) {
	conn := conncontroller.GetConn(&remote.SSHOpts{SSHHost: "durable-needs-wsh-host", SSHUser: "u"})
	conn.WithLock(func() { conn.Status = conncontroller.Status_Connected })
	block := &waveobj.Block{Meta: waveobj.MetaMapType{
		waveobj.MetaKey_View:        "term",
		waveobj.MetaKey_Controller:  "shell",
		waveobj.MetaKey_Connection:  conn.GetName(),
		waveobj.MetaKey_TermDurable: true,
	}}

	conn.WshEnabled.Store(true)
	if !IsBlockTermDurable(block) {
		t.Fatal("expected a durable shell with wsh")
	}
	conn.WshEnabled.Store(false)
	if IsBlockTermDurable(block) {
		t.Fatal("expected a standard shell without wsh")
	}
	block.JobId = "running-job"
	if !IsBlockTermDurable(block) {
		t.Fatal("a block with a job stays durable")
	}
}
