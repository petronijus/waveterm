// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

import { atom, PrimitiveAtom } from "jotai";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/layout/index", () => ({}));
vi.mock("./keymodel", () => ({}));
vi.mock("./badge", () => ({}));
vi.mock("./modalmodel", () => ({}));
vi.mock("./services", () => ({}));
vi.mock("./windowtype", () => ({ isPreviewWindow: () => false }));
vi.mock("./wos", () => {
    const blockAtom = atom(null) as PrimitiveAtom<Block>;
    return {
        makeORef: (otype: string, oid: string) => `${otype}:${oid}`,
        getWaveObjectAtom: () => blockAtom,
    };
});
vi.mock("./global-atoms", () => {
    const fullConfigAtom = atom(null) as PrimitiveAtom<FullConfigType>;
    return {
        atoms: { fullConfigAtom, settingsAtom: atom((get) => get(fullConfigAtom)?.settings) },
        blockComponentModelMap: new Map(),
        ConnStatusMapAtom: atom(new Map()),
        orefAtomCache: new Map(),
    };
});

import { getBlockTermDurableAtom, getConnStatusAtom } from "./global";
import { atoms } from "./global-atoms";
import { globalStore } from "./jotaiStore";
import { getWaveObjectAtom } from "./wos";

const blockAtom = getWaveObjectAtom<Block>("block:block") as PrimitiveAtom<Block>;
const ConnName = "me@myserver";

function setConnStatus(status: Partial<ConnStatus>) {
    const statusAtom = getConnStatusAtom(ConnName);
    globalStore.set(statusAtom, { ...globalStore.get(statusAtom), ...status });
}

function setConfig(settings: SettingsType, connection: ConnKeywords) {
    const config: Partial<FullConfigType> = { settings, connections: { [ConnName]: connection } };
    globalStore.set(atoms.fullConfigAtom, config as FullConfigType);
}

describe("getBlockTermDurableAtom", () => {
    const isDurable = () => globalStore.get(getBlockTermDurableAtom("block"));

    beforeEach(() => {
        setConfig({ "conn:wshenabled": true, "term:durable": true }, {});
        setConnStatus({ connected: false, status: "disconnected", wshenabled: false });
        globalStore.set(blockAtom, {
            otype: "block",
            oid: "block",
            version: 1,
            meta: { view: "term", controller: "shell", connection: ConnName },
        } as Block);
    });

    it("follows the config while the connection is down", () => {
        expect(isDurable()).toBe(true);
        setConfig({ "conn:wshenabled": true, "term:durable": false }, {});
        expect(isDurable()).toBe(false);
    });

    it("is not eligible once the connection came up without wsh", () => {
        setConnStatus({ connected: true, status: "connected", wshenabled: true });
        expect(isDurable()).toBe(true);
        setConnStatus({ wshenabled: false });
        expect(isDurable()).toBe(null);
    });

    it("is not eligible after a refusal, connected or not", () => {
        setConfig({ "conn:wshenabled": true, "term:durable": true }, { "conn:wshenabled": false });
        expect(isDurable()).toBe(null);
        setConfig({ "term:durable": true }, {});
        expect(isDurable()).toBe(null);
        setConfig({ "term:durable": true }, { "conn:wshenabled": true });
        expect(isDurable()).toBe(true);
    });

    it("stays durable for a block that has a job", () => {
        setConnStatus({ connected: true, status: "connected", wshenabled: false });
        globalStore.set(blockAtom, { ...globalStore.get(blockAtom), jobid: "job" });
        expect(isDurable()).toBe(true);
    });
});
