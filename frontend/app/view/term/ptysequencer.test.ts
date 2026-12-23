// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

import { beforeEach, describe, expect, it, vi } from "vitest";
import { PtySequencer, type PtyFetchResult } from "./ptysequencer";

const enc = new TextEncoder();
const dec = new TextDecoder();

// stands in for the circular "term" file on the server
class FakeFile {
    content = "";
    ringSize = Infinity;

    append(text: string): { offset: number; data: Uint8Array } {
        const offset = this.content.length;
        this.content += text;
        return { offset, data: enc.encode(text) };
    }

    read(offset: number): PtyFetchResult {
        const size = this.content.length;
        const start = Math.min(Math.max(offset, size - this.ringSize), size);
        return { data: enc.encode(this.content.slice(start)), size };
    }
}

describe("PtySequencer", () => {
    let file: FakeFile;
    let screen: string;
    let endOffset: number;
    let fetchFrom: ReturnType<typeof vi.fn<(offset: number) => Promise<PtyFetchResult>>>;
    let seq: PtySequencer;

    const settle = () => vi.waitFor(() => expect(seq.syncing).toBe(false));

    beforeEach(() => {
        file = new FakeFile();
        screen = "";
        endOffset = 0;
        fetchFrom = vi.fn(async (offset: number) => file.read(offset));
        seq = new PtySequencer({
            fetchFrom,
            write: (data, end) => {
                screen += dec.decode(data);
                endOffset = end;
            },
            onTruncate: () => {
                screen = "";
            },
        });
    });

    const deliver = (ev: { offset: number; data: Uint8Array }) => seq.handleAppend(ev.offset, ev.data);

    it("writes in-order appends without reading the file", () => {
        seq.start(0);
        deliver(file.append("one "));
        deliver(file.append("two"));
        expect(screen).toBe("one two");
        expect(endOffset).toBe(7);
        expect(fetchFrom).not.toHaveBeenCalled();
    });

    it("writes output that arrived while the terminal was loading", () => {
        file.append("loaded ");
        deliver(file.append("meanwhile"));
        expect(screen).toBe("");
        seq.start(7);
        expect(screen).toBe("meanwhile");
    });

    it("trims output that the initial read already covered", () => {
        const a = file.append("abc");
        const b = file.append("def");
        deliver(a);
        deliver(b);
        seq.start(4);
        expect(screen).toBe("ef");
        expect(endOffset).toBe(6);
    });

    it("reads back a lost append before writing the next one", async () => {
        seq.start(0);
        deliver(file.append("a"));
        file.append("LOST");
        deliver(file.append("b"));
        deliver(file.append("c"));
        await settle();
        expect(screen).toBe("aLOSTbc");
        expect(fetchFrom).toHaveBeenCalledTimes(1);
    });

    it("recovers the last append after a reconnect, when no further output follows", async () => {
        seq.start(0);
        deliver(file.append("a"));
        file.append("final frame");
        seq.requestResync();
        await settle();
        expect(screen).toBe("afinal frame");
    });

    it("runs a resync requested before the terminal finished loading", async () => {
        file.append("loaded");
        seq.requestResync();
        file.append(" lost");
        seq.start(6);
        await settle();
        expect(screen).toBe(" lost");
    });

    it("handles events that arrive out of order", async () => {
        seq.start(0);
        const a = file.append("a");
        const b = file.append("b");
        deliver(b);
        deliver(a);
        await settle();
        expect(screen).toBe("ab");
    });

    it("continues after output that has already left the ring buffer", async () => {
        file.ringSize = 4;
        seq.start(0);
        file.append("0123456789");
        deliver(file.append("X"));
        await settle();
        expect(screen).toBe("789X");
        expect(endOffset).toBe(11);
    });

    it("starts over on truncate and drops a read that was in flight", async () => {
        seq.start(0);
        file.append("old");
        seq.requestResync();
        file.content = "";
        seq.handleTruncate();
        deliver(file.append("new"));
        await settle();
        expect(screen).toBe("new");
        expect(endOffset).toBe(3);
    });

    it("notices a truncate it was never told about", async () => {
        seq.start(0);
        deliver(file.append("old content"));
        file.content = "";
        file.append("new");
        seq.requestResync();
        await settle();
        expect(screen).toBe("new");
    });

    it("keeps showing output when the file cannot be read", async () => {
        vi.spyOn(console, "log").mockImplementation(() => {});
        fetchFrom.mockRejectedValue(new Error("offline"));
        seq.start(0);
        file.append("LOST");
        deliver(file.append("next"));
        await settle();
        expect(screen).toBe("next");
    });

    it("does not spin when the file never contains the missing bytes", async () => {
        seq.start(0);
        seq.handleAppend(100, enc.encode("x"));
        await settle();
        expect(screen).toBe("x");
        expect(fetchFrom).toHaveBeenCalledTimes(1);
    });

    it("takes nothing while paused and reads it back afterwards", async () => {
        file.ringSize = 6;
        seq.start(0);
        deliver(file.append("start "));
        seq.pause();
        deliver(file.append("skipped "));
        deliver(file.append("the "));
        deliver(file.append("end"));
        await settle();
        expect(screen).toBe("start ");
        expect(seq.held.length).toBe(0);
        expect(fetchFrom).not.toHaveBeenCalled();
        seq.resume();
        await settle();
        expect(screen).toBe("start he end");
        deliver(file.append("!"));
        expect(screen).toBe("start he end!");
        expect(fetchFrom).toHaveBeenCalledTimes(1);
    });

    it("reads nothing back when nothing came during a pause", () => {
        seq.start(0);
        seq.pause();
        seq.resume();
        deliver(file.append("text"));
        expect(screen).toBe("text");
        expect(fetchFrom).not.toHaveBeenCalled();
    });

    it("writes nothing after dispose", async () => {
        seq.start(0);
        file.append("late");
        seq.requestResync();
        seq.dispose();
        await settle();
        expect(screen).toBe("");
    });
});
