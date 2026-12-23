// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

export type PtyFetchResult = { data: Uint8Array; size: number };

export type PtySequencerOpts = {
    // reads everything stored from `offset` on; `size` is the end offset of the returned data
    fetchFrom: (offset: number) => Promise<PtyFetchResult>;
    write: (data: Uint8Array, endOffset: number) => void;
    onTruncate: () => void;
};

type HeldAppend = { offset: number; data: Uint8Array };

// Feeds a terminal the exact byte stream stored in its "term" file. Append events can go missing (a
// dropped websocket loses whatever was in flight) or overlap a read of the file, and one lost chunk
// garbles a full-screen TUI until it repaints everything. Every event carries its file offset, so a
// gap is read back from the file and an overlap is trimmed. While paused, new output is not kept: the
// file has it, so it comes back as a gap.
export class PtySequencer {
    opts: PtySequencerOpts;
    nextOffset: number = 0;
    started: boolean = false;
    syncing: boolean = false;
    resyncRequested: boolean = false;
    paused: boolean = false;
    generation: number = 0;
    disposed: boolean = false;
    held: HeldAppend[] = [];

    constructor(opts: PtySequencerOpts) {
        this.opts = opts;
    }

    start(offset: number) {
        this.nextOffset = offset;
        this.started = true;
        this.drain();
    }

    dispose() {
        this.disposed = true;
        this.held = [];
    }

    pause() {
        this.paused = true;
    }

    resume() {
        this.paused = false;
        this.drain();
    }

    handleAppend(offset: number, data: Uint8Array) {
        if (this.paused) {
            this.resyncRequested = true;
            return;
        }
        this.held.push({ offset, data });
        this.drain();
    }

    handleTruncate() {
        this.generation++;
        this.held = [];
        this.nextOffset = 0;
        this.opts.onTruncate();
    }

    requestResync() {
        this.resyncRequested = true;
        this.drain();
    }

    accept(offset: number, data: Uint8Array): boolean {
        if (offset > this.nextOffset) {
            return false;
        }
        const endOffset = offset + data.length;
        if (endOffset <= this.nextOffset) {
            return true;
        }
        const fresh = offset == this.nextOffset ? data : data.subarray(this.nextOffset - offset);
        this.nextOffset = endOffset;
        this.opts.write(fresh, endOffset);
        return true;
    }

    drain() {
        if (!this.started || this.syncing || this.disposed) {
            return;
        }
        while (this.held.length > 0 && !this.paused) {
            if (!this.accept(this.held[0].offset, this.held[0].data)) {
                this.resyncRequested = true;
                break;
            }
            this.held.shift();
        }
        if (this.resyncRequested && !this.paused) {
            this.resync();
        }
    }

    async resync() {
        this.syncing = true;
        this.resyncRequested = false;
        const generation = this.generation;
        const waitingFor = this.held[0]?.offset ?? 0;
        try {
            const { data, size } = await this.opts.fetchFrom(this.nextOffset);
            if (this.disposed) {
                return;
            }
            if (generation != this.generation) {
                this.resyncRequested = true;
            } else if (size < this.nextOffset) {
                // the file was truncated while we were not receiving events
                const held = this.held;
                this.handleTruncate();
                this.held = held;
                this.resyncRequested = true;
            } else {
                if (data != null && data.length > 0) {
                    this.skipTo(size - data.length);
                    this.accept(size - data.length, data);
                }
                // an append is stored before its event is sent, so what is still missing is not coming
                this.skipTo(waitingFor);
            }
        } catch (e) {
            console.log("error reading back terminal output", e);
            // showing the output we do have beats freezing the terminal
            if (this.held.length > 0) {
                this.skipTo(this.held[0].offset);
            }
        } finally {
            this.syncing = false;
        }
        this.drain();
    }

    skipTo(offset: number) {
        if (offset > this.nextOffset) {
            this.nextOffset = offset;
        }
    }
}
