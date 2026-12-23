// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

import type { BlockNodeModel } from "@/app/block/blocktypes";
import { setBadge } from "@/app/store/badge";
import { addResubscribedHandler, getFileSubject, waitForFileSubjects } from "@/app/store/wps";
import { RpcApi } from "@/app/store/wshclientapi";
import { TabRpcClient } from "@/app/store/wshrpcutil";
import {
    atoms,
    fetchWaveFile,
    getApi,
    getBlockMetaKeyAtom,
    getOverrideConfigAtom,
    getSettingsKeyAtom,
    globalStore,
    isDev,
    openLink,
    setBlockUploadState,
    WOS,
} from "@/store/global";
import * as services from "@/store/services";
import { PLATFORM, PlatformMacOS } from "@/util/platformutil";
import { base64ToArray, fireAndForget, isSshConnName } from "@/util/util";
import { FitAddon } from "@xterm/addon-fit";
import { ImageAddon } from "@xterm/addon-image";
import { SearchAddon } from "@xterm/addon-search";
import { SerializeAddon } from "@xterm/addon-serialize";
import { WebglAddon } from "@xterm/addon-webgl";
import * as TermTypes from "@xterm/xterm";
import { Terminal } from "@xterm/xterm";
import debug from "debug";
import * as jotai from "jotai";
import { debounce } from "throttle-debounce";
import { WaveLinkProvider } from "./linkprovider";
import {
    agentKindForCommand,
    handleOsc11Command,
    handleOsc16162Command,
    handleOsc52Command,
    handleOsc7Command,
    handleOsc9Command,
    isClaudeCodeCommand,
    type ShellIntegrationStatus,
} from "./osc-handlers";
import { PtySequencer, type PtyFetchResult } from "./ptysequencer";
import {
    AliasChunkDelayMs,
    BracketedPasteMode,
    buildAliasChunks,
    isAliasTrigger,
    joinWrappedRows,
    matchAlias,
    MaxWrappedRows,
} from "./term-aliases";
import { makeTermLinkHandlers } from "./term-links";
import {
    bufferLinesToText,
    createRemoteTempFileFromBlob,
    createTempFileFromBlob,
    extractAllClipboardData,
    getTerminalCopyText,
    normalizeCursorStyle,
    quoteForPosixShell,
    uploadFileToRemoteTemp,
} from "./termutil";

const dlog = debug("wave:termwrap");

const TermFileName = "term";
const TermCacheFileName = "cache:term:full";
const MinDataProcessedForCache = 100 * 1024;
export const SupportsImageInput = true;
const MaxRepaintTransactionMs = 2000;

// Streaming output (an agent thinking, a build log) arrives as many small pty chunks; feeding
// each one to xterm.write separately makes the renderer parse + repaint per chunk, which burns
// 30-40% of a core per visible streaming terminal. Instead, coalesce chunks and flush at most
// ~30x/s. The first chunk after a quiet period flushes immediately, so interactive echo
// (keystrokes, prompt redraws) never waits on the timer.
const TermWriteFlushIntervalMs = 33;
const TermWriteFlushMaxBytes = 256 * 1024;
// The server can send output faster than xterm parses it, and xterm throws away what it is given beyond
// 50 MB. Before that, stop taking output until xterm has caught up.
const TermParseHighWaterBytes = 16 * 1024 * 1024;
const TermParseLowWaterBytes = 1024 * 1024;

// A hidden tab's WebGL contexts keep their glyph atlases and framebuffers resident in the GPU
// process although nothing is drawn (measured ~16 MB per terminal). After a grace period that
// rides out quick back-and-forth tab switches, a hidden terminal falls back to the DOM renderer
// and gets WebGL back when its tab is shown again.
const WebGLHiddenReleaseDelayMs = 60 * 1000;

// detect webgl support
function detectWebGLSupport(): boolean {
    try {
        const canvas = document.createElement("canvas");
        const ctx = canvas.getContext("webgl2");
        return !!ctx;
    } catch (e) {
        return false;
    }
}

export const WebGLSupported = detectWebGLSupport();
let loggedWebGL = false;

type TermWrapOptions = {
    keydownHandler?: (e: KeyboardEvent) => boolean;
    useWebGl?: boolean;
    sendDataHandler?: (data: string) => void;
    nodeModel?: BlockNodeModel;
    bgColor?: string; // real (themed) panel background, reported back on OSC 11 queries
};

// DEC private modes that are safe to replay on durable reconnect.
// Mouse tracking (1000-1006) and bracketed paste (2004) are included.
// Alternate screen (47/1049), cursor visibility (25), and synchronized
// output (2026) are excluded to avoid unintended display side effects.
const SafeReplayDecModes = new Set([1000, 1002, 1003, 1005, 1006, 2004]);

export class TermWrap {
    tabId: string;
    blockId: string;
    ptyOffset: number;
    dataBytesProcessed: number;
    terminal: Terminal;
    connectElem: HTMLDivElement;
    fitAddon: FitAddon;
    searchAddon: SearchAddon;
    serializeAddon: SerializeAddon;
    imageAddon: ImageAddon | null = null;
    mainFileSubject: SubjectWithRef<WSFileEventData>;
    loaded: boolean;
    ptySequencer: PtySequencer;
    pendingWriteChunks: Uint8Array[] = [];
    pendingWriteBytes: number = 0;
    pendingParseBytes: number = 0;
    pendingWriteEndOffset: number = 0;
    pendingWriteFlushTimer: NodeJS.Timeout = null;
    lastWriteFlushTs: number = 0;
    handleResize_debounced: () => void;
    hasResized: boolean;
    multiInputCallback: (data: string) => void;
    sendDataHandler: (data: string) => void;
    bgColor: string; // real (themed) panel background, reported on OSC 11 queries
    lastReportedCwd: string = null; // last cwd the shell reported via OSC 7
    onSearchResultsDidChange?: (result: { resultIndex: number; resultCount: number }) => void;
    toDispose: TermTypes.IDisposable[] = [];
    webglAddon: WebglAddon | null = null;
    webglContextLossDisposable: TermTypes.IDisposable | null = null;
    webglHiddenReleaseTimer: ReturnType<typeof setTimeout> | null = null;
    // set only when hiding released WebGL, so a user's manual switch to DOM is never undone
    webglReleasedForHidden: boolean = false;
    webglEnabledAtom: jotai.PrimitiveAtom<boolean>;
    pendingInput: string[] = [];
    pendingInputTimer: NodeJS.Timeout = null;
    pasteActive: boolean = false;
    uploadActive: boolean = false;
    lastUpdated: number;
    promptMarkers: TermTypes.IMarker[] = [];
    shellIntegrationStatusAtom: jotai.PrimitiveAtom<ShellIntegrationStatus | null>;
    lastCommandAtom: jotai.PrimitiveAtom<string | null>;
    claudeCodeActiveAtom: jotai.PrimitiveAtom<boolean>;
    agentKindAtom: jotai.PrimitiveAtom<string>; // which AI agent is running: "claude" | "gemini" | "codex" | null
    // The tab "working"/"done" activity indicator is now derived on the backend from
    // the PTY stream (so it works for background tabs whose view is unmounted) — see
    // pkg/blockcontroller/termactivity.go and emain/emain-term-notify.ts.
    nodeModel: BlockNodeModel; // this can be null
    hoveredLinkUri: string | null = null;
    onLinkHover?: (uri: string | null, mouseX: number, mouseY: number, showUrl: boolean) => void;

    _visibilityChangeHandler: (() => void) | null = null;

    // Paste deduplication
    // xterm.js paste() method triggers onData event, which can cause duplicate sends
    lastPasteData: string = "";
    lastPasteTime: number = 0;

    // dev only (for debugging)
    recentWrites: { idx: number; data: string; ts: number }[] = [];
    recentWritesCounter: number = 0;

    // for repaint transaction scrolling behavior
    lastClearScrollbackTs: number = 0;
    lastMode2026SetTs: number = 0;
    lastMode2026ResetTs: number = 0;
    inSyncTransaction: boolean = false;
    inRepaintTransaction: boolean = false;

    // Track active DEC private modes for durable reconnect state restoration
    activeDecModes: Set<number> = new Set();

    constructor(
        tabId: string,
        blockId: string,
        connectElem: HTMLDivElement,
        options: TermTypes.ITerminalOptions & TermTypes.ITerminalInitOnlyOptions,
        waveOptions: TermWrapOptions
    ) {
        this.loaded = false;
        this.tabId = tabId;
        this.blockId = blockId;
        this.sendDataHandler = waveOptions.sendDataHandler;
        this.bgColor = waveOptions.bgColor;
        this.nodeModel = waveOptions.nodeModel;
        this.ptyOffset = 0;
        this.dataBytesProcessed = 0;
        this.hasResized = false;
        this.lastUpdated = Date.now();
        this.promptMarkers = [];
        this.shellIntegrationStatusAtom = jotai.atom(null) as jotai.PrimitiveAtom<ShellIntegrationStatus | null>;
        this.lastCommandAtom = jotai.atom(null) as jotai.PrimitiveAtom<string | null>;
        this.claudeCodeActiveAtom = jotai.atom(false);
        this.agentKindAtom = jotai.atom(null) as jotai.PrimitiveAtom<string>;
        this.webglEnabledAtom = jotai.atom(false) as jotai.PrimitiveAtom<boolean>;
        // A link opens on the platform's modifier-click, never on a bare click: terminal output is
        // untrusted, and an OSC 8 hyperlink can hide any target behind arbitrary text.
        const linkHandlers = makeTermLinkHandlers(
            PLATFORM === PlatformMacOS,
            (uri) => fireAndForget(() => openLink(uri)),
            (uri, x, y, showUrl) => {
                this.hoveredLinkUri = uri;
                this.onLinkHover?.(uri, x, y, showUrl);
            }
        );
        this.terminal = new Terminal({
            ...options,
            linkHandler: {
                activate: linkHandlers.activate,
                hover: linkHandlers.osc8Hover,
                leave: linkHandlers.leave,
            },
        });
        this.fitAddon = new FitAddon();
        this.serializeAddon = new SerializeAddon();
        this.searchAddon = new SearchAddon();
        this.terminal.loadAddon(this.searchAddon);
        this.terminal.loadAddon(this.fitAddon);
        this.terminal.loadAddon(this.serializeAddon);
        this.toDispose.push(
            this.terminal.registerLinkProvider(
                new WaveLinkProvider(this.terminal, linkHandlers.activate, {
                    hover: linkHandlers.hover,
                    leave: linkHandlers.leave,
                })
            )
        );
        // Inline terminal images: Sixel + iTerm2 inline (IIP, PNG/JPEG). Best-effort —
        // never let an addon-load failure take down the terminal.
        try {
            this.imageAddon = new ImageAddon({ sixelSupport: true });
            this.terminal.loadAddon(this.imageAddon);
        } catch (e) {
            console.error("[termwrap] ImageAddon failed to load", e);
            this.imageAddon = null;
        }
        this.setTermRenderer(WebGLSupported && waveOptions.useWebGl ? "webgl" : "dom");
        // Register OSC handlers
        this.terminal.parser.registerOscHandler(7, (data: string) => {
            try {
                return handleOsc7Command(data, this.blockId, this.loaded, this);
            } catch (e) {
                console.error("[termwrap] osc 7 handler error", this.blockId, e);
                return false;
            }
        });
        this.terminal.parser.registerOscHandler(9, (data: string) => {
            try {
                return handleOsc9Command(data, this.blockId, this.loaded, this);
            } catch (e) {
                console.error("[termwrap] osc 9 handler error", this.blockId, e);
                return false;
            }
        });
        this.terminal.parser.registerOscHandler(11, (data: string) => {
            try {
                return handleOsc11Command(data, this);
            } catch (e) {
                console.error("[termwrap] osc 11 handler error", this.blockId, e);
                return false;
            }
        });
        this.terminal.parser.registerOscHandler(52, (data: string) => {
            try {
                return handleOsc52Command(data, this.blockId, this.loaded, this);
            } catch (e) {
                console.error("[termwrap] osc 52 handler error", this.blockId, e);
                return false;
            }
        });
        this.terminal.parser.registerOscHandler(16162, (data: string) => {
            try {
                return handleOsc16162Command(data, this.blockId, this.loaded, this);
            } catch (e) {
                console.error("[termwrap] osc 16162 handler error", this.blockId, e);
                return false;
            }
        });
        this.toDispose.push(
            this.terminal.parser.registerCsiHandler({ final: "J" }, (params) => {
                if (params == null || params.length < 1) {
                    return false;
                }
                if (params[0] === 3) {
                    this.lastClearScrollbackTs = Date.now();
                    if (this.inSyncTransaction) {
                        console.log("[termwrap] repaint transaction starting");
                        this.inRepaintTransaction = true;
                    }
                }
                return false;
            })
        );
        this.toDispose.push(
            this.terminal.parser.registerCsiHandler({ prefix: "?", final: "h" }, (params) => {
                if (params == null || params.length < 1) {
                    return false;
                }
                for (const mode of params) {
                    const m = mode as number;
                    this.activeDecModes.add(m);
                    if (m === 2026) {
                        this.lastMode2026SetTs = Date.now();
                        this.inSyncTransaction = true;
                    }
                }
                return false;
            })
        );
        this.toDispose.push(
            this.terminal.parser.registerCsiHandler({ prefix: "?", final: "l" }, (params) => {
                if (params == null || params.length < 1) {
                    // No parameters: clear all DEC modes
                    this.activeDecModes.clear();
                    if (this.inSyncTransaction) {
                        this.lastMode2026ResetTs = Date.now();
                        this.inSyncTransaction = false;
                        const wasRepaint = this.inRepaintTransaction;
                        this.inRepaintTransaction = false;
                        if (wasRepaint && Date.now() - this.lastClearScrollbackTs <= MaxRepaintTransactionMs) {
                            setTimeout(() => {
                                console.log("[termwrap] repaint transaction complete, scrolling to bottom");
                                this.terminal.scrollToBottom();
                            }, 20);
                        }
                    }
                    return false;
                }
                for (const mode of params) {
                    const m = mode as number;
                    this.activeDecModes.delete(m);
                    if (m === 2026) {
                        this.lastMode2026ResetTs = Date.now();
                        this.inSyncTransaction = false;
                        const wasRepaint = this.inRepaintTransaction;
                        this.inRepaintTransaction = false;
                        if (wasRepaint && Date.now() - this.lastClearScrollbackTs <= MaxRepaintTransactionMs) {
                            setTimeout(() => {
                                console.log("[termwrap] repaint transaction complete, scrolling to bottom");
                                this.terminal.scrollToBottom();
                            }, 20);
                        }
                    }
                }
                return false;
            })
        );
        this.toDispose.push(
            this.terminal.onBell(() => {
                if (!this.loaded) {
                    return true;
                }
                console.log("BEL received in terminal", this.blockId);
                const bellSoundEnabled =
                    globalStore.get(getOverrideConfigAtom(this.blockId, "term:bellsound")) ?? false;
                if (bellSoundEnabled) {
                    fireAndForget(() => RpcApi.ElectronSystemBellCommand(TabRpcClient, { route: "electron" }));
                }
                const bellIndicatorEnabled =
                    globalStore.get(getOverrideConfigAtom(this.blockId, "term:bellindicator")) ?? false;
                if (bellIndicatorEnabled) {
                    setBadge(this.blockId, { icon: "bell", color: "#fbbf24", priority: 1 });
                }
                // The agent "waiting for you" tab state (Claude/Gemini/Codex rings the
                // bell when a turn finishes) is now derived on the backend so it works
                // for background tabs too — see pkg/blockcontroller/termactivity.go.
                return true;
            })
        );
        this.terminal.attachCustomKeyEventHandler((e: KeyboardEvent) => {
            if (!waveOptions.keydownHandler) {
                return true;
            }
            return waveOptions.keydownHandler(e);
        });
        this.connectElem = connectElem;
        this.mainFileSubject = null;
        this.ptySequencer = new PtySequencer({
            fetchFrom: this.fetchPtyData.bind(this),
            write: this.queueTerminalWrite.bind(this),
            onTruncate: this.handlePtyTruncate.bind(this),
        });
        this.handleResize_debounced = debounce(50, this.handleResize.bind(this));
        this.terminal.open(this.connectElem);

        const dragoverHandler = (e: DragEvent) => {
            e.preventDefault();
            if (e.dataTransfer) {
                e.dataTransfer.dropEffect = "copy";
            }
        };
        const dropHandler = async (e: DragEvent) => {
            e.preventDefault();
            if (!e.dataTransfer || e.dataTransfer.files.length === 0) {
                return;
            }
            // On a remote terminal, upload the dropped files to the remote host and
            // paste the remote paths; locally, the OS path is directly usable.
            const connName = globalStore.get(getBlockMetaKeyAtom(this.blockId, "connection"));
            const remote = isSshConnName(connName);
            const paths: string[] = [];
            for (let i = 0; i < e.dataTransfer.files.length; i++) {
                const file = e.dataTransfer.files[i];
                if (!remote) {
                    const filePath = getApi().getPathForFile(file);
                    if (filePath) {
                        paths.push(quoteForPosixShell(filePath));
                    }
                    continue;
                }
                this.uploadActive = true;
                setBlockUploadState(this.blockId, { active: true, fileName: file.name, fileSize: file.size });
                try {
                    const tempPath = await uploadFileToRemoteTemp(file, connName);
                    paths.push(quoteForPosixShell(tempPath));
                } catch (err) {
                    console.error("Failed to transfer dropped file to remote:", err);
                } finally {
                    this.uploadActive = false;
                    setBlockUploadState(this.blockId, null);
                }
            }
            if (paths.length > 0) {
                this.terminal.paste(paths.join(" ") + " ");
            }
        };
        this.connectElem.addEventListener("dragover", dragoverHandler);
        this.connectElem.addEventListener("drop", dropHandler);
        this.toDispose.push({
            dispose: () => {
                this.connectElem.removeEventListener("dragover", dragoverHandler);
                this.connectElem.removeEventListener("drop", dropHandler);
            },
        });
        this.handleResize();
        const pasteHandler = this.pasteHandler.bind(this);
        this.connectElem.addEventListener("paste", pasteHandler, true);
        this.toDispose.push({
            dispose: () => {
                this.connectElem.removeEventListener("paste", pasteHandler, true);
            },
        });

        // Intercept native copy (macOS Cmd+C via Electron role:"copy", etc.).
        // xterm's own copy handler (bubble-phase on element) writes
        // selectionText verbatim, which keeps real trailing space cells
        // padded to the terminal width. A capture-phase listener fires first
        // for events targeting the textarea, so we can trim and preventDefault.
        const copyHandler = (e: ClipboardEvent) => {
            if (!this.terminal.hasSelection()) {
                return;
            }
            const text = this.getCopyText();
            e.preventDefault();
            e.stopPropagation();
            navigator.clipboard.writeText(text);
        };
        if (this.terminal.element != null) {
            this.terminal.element.addEventListener("copy", copyHandler, true);
            this.toDispose.push({
                dispose: () => {
                    this.terminal.element.removeEventListener("copy", copyHandler, true);
                },
            });
        }

        // dev-only registry so the smoke suite can drive selection/copy without
        // pixel coordinates (the WebGL renderer leaves no DOM text to target)
        if (isDev()) {
            const wraps: Map<string, TermWrap> = ((window as any).__termwraps ??= new Map());
            wraps.set(this.blockId, this);
        }
    }

    getZoneId(): string {
        return this.blockId;
    }

    getCopyText(): string {
        return getTerminalCopyText(this.terminal);
    }

    setCursorStyle(cursorStyle: string) {
        this.terminal.options.cursorStyle = normalizeCursorStyle(cursorStyle);
    }

    setCursorBlink(cursorBlink: boolean) {
        this.terminal.options.cursorBlink = cursorBlink ?? false;
    }

    setTermRenderer(renderer: "webgl" | "dom") {
        if (renderer === "webgl") {
            if (this.webglAddon != null) {
                return;
            }
            if (!WebGLSupported) {
                renderer = "dom";
            }
        } else {
            if (this.webglAddon == null) {
                return;
            }
        }
        if (this.webglAddon != null) {
            this.webglContextLossDisposable?.dispose();
            this.webglContextLossDisposable = null;
            this.webglAddon.dispose();
            this.webglAddon = null;
            globalStore.set(this.webglEnabledAtom, false);
        }
        if (renderer === "webgl") {
            const addon = new WebglAddon();
            this.webglContextLossDisposable = addon.onContextLoss(() => {
                this.setTermRenderer("dom");
            });
            this.terminal.loadAddon(addon);
            this.webglAddon = addon;
            globalStore.set(this.webglEnabledAtom, true);
            if (!loggedWebGL) {
                console.log("loaded webgl!");
                loggedWebGL = true;
            }
        }
    }

    getTermRenderer(): "webgl" | "dom" {
        return this.webglAddon != null ? "webgl" : "dom";
    }

    isWebGlEnabled(): boolean {
        return this.webglAddon != null;
    }

    async initTerminal() {
        const copyOnSelectAtom = getSettingsKeyAtom("term:copyonselect");
        this.toDispose.push(this.terminal.onData(this.handleTermData.bind(this)));
        this.toDispose.push(
            this.terminal.onSelectionChange(
                debounce(50, () => {
                    if (!globalStore.get(copyOnSelectAtom)) {
                        return;
                    }
                    // Don't copy-on-select when the search bar has focus — navigating
                    // search results changes the terminal selection programmatically.
                    const active = document.activeElement;
                    if (active != null && active.closest(".search-container") != null) {
                        return;
                    }
                    const selectedText = this.getCopyText();
                    if (selectedText.length > 0) {
                        navigator.clipboard.writeText(selectedText);
                    }
                })
            )
        );
        if (this.onSearchResultsDidChange != null) {
            this.toDispose.push(this.searchAddon.onDidChangeResults(this.onSearchResultsDidChange.bind(this)));
        }

        this.mainFileSubject = getFileSubject(this.getZoneId(), TermFileName);
        this.mainFileSubject.subscribe(this.handleNewFileSubjectData.bind(this));
        this.toDispose.push({ dispose: addResubscribedHandler(() => this.ptySequencer.requestResync()) });
        const subscribedPromise = waitForFileSubjects().catch((e) => {
            console.log("error confirming terminal subscription", this.blockId, e);
        });

        try {
            const rtInfo = await RpcApi.GetRTInfoCommand(TabRpcClient, {
                oref: WOS.makeORef("block", this.blockId),
            });
            let shellState: ShellIntegrationStatus = null;

            if (rtInfo && rtInfo["shell:integration"]) {
                shellState = rtInfo["shell:state"] as ShellIntegrationStatus;
                globalStore.set(this.shellIntegrationStatusAtom, shellState || null);
            } else {
                globalStore.set(this.shellIntegrationStatusAtom, null);
            }

            const lastCmd = rtInfo ? rtInfo["shell:lastcmd"] : null;
            const running = shellState === "running-command";
            const isCC = running && isClaudeCodeCommand(lastCmd);
            globalStore.set(this.lastCommandAtom, lastCmd || null);
            globalStore.set(this.claudeCodeActiveAtom, isCC);
            globalStore.set(this.agentKindAtom, running ? agentKindForCommand(lastCmd) : null);
        } catch (e) {
            console.log("Error loading runtime info:", e);
        }

        await subscribedPromise;
        try {
            await this.loadInitialTerminalData();
        } catch (e) {
            console.log("error loading terminal data, retrying", this.blockId, e);
            this.ptySequencer.requestResync();
        }
        this.loaded = true;
        this.ptySequencer.start(this.ptyOffset);
        this._visibilityChangeHandler = () => {
            if (document.visibilityState === "visible") {
                this.refreshAfterVisibilityChange();
            }
        };
        document.addEventListener("visibilitychange", this._visibilityChangeHandler);
        const unsubTabVisible = globalStore.sub(atoms.tabVisibleAtom, () => this.handleTabVisibilityChange());
        this.toDispose.push({ dispose: unsubTabVisible });
        // a terminal can be created inside a tab that is already in the background
        this.handleTabVisibilityChange();
        this.runProcessIdleTimeout();
    }

    handleTabVisibilityChange() {
        if (globalStore.get(atoms.tabVisibleAtom)) {
            if (this.webglHiddenReleaseTimer != null) {
                clearTimeout(this.webglHiddenReleaseTimer);
                this.webglHiddenReleaseTimer = null;
            }
            if (this.webglReleasedForHidden) {
                this.webglReleasedForHidden = false;
                this.setTermRenderer("webgl");
            }
            return;
        }
        if (this.webglAddon == null || this.webglHiddenReleaseTimer != null) {
            return;
        }
        this.webglHiddenReleaseTimer = setTimeout(() => {
            this.webglHiddenReleaseTimer = null;
            if (globalStore.get(atoms.tabVisibleAtom) || this.webglAddon == null) {
                return;
            }
            this.setTermRenderer("dom");
            this.webglReleasedForHidden = true;
        }, WebGLHiddenReleaseDelayMs);
    }

    refreshAfterVisibilityChange() {
        // After sleep/resume, Chromium's IntersectionObserver often does not re-fire
        // (the terminal element was visible before suspend and visible after, so the
        // intersection state did not change). This leaves xterm.js RenderService
        // _isPaused stuck at its pre-sleep value. When paused, RenderService.refreshRows
        // early-returns (sets _needsFullRefresh, returns) so every terminal.write() that
        // happens after resume renders nothing — typing is invisible even though the
        // underlying xterm.js buffer receives the data (visible after an app restart that
        // rebuilds the terminal from WaveFS).
        //
        // Fix: explicitly reset _isPaused and refresh via the normal RenderService path so
        // that subsequent writes render normally. Fallback to a direct renderer.renderRows
        // (the original approach) if the RenderService private API is unavailable.
        const core = (this.terminal as any)._core;
        const renderService = core?._renderService;
        if (renderService) {
            renderService._isPaused = false;
            renderService.refreshRows(0, this.terminal.rows - 1);
        } else {
            const renderer = core?._renderService?._renderer?.value;
            if (renderer && typeof renderer.renderRows === "function") {
                renderer.renderRows(0, this.terminal.rows - 1);
            }
        }
        // Also trigger a fit in case dimensions changed while hidden
        this.fitAddon.fit();
    }

    dispose() {
        if (isDev()) {
            (window as any).__termwraps?.delete(this.blockId);
        }
        if (this.pendingWriteFlushTimer != null) {
            clearTimeout(this.pendingWriteFlushTimer);
            this.pendingWriteFlushTimer = null;
        }
        if (this.pendingInputTimer != null) {
            clearTimeout(this.pendingInputTimer);
            this.pendingInputTimer = null;
        }
        if (this.webglHiddenReleaseTimer != null) {
            clearTimeout(this.webglHiddenReleaseTimer);
            this.webglHiddenReleaseTimer = null;
        }
        this.pendingInput = [];
        this.ptySequencer.dispose();
        this.pendingWriteChunks = [];
        this.pendingWriteBytes = 0;
        if (this._visibilityChangeHandler) {
            document.removeEventListener("visibilitychange", this._visibilityChangeHandler);
            this._visibilityChangeHandler = null;
        }
        this.promptMarkers.forEach((marker) => {
            try {
                marker.dispose();
            } catch (_) {
                /* nothing */
            }
        });
        this.promptMarkers = [];
        this.webglContextLossDisposable?.dispose();
        this.webglContextLossDisposable = null;
        this.terminal.dispose();
        this.toDispose.forEach((d) => {
            try {
                d.dispose();
            } catch (_) {
                /* nothing */
            }
        });
        this.mainFileSubject.release();
    }

    handleTermData(data: string) {
        if (!this.loaded) {
            return;
        }
        // swallow stray input while a dropped file is being uploaded to the remote
        if (this.uploadActive) {
            return;
        }

        const chunks = this.expandAlias(data);
        if (chunks != null) {
            this.queueInput(chunks);
            return;
        }
        if (this.pendingInput.length > 0) {
            // a keystroke typed while an expansion is still going out queues behind it, or it
            // would overtake the paste and land in the middle of the expanded text
            this.queueInput([data]);
            return;
        }
        this.sendInput(data);
    }

    sendInput(data: string) {
        this.sendDataHandler?.(data);
        this.multiInputCallback?.(data);
    }

    queueInput(chunks: string[]) {
        this.pendingInput.push(...chunks);
        if (this.pendingInputTimer != null) {
            return;
        }
        const sendNext = () => {
            const next = this.pendingInput.shift();
            if (next == null) {
                this.pendingInputTimer = null;
                return;
            }
            this.sendInput(next);
            this.pendingInputTimer = setTimeout(sendNext, AliasChunkDelayMs);
        };
        sendNext();
    }

    textBeforeCursor(): string {
        const buf = this.terminal.buffer.active;
        const cursorRow = buf.baseY + buf.cursorY;
        const rows: { text: string; wrapped: boolean }[] = [];
        for (let row = cursorRow; row >= 0 && cursorRow - row < MaxWrappedRows; row--) {
            const line = buf.getLine(row);
            if (line == null) {
                break;
            }
            const text = row == cursorRow ? line.translateToString(false, 0, buf.cursorX) : line.translateToString();
            rows.unshift({ text, wrapped: line.isWrapped });
            if (!line.isWrapped) {
                break;
            }
        }
        return joinWrappedRows(rows);
    }

    // the alias is matched against what is actually on screen in front of the cursor rather than
    // against the keystrokes seen here, so history, arrow keys and edits can't desync it
    expandAlias(data: string): string[] {
        if (!isAliasTrigger(data)) {
            return null;
        }
        const aliases = globalStore.get(getSettingsKeyAtom("term:aliases"));
        if (aliases == null) {
            return null;
        }
        const match = matchAlias(this.textBeforeCursor(), aliases);
        if (match == null) {
            return null;
        }
        return buildAliasChunks(match, data, this.activeDecModes.has(BracketedPasteMode));
    }

    addFocusListener(focusFn: () => void) {
        this.terminal.textarea.addEventListener("focus", focusFn);
    }

    handleNewFileSubjectData(msg: WSFileEventData) {
        if (msg.fileop == "truncate") {
            this.ptySequencer.handleTruncate();
        } else if (msg.fileop == "append") {
            this.ptySequencer.handleAppend(msg.offset, base64ToArray(msg.data64));
        } else {
            console.log("bad fileop for terminal", msg);
            return;
        }
    }

    async fetchPtyData(offset: number): Promise<PtyFetchResult> {
        const { data, fileInfo } = await fetchWaveFile(this.getZoneId(), TermFileName, offset);
        return { data, size: fileInfo?.size ?? 0 };
    }

    handlePtyTruncate() {
        this.flushPendingWrites();
        this.terminal.clear();
        // queued behind the writes xterm has not parsed yet, whose callbacks still report old offsets
        this.terminal.write("", () => {
            this.ptyOffset = 0;
        });
    }

    queueTerminalWrite(data: Uint8Array, endOffset: number) {
        this.pendingWriteEndOffset = endOffset;
        this.pendingWriteChunks.push(data);
        this.pendingWriteBytes += data.length;
        if (this.pendingWriteBytes >= TermWriteFlushMaxBytes) {
            this.flushPendingWrites();
            return;
        }
        if (this.pendingWriteFlushTimer != null) {
            return;
        }
        const sinceLastFlush = Date.now() - this.lastWriteFlushTs;
        if (sinceLastFlush >= TermWriteFlushIntervalMs) {
            this.flushPendingWrites();
            return;
        }
        this.pendingWriteFlushTimer = setTimeout(() => {
            this.pendingWriteFlushTimer = null;
            this.flushPendingWrites();
        }, TermWriteFlushIntervalMs - sinceLastFlush);
    }

    flushPendingWrites() {
        if (this.pendingWriteFlushTimer != null) {
            clearTimeout(this.pendingWriteFlushTimer);
            this.pendingWriteFlushTimer = null;
        }
        if (this.pendingWriteChunks.length == 0) {
            return;
        }
        let data: Uint8Array;
        if (this.pendingWriteChunks.length == 1) {
            data = this.pendingWriteChunks[0];
        } else {
            data = new Uint8Array(this.pendingWriteBytes);
            let offset = 0;
            for (const chunk of this.pendingWriteChunks) {
                data.set(chunk, offset);
                offset += chunk.length;
            }
        }
        this.pendingWriteChunks = [];
        this.pendingWriteBytes = 0;
        this.lastWriteFlushTs = Date.now();
        this.doTerminalWrite(data, this.pendingWriteEndOffset);
    }

    // endOffset is where `data` ends in the term file (for a cached snapshot, the offset it was taken at)
    doTerminalWrite(data: string | Uint8Array, endOffset: number, isSnapshot: boolean = false): Promise<void> {
        if (isDev() && this.loaded) {
            const dataStr = data instanceof Uint8Array ? new TextDecoder().decode(data) : data;
            this.recentWrites.push({ idx: this.recentWritesCounter++, ts: Date.now(), data: dataStr });
            if (this.recentWrites.length > 50) {
                this.recentWrites.shift();
            }
        }
        let resolve: () => void = null;
        const prtn = new Promise<void>((presolve, _) => {
            resolve = presolve;
        });
        const numBytes = data.length;
        this.pendingParseBytes += numBytes;
        if (this.pendingParseBytes > TermParseHighWaterBytes) {
            this.ptySequencer.pause();
        }
        this.terminal.write(data, () => {
            this.pendingParseBytes -= numBytes;
            if (this.ptySequencer.paused && this.pendingParseBytes <= TermParseLowWaterBytes) {
                this.ptySequencer.resume();
            }
            this.ptyOffset = endOffset;
            if (!isSnapshot) {
                this.dataBytesProcessed += data.length;
            }
            this.lastUpdated = Date.now();
            resolve();
        });
        return prtn;
    }

    async loadInitialTerminalData(): Promise<void> {
        const startTs = Date.now();
        const zoneId = this.getZoneId();
        const { data: cacheData, fileInfo: cacheFile } = await fetchWaveFile(zoneId, TermCacheFileName);
        let ptyOffset = 0;
        let snapshotWritten: Promise<void> = null;
        if (cacheFile != null) {
            ptyOffset = cacheFile.meta["ptyoffset"] ?? 0;
            if (cacheData.byteLength > 0) {
                const curTermSize: TermSize = { rows: this.terminal.rows, cols: this.terminal.cols };
                const fileTermSize: TermSize = cacheFile.meta["termsize"];
                let didResize = false;
                if (
                    fileTermSize != null &&
                    (fileTermSize.rows != curTermSize.rows || fileTermSize.cols != curTermSize.cols)
                ) {
                    console.log("terminal restore size mismatch, temp resize", fileTermSize, curTermSize);
                    this.terminal.resize(fileTermSize.cols, fileTermSize.rows);
                    didResize = true;
                }
                snapshotWritten = this.doTerminalWrite(cacheData, ptyOffset, true);
                if (didResize) {
                    this.terminal.resize(curTermSize.cols, curTermSize.rows);
                }
            }
            // Restore DEC private mode state so xterm.js matches the remote application
            const decModes = cacheFile.meta["decmodes"] as string;
            if (decModes) {
                this.replayDecModes(decModes);
            }
        }
        await snapshotWritten;
        const { data: mainData, size: mainSize } = await this.fetchPtyData(ptyOffset);
        console.log(
            `terminal loaded cachefile:${cacheData?.byteLength ?? 0} main:${mainData?.byteLength ?? 0} bytes, ${Date.now() - startTs}ms`
        );
        await this.doTerminalWrite(mainData ?? "", mainSize);
    }

    async resyncController(reason: string) {
        dlog("resync controller", this.blockId, reason);
        const rtOpts: RuntimeOpts = { termsize: { rows: this.terminal.rows, cols: this.terminal.cols } };
        const blockData = globalStore.get(WOS.getWaveObjectAtom<Block>(WOS.makeORef("block", this.blockId)));
        const connName = blockData?.meta?.connection;
        try {
            await RpcApi.ControllerResyncCommand(TabRpcClient, {
                tabid: this.tabId,
                blockid: this.blockId,
                connname: connName,
                rtopts: rtOpts,
            });
        } catch (e) {
            console.log(`error controller resync (${reason})`, this.blockId, e);
        }
    }

    handleResize() {
        const oldRows = this.terminal.rows;
        const oldCols = this.terminal.cols;
        this.fitAddon.fit();
        if (oldRows !== this.terminal.rows || oldCols !== this.terminal.cols) {
            const termSize: TermSize = { rows: this.terminal.rows, cols: this.terminal.cols };
            console.log(
                "[termwrap] resize",
                `${oldRows}x${oldCols}`,
                "->",
                `${this.terminal.rows}x${this.terminal.cols}`
            );
            RpcApi.ControllerInputCommand(TabRpcClient, { blockid: this.blockId, termsize: termSize });
        }
        dlog("resize", `${this.terminal.rows}x${this.terminal.cols}`, `${oldRows}x${oldCols}`, this.hasResized);
        if (!this.hasResized) {
            this.hasResized = true;
            this.resyncController("initial resize");
        }
    }

    serializeDecModes(): string {
        if (this.activeDecModes.size === 0) {
            return "";
        }
        const modes: number[] = [];
        for (const mode of this.activeDecModes) {
            modes.push(mode);
        }
        modes.sort((a, b) => a - b);
        return modes.join(",");
    }

    replayDecModes(decModesStr: string): void {
        if (!decModesStr) {
            return;
        }
        const modes = decModesStr
            .split(",")
            .map((s) => parseInt(s, 10))
            .filter((n) => !isNaN(n) && SafeReplayDecModes.has(n));
        if (modes.length === 0) {
            return;
        }
        let seq = "";
        for (const mode of modes) {
            seq += `\x1b[?${mode}h`;
        }
        console.log("[termwrap] replaying DEC private modes", modes);
        this.terminal.write(seq);
    }

    processAndCacheData() {
        if (this.dataBytesProcessed < MinDataProcessedForCache) {
            return;
        }
        const serializedOutput = this.serializeAddon.serialize();
        const termSize: TermSize = { rows: this.terminal.rows, cols: this.terminal.cols };
        const decModes = this.serializeDecModes();
        console.log(
            "idle timeout term",
            this.dataBytesProcessed,
            serializedOutput.length,
            termSize,
            "decmodes:",
            decModes
        );
        fireAndForget(() =>
            services.BlockService.SaveTerminalState(
                this.blockId,
                serializedOutput,
                "full",
                this.ptyOffset,
                termSize,
                decModes
            )
        );
        this.dataBytesProcessed = 0;
    }

    runProcessIdleTimeout() {
        setTimeout(() => {
            window.requestIdleCallback(() => {
                this.processAndCacheData();
                this.runProcessIdleTimeout();
            });
        }, 5000);
    }

    async pasteHandler(e?: ClipboardEvent): Promise<void> {
        this.pasteActive = true;
        e?.preventDefault();
        e?.stopPropagation();

        try {
            const clipboardData = await extractAllClipboardData(e);
            // On a remote terminal the temp file must live on the remote host so
            // the shell running there can read it; local terminals write locally.
            const connName = globalStore.get(getBlockMetaKeyAtom(this.blockId, "connection"));
            const remote = isSshConnName(connName);
            let firstImage = true;
            for (const data of clipboardData) {
                if (data.image && SupportsImageInput) {
                    if (!firstImage) {
                        await new Promise((r) => setTimeout(r, 150));
                    }
                    const tempPath = remote
                        ? await createRemoteTempFileFromBlob(data.image, connName)
                        : await createTempFileFromBlob(data.image);
                    this.terminal.paste(tempPath + " ");
                    firstImage = false;
                }
                if (data.text) {
                    this.terminal.paste(data.text);
                }
            }
        } catch (err) {
            console.error("Paste error:", err);
        } finally {
            setTimeout(() => {
                this.pasteActive = false;
            }, 30);
        }
    }

    getScrollbackContent(): string {
        if (!this.terminal) {
            return "";
        }
        const buffer = this.terminal.buffer.active;
        const lines = bufferLinesToText(buffer, 0, buffer.length);
        return lines.join("\n");
    }
}
