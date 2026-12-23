// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

import { beforeEach, describe, expect, it, vi } from "vitest";

const { eventSub, eventUnsub } = vi.hoisted(() => ({
    eventSub: vi.fn((..._args: any[]) => Promise.resolve()),
    eventUnsub: vi.fn((..._args: any[]) => Promise.resolve()),
}));

vi.mock("@/app/store/windowtype", () => ({ isPreviewWindow: () => false }));
vi.mock("@/app/store/wshclientapi", () => ({
    RpcApi: { EventSubCommand: eventSub, EventUnsubCommand: eventUnsub },
}));

import { getFileSubject, handleWaveEvent, waitForFileSubjects } from "./wps";

function fileEvent(blockId: string, fileName: string): WaveEvent {
    return {
        event: "blockfile",
        scopes: ["block:" + blockId],
        data: { zoneid: blockId, filename: fileName, fileop: "append", data64: "", offset: 0 },
    };
}

describe("file subjects", () => {
    const lastRequest = () => eventSub.mock.lastCall[1] as SubscriptionRequest;

    beforeEach(() => {
        eventSub.mockClear();
        eventUnsub.mockClear();
    });

    it("subscribe only to the blocks that are open", async () => {
        const one = getFileSubject("one", "term");
        const oneAgain = getFileSubject("one", "term");
        const two = getFileSubject("two", "term");
        expect(oneAgain).toBe(one);
        expect(lastRequest()).toEqual({ event: "blockfile", scopes: ["block:one", "block:two"], allscopes: false });

        await waitForFileSubjects();
        expect(eventSub.mock.lastCall[2]).toEqual({ noresponse: false });
        expect(lastRequest().scopes).toEqual(["block:one", "block:two"]);

        one.release();
        expect(lastRequest().scopes).toEqual(["block:one", "block:two"]);
        oneAgain.release();
        expect(lastRequest().scopes).toEqual(["block:two"]);
        two.release();
        expect(eventUnsub).toHaveBeenCalledTimes(1);
    });

    it("get the events of their file only", () => {
        const subject = getFileSubject("one", "term");
        const received = vi.fn();
        subject.subscribe(received);
        handleWaveEvent(fileEvent("one", "term"));
        handleWaveEvent(fileEvent("one", "cache:term:full"));
        handleWaveEvent(fileEvent("two", "term"));
        expect(received).toHaveBeenCalledTimes(1);
        expect(received.mock.lastCall[0].zoneid).toBe("one");
        subject.release();
        handleWaveEvent(fileEvent("one", "term"));
        expect(received).toHaveBeenCalledTimes(1);
    });
});
