// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

import { globalStore } from "@/app/store/jotaiStore";
import { makeMockWaveEnv } from "@/preview/mock/mockwaveenv";
import { atom, PrimitiveAtom } from "jotai";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ProcessViewerViewModel } from "./processviewer";

const BlockId = "processviewer-test-block";

function makeResponse(ts: number, hascpu = true): ProcessListResponse {
    return { processes: [], summary: { total: 0 }, ts, hascpu } as ProcessListResponse;
}

describe("ProcessViewerViewModel polling", () => {
    let tabVisibleAtom: PrimitiveAtom<boolean>;
    let docHidden: boolean;
    let onDocVisibility: () => void;
    let fetches: CommandRemoteProcessListData[];
    let hascpu: boolean;
    let model: ProcessViewerViewModel;

    beforeEach(() => {
        vi.useFakeTimers();
        docHidden = false;
        onDocVisibility = null;
        vi.stubGlobal("document", {
            get hidden() {
                return docHidden;
            },
            addEventListener: (_name: string, fn: () => void) => (onDocVisibility = fn),
            removeEventListener: () => (onDocVisibility = null),
        });
        tabVisibleAtom = atom(true) as PrimitiveAtom<boolean>;
        fetches = [];
        hascpu = true;
        const waveEnv = makeMockWaveEnv({
            atoms: { tabVisibleAtom },
            rpc: {
                RemoteProcessListCommand: async (_client, data) => {
                    fetches.push(data);
                    return data.keepalive ? null : makeResponse(fetches.length, hascpu);
                },
            },
        });
        model = new ProcessViewerViewModel({ blockId: BlockId, waveEnv } as any);
    });

    afterEach(() => {
        model.dispose();
        vi.useRealTimers();
        vi.unstubAllGlobals();
    });

    it("stops while the tab is hidden and fetches at once when it is shown", async () => {
        await vi.advanceTimersByTimeAsync(4100);
        expect(fetches).toHaveLength(3);
        globalStore.set(tabVisibleAtom, false);
        await vi.advanceTimersByTimeAsync(60_000);
        expect(fetches).toHaveLength(3);
        globalStore.set(tabVisibleAtom, true);
        await vi.advanceTimersByTimeAsync(0);
        expect(fetches).toHaveLength(4);
        await vi.advanceTimersByTimeAsync(2000);
        expect(fetches).toHaveLength(5);
    });

    it("stops while the window is hidden", async () => {
        await vi.advanceTimersByTimeAsync(0);
        docHidden = true;
        onDocVisibility();
        await vi.advanceTimersByTimeAsync(60_000);
        expect(fetches).toHaveLength(1);
        docHidden = false;
        onDocVisibility();
        await vi.advanceTimersByTimeAsync(0);
        expect(fetches).toHaveLength(2);
    });

    it("does not start polling from a refresh that happens while hidden", async () => {
        await vi.advanceTimersByTimeAsync(0);
        globalStore.set(tabVisibleAtom, false);
        model.setContainerHeight(500);
        model.setSort("mem");
        await vi.advanceTimersByTimeAsync(10_000);
        expect(fetches).toHaveLength(1);
    });

    it("keeps the paused order alive while hidden, without polling", async () => {
        await vi.advanceTimersByTimeAsync(0);
        model.setPaused(true);
        globalStore.set(tabVisibleAtom, false);
        await vi.advanceTimersByTimeAsync(30_000);
        expect(fetches.slice(1).length).toBeGreaterThanOrEqual(3);
        expect(fetches.slice(1).every((f) => f.keepalive)).toBe(true);
    });

    it("keeps the previous list until CPU values are back", async () => {
        await vi.advanceTimersByTimeAsync(0);
        const before = globalStore.get(model.dataAtom);
        expect(before.ts).toBe(1);
        hascpu = false;
        await vi.advanceTimersByTimeAsync(2000);
        expect(fetches).toHaveLength(2);
        expect(globalStore.get(model.dataAtom)).toBe(before);
        hascpu = true;
        await vi.advanceTimersByTimeAsync(1000);
        expect(globalStore.get(model.dataAtom).ts).toBe(3);
    });

    it("stops for good on dispose", async () => {
        await vi.advanceTimersByTimeAsync(0);
        model.dispose();
        expect(onDocVisibility).toBeNull();
        await vi.advanceTimersByTimeAsync(10_000);
        expect(fetches).toHaveLength(1);
    });
});
