// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

package wshserver

import (
	"context"
	"os"
	"path/filepath"
	"testing"

	"github.com/google/uuid"
	"github.com/wavetermdev/waveterm/pkg/filestore"
	"github.com/wavetermdev/waveterm/pkg/wavebase"
	"github.com/wavetermdev/waveterm/pkg/waveobj"
	"github.com/wavetermdev/waveterm/pkg/wcore"
	"github.com/wavetermdev/waveterm/pkg/wshrpc"
	"github.com/wavetermdev/waveterm/pkg/wstore"
)

func initTestStores(t *testing.T) context.Context {
	t.Helper()
	prevDataHome := wavebase.DataHome_VarCache
	wavebase.DataHome_VarCache = t.TempDir()
	t.Cleanup(func() { wavebase.DataHome_VarCache = prevDataHome })
	if err := os.MkdirAll(filepath.Join(wavebase.DataHome_VarCache, wavebase.WaveDBDir), 0700); err != nil {
		t.Fatal(err)
	}
	if err := wstore.InitWStore(); err != nil {
		t.Fatal(err)
	}
	if err := filestore.InitFilestore(); err != nil {
		t.Fatal(err)
	}
	return context.Background()
}

func insertTestTab(t *testing.T, ctx context.Context, numBlocks int) *waveobj.Tab {
	t.Helper()
	tab := &waveobj.Tab{OID: uuid.NewString(), Name: "test", LayoutState: uuid.NewString()}
	layout := &waveobj.LayoutState{OID: tab.LayoutState}
	objs := []waveobj.WaveObj{tab, layout}
	for range numBlocks {
		block := &waveobj.Block{OID: uuid.NewString(), ParentORef: waveobj.MakeORef(waveobj.OType_Tab, tab.OID).String()}
		tab.BlockIds = append(tab.BlockIds, block.OID)
		objs = append(objs, block)
	}
	for _, obj := range objs {
		if err := wstore.DBInsert(ctx, obj); err != nil {
			t.Fatal(err)
		}
	}
	return tab
}

func TestDeleteBlockCommand_LastBlockTakesTheTab(t *testing.T) {
	ctx := initTestStores(t)
	tab := insertTestTab(t, ctx, 2)
	otherTab := insertTestTab(t, ctx, 1)
	ws := &waveobj.Workspace{OID: uuid.NewString(), TabIds: []string{tab.OID, otherTab.OID}, ActiveTabId: tab.OID}
	if err := wstore.DBInsert(ctx, ws); err != nil {
		t.Fatal(err)
	}

	err := WshServerImpl.DeleteBlockCommand(ctx, wshrpc.CommandDeleteBlockData{BlockId: tab.BlockIds[0]})
	if err != nil {
		t.Fatalf("deleting the first block: %v", err)
	}
	layout, err := wstore.DBMustGet[*waveobj.LayoutState](ctx, tab.LayoutState)
	if err != nil {
		t.Fatal(err)
	}
	actions := layout.PendingBackendActions
	if actions == nil || len(*actions) != 1 || (*actions)[0].ActionType != wcore.LayoutActionDataType_Remove || (*actions)[0].BlockId != tab.BlockIds[0] {
		t.Errorf("the layout does not get to know of the deleted block: %+v", actions)
	}

	err = WshServerImpl.DeleteBlockCommand(ctx, wshrpc.CommandDeleteBlockData{BlockId: tab.BlockIds[1]})
	if err != nil {
		t.Fatalf("deleting the last block: %v", err)
	}
	if goneTab, _ := wstore.DBGet[*waveobj.Tab](ctx, tab.OID); goneTab != nil {
		t.Error("the empty tab is still there")
	}
	ws, err = wstore.DBMustGet[*waveobj.Workspace](ctx, ws.OID)
	if err != nil {
		t.Fatal(err)
	}
	if ws.ActiveTabId != otherTab.OID {
		t.Errorf("active tab is %q, expected the other one", ws.ActiveTabId)
	}
}

func TestGetRequestOrderKey(t *testing.T) {
	block := func(id string) map[string]any { return map[string]any{"blockid": id} }
	key := WshServerImpl.GetRequestOrderKey
	if a, b := key(wshrpc.Command_ControllerInput, "tab:1", block("a")), key(wshrpc.Command_ControllerInput, "tab:2", block("a")); a == "" || a != b {
		t.Errorf("input of one block from two tabs needs one order: %q %q", a, b)
	}
	if key(wshrpc.Command_ControllerInput, "tab:1", block("a")) == key(wshrpc.Command_ControllerInput, "tab:1", block("b")) {
		t.Error("blocks must not wait for each other")
	}
	if a, b := key(wshrpc.Command_EventSub, "tab:1", nil), key(wshrpc.Command_EventUnsub, "tab:1", nil); a == "" || a != b {
		t.Errorf("subscribing and unsubscribing need one order: %q %q", a, b)
	}
	for _, command := range []string{wshrpc.Command_Message, wshrpc.Command_ControllerInput} {
		if got := key(command, "tab:1", nil); got != "" {
			t.Errorf("%s without data has the order key %q", command, got)
		}
	}
}
