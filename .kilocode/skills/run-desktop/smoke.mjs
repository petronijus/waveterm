// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0
//
// Regression smoke suite for the built dev app. Run after every bigger feature:
//
//   task build:backend:quickdev && npm run build:dev     # pick up your changes
//   node .kilocode/skills/run-desktop/smoke.mjs
//
// What it verifies (one app launch, sequential):
//   1. launch        — the built app starts and a renderer window appears
//   2. repaint-guard — the on-screen tab has background throttling enabled, so Chromium
//                      records its hidden state and repaints after an OS-level unmap
//                      (runs first: a tab that has been backgrounded once reads true
//                      regardless, so a later check would not catch the regression)
//      changelog     — the pj.N badge opens the changelog modal, rendered from the cached
//                      GitHub release notes, images and video attachments included (a seeded
//                      cache and a local asset keep the check offline)
//      alias         — a term:aliases word typed into a terminal expands on its way to the pty
//   3. osc8-link     — an OSC 8 hyperlink opens through Wave's own openLink on modifier-click
//                      (and stays put on a bare click); hover reports the real target
//   4. badge         — a running command gets its backend-driven spinner badge in the tab bar
//      spinner-stepped — every spinner on screen animates in steps; a smooth one would keep the
//                      compositor drawing the whole window at the display's refresh rate
//   5. throttle      — a tab flooding terminal output stops burning CPU once its tab
//                      goes to the background (macOS only; needs `top`)
//   6. webview-throttle — a webview guest process stops its rAF loop once its tab goes
//                      to the background (guests don't inherit the embedder's throttling)
//   7. undo-close-tab — a closed tab is restorable from the tab trash (Cmd+Shift+T), back
//                      at the index it was closed from
//      tab-menu       — right-clicking a tab opens one menu and its Duplicate Tab works, even
//                      with a URL in the clipboard
//      term-output-gap — a terminal shows every line exactly once although its websocket drops
//                      and its tab reloads in the middle of the output
//      tab-evict-guard — dropping cached tabs (Clear Tab Cache, the same path idle and
//                      over-capacity eviction take) frees a clean background tab but keeps one
//                      holding an unsaved editor buffer, with the edit intact
//      webgl-hidden-release — a background tab's terminals drop to the DOM renderer after
//                      the 60 s grace period (freeing their GPU memory) and get WebGL back on show
//   8. notify-skip   — command-done is suppressed while the window is focused
//   9. notify-fire   — command-done queues and fires once the app is hidden (app.hide,
//                      no OS-focus races; macOS only)
//
// Notes:
//   - Runs in a throwaway sandbox (WAVETERM_DATA_HOME/WAVETERM_CONFIG_HOME under a
//     mkdtemp dir, removed afterwards): every run starts from a fresh workspace, so
//     no state accumulates between runs and the user's waveterm-dev dirs are never
//     touched. The fresh install means the onboarding modal appears — the suite
//     clicks through it.
//   - Exit code 0 = all pass / skipped, 1 = any failure.

import { execSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";

const SKILL_DIR = path.dirname(fileURLToPath(import.meta.url));
const APP_DIR = path.resolve(SKILL_DIR, "../../..");
const require = createRequire(path.join(SKILL_DIR, "package.json"));
const { _electron: electron } = require("playwright-core");

const IsMac = process.platform === "darwin";
const electronBin = IsMac
    ? path.join(APP_DIR, "node_modules/electron/dist/Electron.app/Contents/MacOS/Electron")
    : path.join(APP_DIR, "node_modules/electron/dist/electron");
const SandboxDir = fs.mkdtempSync(path.join(os.tmpdir(), "wave-smoke-"));
const SandboxDataDir = path.join(SandboxDir, "data");
const SandboxConfigDir = path.join(SandboxDir, "config");
const DevLogPath = path.join(SandboxDataDir, "waveapp.log");
const DevSettingsPath = path.join(SandboxConfigDir, "settings.json");
const EvictScratchFile = path.join(SandboxDir, "evict-scratch.txt");

const results = [];
function report(name, ok, detail) {
    results.push({ name, ok, detail });
    console.log(`${ok === null ? "SKIP" : ok ? "PASS" : "FAIL"}  ${name}${detail ? ` — ${detail}` : ""}`);
}

function sleep(ms) {
    return new Promise((r) => setTimeout(r, ms));
}

// --- log watching (the main process logs [term-notify] decisions to waveapp.log)
let logOffset = 0;
function logTail() {
    try {
        const buf = fs.readFileSync(DevLogPath, "utf8");
        return buf.slice(logOffset);
    } catch {
        return "";
    }
}
function markLog() {
    try {
        logOffset = fs.statSync(DevLogPath).size;
    } catch {
        logOffset = 0;
    }
}
async function waitForLog(re, timeoutMs) {
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
        const m = logTail().match(re);
        if (m) {
            return m;
        }
        await sleep(500);
    }
    return null;
}

// --- instantaneous CPU of this app's renderer processes (macOS top; second sample)
function rendererCpuSum() {
    const out = execSync(`top -l 2 -s 2 -stats pid,cpu,command 2>/dev/null | grep "Electron Hel" || true`, {
        encoding: "utf8",
    });
    const lines = out.trim().split("\n").filter(Boolean);
    const second = lines.slice(Math.floor(lines.length / 2));
    let sum = 0;
    for (const l of second) {
        const cpu = parseFloat(l.trim().split(/\s+/)[1]);
        if (!Number.isNaN(cpu)) {
            sum += cpu;
        }
    }
    return { sum, detail: second.map((s) => s.trim()).join(" | ") };
}

// --- sandbox settings (fresh dirs each run; the whole sandbox is removed at the end)
function prepareSettings() {
    fs.mkdirSync(SandboxDataDir, { recursive: true });
    fs.mkdirSync(SandboxConfigDir, { recursive: true });
    fs.writeFileSync(
        DevSettingsPath,
        JSON.stringify(
            {
                "notify:commanddone": true,
                "notify:commanddonethresholdms": 1500,
                // osc8-link clicks a real hyperlink; opening internally keeps it in a web
                // block instead of spawning the test machine's browser.
                "web:openlinksinternally": true,
                // the alias check types this trigger word into a real shell
                "term:aliases": { wvsmoke: "echo alias-expanded" },
            },
            null,
            2
        )
    );
    // tab-evict-guard opens this file in an editing preview to get an unsaved buffer
    fs.writeFileSync(EvictScratchFile, "original line\n");
    fs.writeFileSync(
        path.join(SandboxConfigDir, "widgets.json"),
        JSON.stringify({
            "widget@smokeedit": {
                "display:order": 99,
                icon: "pen",
                label: "smokeedit",
                blockdef: { meta: { view: "preview", file: EvictScratchFile, edit: true } },
            },
        })
    );
}

// --- page helpers
async function clickWidget(page, label) {
    return page.evaluate((t) => {
        const leaf = [...document.querySelectorAll("*")].find(
            (e) => e.childElementCount === 0 && (e.textContent || "").trim() === t
        );
        if (!leaf) {
            return "NOT_FOUND";
        }
        (leaf.closest("[class*='cursor-pointer']") || leaf).click();
        return "OK";
    }, label);
}

async function runTerminalCommand(page, cmd) {
    // Another block (a webview, an earlier flooding terminal) can hold keyboard
    // focus — diff the block ids around the widget click and focus the NEW block's
    // xterm textarea explicitly, so the typed command deterministically lands in
    // the fresh terminal.
    const blocksBefore = await page.evaluate(() =>
        [...document.querySelectorAll("[data-blockid]")].map((e) => e.getAttribute("data-blockid"))
    );
    const w = await clickWidget(page, "terminal");
    if (w !== "OK") {
        throw new Error("widget terminal not found");
    }
    await sleep(3000);
    await page.evaluate((prev) => {
        const fresh = [...document.querySelectorAll("[data-blockid]")].find(
            (e) => !prev.includes(e.getAttribute("data-blockid")) && e.querySelector(".xterm-helper-textarea")
        );
        fresh?.querySelector(".xterm-helper-textarea")?.focus();
    }, blocksBefore);
    await page.keyboard.type(cmd, { delay: 30 });
    await page.keyboard.press("Enter");
}

// ---------------------------------------------------------------------------
if (!fs.existsSync(path.join(APP_DIR, "dist/frontend/index.html"))) {
    console.error("dist/ missing — build first: task build:backend:quickdev && npm run build:dev");
    process.exit(1);
}
prepareSettings();
markLog();

// The webview-throttle check needs a page running a rAF loop. A data: URL gets
// rewritten to a web search by the webview's URL handling, so serve the page from
// a throwaway localhost server instead — self-contained, no network needed.
const OnePixelGif = Buffer.from("R0lGODlhAQABAIAAAP///wAAACH5BAEAAAAALAAAAAABAAEAAAICRAEAOw==", "base64");
const rafServer = http.createServer((req, res) => {
    // the changelog check embeds an image from here — a real byte stream, still no network
    if (req.url.endsWith(".gif")) {
        res.writeHead(200, { "content-type": "image/gif" });
        res.end(OnePixelGif);
        return;
    }
    res.writeHead(200, { "content-type": "text/html" });
    res.end(
        "<body style='background:#222;margin:0'><div id='c' style='font:64px monospace;color:#0f0;padding:40px'></div>" +
            "<script>window.__raf=0;(function l(){window.__raf++;document.getElementById('c').textContent=window.__raf;requestAnimationFrame(l)})()</script>"
    );
});
await new Promise((r) => rafServer.listen(0, "127.0.0.1", r));
const rafUrl = `http://127.0.0.1:${rafServer.address().port}/`;

let app = null;
let failedHard = false;
try {
    app = await electron.launch({
        executablePath: electronBin,
        args: IsMac ? [APP_DIR] : ["--no-sandbox", APP_DIR],
        cwd: APP_DIR,
        env: {
            ...process.env,
            WAVETERM_DATA_HOME: SandboxDataDir,
            WAVETERM_CONFIG_HOME: SandboxConfigDir,
            WAVETERM_NOCONFIRMQUIT: "1",
            WAVETERM_ENVFILE: path.join(APP_DIR, ".env"),
            WCLOUD_PING_ENDPOINT: "https://ping-dev.waveterm.dev/central",
            WCLOUD_ENDPOINT: "https://api-dev.waveterm.dev/central",
            WCLOUD_WS_ENDPOINT: "wss://wsapi-dev.waveterm.dev/",
        },
        timeout: 60_000,
    });

    let page = null;
    const deadline = Date.now() + 40_000;
    while (Date.now() < deadline) {
        page = app.windows().find((w) => w.url().includes("index.html")) ?? null;
        if (page) {
            try {
                await page.waitForLoadState("domcontentloaded", { timeout: 2_000 });
                break;
            } catch {
                /* keep waiting */
            }
        }
        await sleep(500);
    }
    if (!page) {
        throw new Error("no renderer window within 40s");
    }
    // Background mode (default): don't disturb the user — the app becomes a macOS
    // "accessory" app (no dock icon, no cmd-tab, focus returns to the user's app)
    // parked in a small corner window. It keeps rendering there, which the visible-
    // baseline measurements need — app.hide() would zero them. The focus-dependent
    // notify-skip check needs SMOKE_FOREGROUND=1.
    const Background = process.env.SMOKE_FOREGROUND !== "1";
    if (Background) {
        const parked = await app
            .evaluate(({ app: eApp, BaseWindow, screen }) => {
                if (process.platform === "darwin") {
                    eApp.dock?.hide();
                    eApp.setActivationPolicy?.("accessory");
                }
                const wa = screen.getPrimaryDisplay().workArea;
                // Wave windows are BaseWindow, not BrowserWindow — BrowserWindow.getAllWindows()
                // returns nothing here, so this silently parked no window at all.
                const wins = BaseWindow.getAllWindows();
                for (const w of wins) {
                    w.setBounds({ x: wa.x + wa.width - 810, y: wa.y + wa.height - 610, width: 800, height: 600 });
                    w.blur();
                }
                return wins.length;
            })
            .catch((e) => `error: ${e.message}`);
        if (typeof parked !== "number" || parked === 0) {
            console.log(`WARN  background mode parked no window (${parked}) — the app may steal focus`);
        }
    }
    await sleep(6000);
    report("launch", true, `${app.windows().length} window(s)${Background ? " [background mode]" : ""}`);

    // Fresh sandbox install → the onboarding modal is up. Click through its pages
    // ("Continue" accepts the TOS, "Maybe Later" skips the GitHub-star page).
    for (let i = 0; i < 8; i++) {
        const clicked = await page.evaluate(() => {
            const labels = ["Continue", "Maybe Later", "Get Started", "Done"];
            const btns = [...document.querySelectorAll("button")];
            for (const label of labels) {
                const b = btns.find((el) => (el.textContent || "").trim() === label);
                if (b) {
                    b.click();
                    return label;
                }
            }
            // The feature tour opens behind the onboarding modal and Escape does not close
            // it (onboarding leaves global keybindings off). Its backdrop covers the whole
            // app, so any check driving real mouse input hits the backdrop instead.
            const skip = btns.find((el) => (el.textContent || "").trim().startsWith("Skip Feature Tour"));
            if (skip) {
                skip.click();
                return "Skip Feature Tour";
            }
            return null;
        });
        if (!clicked) {
            break;
        }
        await sleep(1500);
    }

    // 2. repaint-guard: the on-screen tab must have background throttling *enabled*
    // (Electron's disable_hidden cleared). While it stays disabled, Chromium never
    // records the widget's hidden state when the OS unmaps the window (minimize,
    // workspace switch, screen blank/lock), WasShown() then early-returns without
    // asking the renderer for a frame, and the tab sits at its #222222 background
    // color until a tab switch changes its bounds. A screenshot cannot catch this —
    // Playwright captures the renderer, not the browser compositor — so assert the
    // invariant instead, plus a hide/show round trip that must leave the view visible.
    //
    // This has to run BEFORE any tab switch: positionTabOffScreen enables throttling
    // on its way to the background, so a tab that has already been backgrounded once
    // reads true either way and the check would pass against the unfixed code too.
    {
        // Wave windows are BaseWindow + WebContentsView, not BrowserWindow, so
        // BrowserWindow.getAllWindows() comes back empty.
        const readState = () =>
            app.evaluate(({ BaseWindow }) => {
                const win = BaseWindow.getAllWindows().find((w) => w.contentView?.children?.length > 0);
                if (!win) {
                    return { err: "no window" };
                }
                const onScreen = win.contentView.children.find((v) => {
                    const b = v.getBounds();
                    return b.x === 0 && b.y === 0 && b.width > 0;
                });
                if (!onScreen) {
                    return { err: "no on-screen tab view" };
                }
                return {
                    throttling: onScreen.webContents?.getBackgroundThrottling(),
                    visible: onScreen.getVisible(),
                };
            });
        const before = await readState().catch((e) => ({ err: e.message }));
        if (before.err) {
            report("repaint-guard", false, before.err);
        } else if (Background) {
            report(
                "repaint-guard",
                before.throttling === true,
                `throttling=${before.throttling} visible=${before.visible} (hide/show round trip needs SMOKE_FOREGROUND=1)`
            );
        } else {
            await app.evaluate(({ BaseWindow }) => {
                const win = BaseWindow.getAllWindows().find((w) => w.contentView?.children?.length > 0);
                win?.hide();
                win?.show();
            });
            await sleep(1000);
            const after = await readState().catch((e) => ({ err: e.message }));
            const ok = before.throttling === true && !after.err && after.visible === true;
            report(
                "repaint-guard",
                ok,
                after.err ??
                    `throttling=${before.throttling}, after hide/show: visible=${after.visible} throttling=${after.throttling}`
            );
        }
    }

    // changelog: the pj.N badge opens the changelog modal. Its entries come from the
    // GitHub releases API through the main process, so the sandbox gets a seeded cache
    // file that is still fresh — what is asserted is the IPC + render path, never
    // GitHub's uptime or this machine's network.
    {
        const appVersion = JSON.parse(fs.readFileSync(path.join(APP_DIR, "package.json"), "utf8")).version;
        fs.writeFileSync(
            path.join(SandboxDataDir, "changelog-cache.json"),
            JSON.stringify({
                etag: "",
                fetchedat: Date.now(),
                entries: [
                    {
                        tag: `v${appVersion}`,
                        name: `Wave (pj) ${appVersion}`,
                        publishedat: "2026-09-16T07:41:25Z",
                        body: `### Smoke fixture\nThe entry for the running build.\n\n![shot](${rafUrl}shot.gif)\n\n<video src="${rafUrl}clip.mp4" controls></video>`,
                        url: "https://example.invalid/latest",
                        prerelease: false,
                    },
                    {
                        tag: "v0.0.1-pj.1",
                        name: "v0.0.1-pj.1 — the older one",
                        publishedat: "2026-01-02T00:00:00Z",
                        body: "An older entry, collapsed until clicked.",
                        url: "https://example.invalid/older",
                        prerelease: false,
                    },
                ],
            })
        );
        const badgeClicked = await page.evaluate(() => {
            const badge = [...document.querySelectorAll("div")].find(
                (d) => d.childElementCount === 0 && /^(pj\.\d+|v\d+\.)/.test((d.textContent || "").trim())
            );
            badge?.click();
            return !!badge;
        });
        if (!badgeClicked) {
            report("changelog", false, "version badge not found in the tab bar");
        } else {
            await sleep(1500);
            const readModal = () =>
                page.evaluate(() => {
                    const modal = [...document.querySelectorAll(".modal")].find((m) =>
                        (m.textContent || "").includes("What's New")
                    );
                    if (!modal) {
                        return { open: false };
                    }
                    const rows = [...modal.querySelectorAll("button[aria-expanded]")].map((b) => ({
                        label: b.innerText.trim().replace(/\s+/g, " "),
                        expanded: b.getAttribute("aria-expanded") === "true",
                    }));
                    const img = modal.querySelector("img");
                    const video = modal.querySelector("video");
                    return {
                        open: true,
                        rows,
                        text: modal.innerText,
                        media: {
                            imgLoaded: !!img && img.naturalWidth > 0,
                            videoEl: !!video && video.controls && !!video.getAttribute("src"),
                        },
                    };
                });
            const state = await readModal();
            const rowsOk = state.open && state.rows.length === 2 && state.rows[0].expanded && !state.rows[1].expanded;
            const currentOk = state.open && state.text.includes("current") && state.text.includes("Smoke fixture");
            // release notes carry screenshots, GIFs and video attachments — the sanitizer has to
            // let both through, and a remote src has to render without a resolver
            const mediaOk = state.open && state.media.imgLoaded && state.media.videoEl;
            await page.evaluate(() => {
                const modal = [...document.querySelectorAll(".modal")].find((m) =>
                    (m.textContent || "").includes("What's New")
                );
                const older = [...(modal?.querySelectorAll("button[aria-expanded]") ?? [])].find((b) =>
                    b.innerText.includes("pj.1")
                );
                older?.click();
            });
            await sleep(600);
            const afterToggle = await readModal();
            const toggleOk = afterToggle.open && afterToggle.text.includes("An older entry");
            await page.evaluate(() => {
                const modal = [...document.querySelectorAll(".modal")].find((m) =>
                    (m.textContent || "").includes("What's New")
                );
                modal?.querySelector(".modal-close-btn")?.click();
            });
            await sleep(600);
            const closed = !(await readModal()).open;
            report(
                "changelog",
                rowsOk && currentOk && toggleOk && mediaOk && closed,
                state.open
                    ? `rows=${state.rows.length} current=${currentOk} media=${mediaOk} expand=${toggleOk} closed=${closed}`
                    : "changelog modal did not open"
            );
        }
    }

    // copy-unwrap: write a URL hard-wrapped at the terminal width straight into an
    // existing terminal's xterm buffer (real newlines, the way Claude Code / tmux re-wrap
    // output — no shell involved, so the check is independent of $COLUMNS and of how
    // narrow the block happens to be), select both rows programmatically via the dev-only
    // __termwraps registry (the WebGL renderer leaves no DOM text to drag over), and
    // verify the copy pipeline joins them back into one unbroken URL. Asserts on
    // TermWrap.getCopyText() — the same code path every copy route uses; the actual
    // navigator.clipboard write needs document focus, which a background-mode window
    // doesn't have, so the clipboard itself is only reported as detail.
    //
    // The shell is still starting when the onboarding modal closes; its init sequence
    // (clear + prompt) would wipe anything written before it lands, so wait for the
    // prompt to show up in the buffer before writing.
    {
        const promptReady = await (async () => {
            const end = Date.now() + 20_000;
            while (Date.now() < end) {
                const ready = await page.evaluate(() => {
                    const tw = window.__termwraps ? [...window.__termwraps.values()][0] : null;
                    const term = tw?.terminal;
                    if (!term || term.cols <= 0) {
                        return false;
                    }
                    const buf = term.buffer.active;
                    for (let i = 0; i < buf.length; i++) {
                        if ((buf.getLine(i)?.translateToString(true) ?? "") !== "") {
                            return true;
                        }
                    }
                    return false;
                });
                if (ready) {
                    await sleep(1500);
                    return true;
                }
                await sleep(500);
            }
            return false;
        })();
        const sel = await page.evaluate(async (promptReady) => {
            if (!promptReady) {
                return { err: "terminal never printed a prompt within 20s" };
            }
            const wraps = window.__termwraps;
            if (!wraps || !wraps.size) {
                return { err: "no __termwraps registry (dev hook missing?)" };
            }
            const tw = [...wraps.values()][0];
            const term = tw.terminal;
            const cols = term.cols;
            const total = cols + 10;
            const url = ("https://example.com/SMOKEJOIN" + "x".repeat(total)).slice(0, total);
            const line1 = url.slice(0, cols);
            const line2 = url.slice(cols);
            await new Promise((r) => term.write(`\r\n${line1}\r\n${line2}\r\n`, r));
            const buf = term.buffer.active;
            let row = -1;
            for (let i = buf.length - 1; i >= 0; i--) {
                if ((buf.getLine(i)?.translateToString(true) ?? "") === line1) {
                    row = i;
                    break;
                }
            }
            if (row < 0) {
                return { err: "written line not found in terminal buffer" };
            }
            term.selectLines(row, row + 1);
            return { cols, url, copyText: tw.getCopyText() };
        }, promptReady);
        if (sel.err) {
            report("copy-unwrap", false, sel.err);
        } else {
            const ok = sel.copyText === sel.url;
            await sleep(500);
            const clip = await app.evaluate(({ clipboard }) => clipboard.readText()).catch(() => "");
            const clipJoined = clip.includes(sel.url);
            report(
                "copy-unwrap",
                ok,
                ok
                    ? `URL rejoined across the hard wrap (cols=${sel.cols}, copy-on-select clipboard ${clipJoined ? "matches too" : "not asserted — window unfocused"})`
                    : `copy text still broken: ${JSON.stringify(sel.copyText.slice(0, 120))} (cols=${sel.cols})`
            );
        }
    }

    // alias: a word from term:aliases typed into a terminal is replaced on its way to the pty
    // (erase the alias, paste the expansion, keep the space). Driven with real keystrokes into
    // a fresh terminal — the block copy-unwrap used has text written straight into its buffer,
    // which the shell's line editor knows nothing about. What is asserted is the echoed line,
    // so the shell has to have printed its prompt first.
    {
        const blocksBefore = await page.evaluate(() =>
            [...document.querySelectorAll("[data-blockid]")].map((e) => e.getAttribute("data-blockid"))
        );
        const widget = await clickWidget(page, "terminal");
        if (widget !== "OK") {
            report("alias", false, "widget terminal not found");
        } else {
            await sleep(2000);
            const blockId = await page.evaluate((prev) => {
                const fresh = [...document.querySelectorAll("[data-blockid]")].find(
                    (e) => !prev.includes(e.getAttribute("data-blockid")) && e.querySelector(".xterm-helper-textarea")
                );
                fresh?.querySelector(".xterm-helper-textarea")?.focus();
                return fresh?.getAttribute("data-blockid") ?? null;
            }, blocksBefore);
            // blocks in this tab are narrow, so the echoed line wraps — read the cursor row
            // together with the rows it wrapped from, the way the input line actually reads
            const cursorLine = (id) =>
                page.evaluate((id) => {
                    const tw = [...(window.__termwraps?.values() ?? [])].find((w) => w.blockId === id);
                    const term = tw?.terminal;
                    if (!term) {
                        return null;
                    }
                    const buf = term.buffer.active;
                    let row = buf.baseY + buf.cursorY;
                    let text = "";
                    for (let i = 0; i < 8 && row >= 0; i++) {
                        const line = buf.getLine(row);
                        if (!line) {
                            break;
                        }
                        text = line.translateToString(true) + text;
                        if (!line.isWrapped) {
                            break;
                        }
                        row--;
                    }
                    return text;
                }, id);
            let prompt = null;
            for (let i = 0; blockId && i < 40; i++) {
                prompt = await cursorLine(blockId);
                if (prompt) {
                    break;
                }
                await sleep(500);
            }
            if (!blockId) {
                report("alias", false, "fresh terminal block never appeared");
            } else if (!prompt) {
                report("alias", false, "fresh terminal never printed a prompt within 20s");
            } else {
                await page.keyboard.type("wvsmoke", { delay: 40 });
                await sleep(400);
                await page.keyboard.type(" ", { delay: 40 });
                await sleep(1200);
                const line = await cursorLine(blockId);
                // leave the shell on an empty line whatever happened, so nothing is left
                // half-typed at a prompt for the checks that follow
                await page.keyboard.press("Control+c");
                await sleep(500);
                const ok = line != null && line.includes("echo alias-expanded") && !line.includes("wvsmoke");
                // close this terminal again: every block left behind shrinks the ones the later
                // checks work in, and the badge check needs a usable terminal
                await page.evaluate((id) => {
                    document.querySelector(`[data-blockid="${id}"] .block-frame-default-close`)?.click();
                }, blockId);
                await sleep(1000);
                report("alias", ok, `line reads ${JSON.stringify((line ?? "").slice(-60))}`);
            }
        }
    }

    // osc8-link: an OSC 8 hyperlink must open through Wave's own openLink — xterm's built-in
    // handler calls window.open() with no URL, which the window-open policy denies, so the
    // click used to do nothing. Terminal output is untrusted and the link text can hide any
    // target, so it opens on the platform's modifier-click only; a bare click must not
    // navigate. Driven with real mouse input at the link's cell: the link lives in the
    // renderer's terminal cells, not in an anchor element there is a selector for.
    {
        const linkUrl = "https://example.com/SMOKE-OSC8";
        // web:openlinksinternally keeps the click in a web block, but if that setting ever
        // stops applying the link would open in the user's own browser — neuter the main
        // process's escape hatch and assert it stayed unused.
        await app.evaluate(({ shell }) => {
            globalThis.__smokeOpenedExternal = [];
            shell.openExternal = async (u) => {
                globalThis.__smokeOpenedExternal.push(u);
            };
        });
        const geom = await page.evaluate(async (url) => {
            const wraps = window.__termwraps;
            if (!wraps || !wraps.size) {
                return { err: "no __termwraps registry (dev hook missing?)" };
            }
            const tw = [...wraps.values()][0];
            const term = tw.terminal;
            const label = "SMOKE-OSC8-LINK";
            await new Promise((r) => term.write(`\r\n\x1b]8;;${url}\x1b\\${label}\x1b]8;;\x1b\\\r\n`, r));
            const buf = term.buffer.active;
            let row = -1;
            for (let i = buf.length - 1; i >= 0; i--) {
                if ((buf.getLine(i)?.translateToString(true) ?? "").includes(label)) {
                    row = i;
                    break;
                }
            }
            if (row < 0) {
                return { err: "OSC 8 line not found in terminal buffer" };
            }
            const col = (buf.getLine(row)?.translateToString(true) ?? "").indexOf(label) + Math.floor(label.length / 2);
            const screen = term.element?.querySelector(".xterm-screen");
            if (!screen) {
                return { err: "no .xterm-screen element" };
            }
            const rect = screen.getBoundingClientRect();
            return {
                x: rect.left + (col + 0.5) * (rect.width / term.cols),
                y: rect.top + (row - buf.viewportY + 0.5) * (rect.height / term.rows),
                blocks: document.querySelectorAll("[data-blockid]").length,
            };
        }, linkUrl);
        if (geom.err) {
            report("osc8-link", false, geom.err);
        } else {
            await page.mouse.move(geom.x, geom.y);
            await sleep(400);
            const hovered = await page.evaluate(() => [...window.__termwraps.values()][0].hoveredLinkUri ?? null);
            await page.mouse.click(geom.x, geom.y);
            await sleep(1200);
            const afterPlain = await page.evaluate(() => document.querySelectorAll("[data-blockid]").length);
            // page.mouse.click takes no modifiers (that is locator.click) — hold the key down
            // around the click, or the event arrives with ctrlKey/metaKey false.
            const modifier = IsMac ? "Meta" : "Control";
            await page.keyboard.down(modifier);
            await page.mouse.click(geom.x, geom.y);
            await page.keyboard.up(modifier);
            await sleep(2500);
            const opened = await page.evaluate(() =>
                [...document.querySelectorAll("input.url-input")].map((i) => i.value || "")
            );
            const external = await app.evaluate(() => globalThis.__smokeOpenedExternal);
            const hoverOk = hovered === linkUrl;
            const plainOk = afterPlain === geom.blocks && external.length === 0;
            const openedOk = opened.some((v) => v.includes("SMOKE-OSC8"));
            report(
                "osc8-link",
                hoverOk && plainOk && openedOk,
                [
                    `hover ${hoverOk ? "reported the target" : `reported ${JSON.stringify(hovered)}`}`,
                    `bare click ${plainOk ? "opened nothing" : `changed the block count ${geom.blocks}\u2192${afterPlain}`}`,
                    `${IsMac ? "Cmd" : "Ctrl"}-click ${openedOk ? "opened the link in a web block" : `opened no block for it (url inputs: ${JSON.stringify(opened)})`}`,
                ].join(", ")
            );
        }
    }

    // 3. badge: flood a fresh terminal, expect a spinner badge on a tab in the tab bar
    await runTerminalCommand(page, "while true; do date; done");
    const badge = await (async () => {
        const end = Date.now() + 15_000;
        while (Date.now() < end) {
            const found = await page.evaluate(
                () => document.querySelector(".tab-bar [data-tab-id] i[class*='fa-spin']") != null
            );
            if (found) {
                return true;
            }
            await sleep(1000);
        }
        return false;
    })();
    report("badge", badge, badge ? "spinner badge visible in tab bar" : "no spinner badge within 15s");

    // One smoothly rotating spinner is enough to make Chromium composite the whole window on
    // every vsync. The working badge shows up in the block header as well as in the tab bar.
    if (badge) {
        const timings = await page.evaluate(() =>
            [...document.querySelectorAll(".fa-spin")].map((e) => ({
                inBlock: e.closest("[data-blockid]") != null,
                timing: getComputedStyle(e).animationTimingFunction,
            }))
        );
        const smooth = timings.filter((t) => !t.timing.startsWith("steps("));
        report(
            "spinner-stepped",
            smooth.length === 0 && timings.some((t) => t.inBlock),
            `${timings.length} spinner(s), ${timings.filter((t) => t.inBlock).length} in blocks, ${smooth.length} smooth`
        );
    }

    // webview guest setup (current tab, still visible): open a web block and point its
    // webview at a self-contained rAF counter page, so step 4 can verify the guest
    // process actually throttles when the tab goes to the background.
    let wvReady = false;
    {
        const w = await clickWidget(page, "web");
        if (w !== "OK") {
            report("webview-throttle", false, "web widget not found");
        } else {
            await sleep(6000);
            const nav = await page.evaluate(async (url) => {
                // The starter layout (or leftovers) can contain other webviews — load
                // the counter page into the newest one; measurements select by URL.
                const wvs = [...document.querySelectorAll("webview")];
                if (!wvs.length) {
                    return "NO_WEBVIEW";
                }
                const wv = wvs[wvs.length - 1];
                let lastErr = null;
                for (let i = 0; i < 3; i++) {
                    try {
                        await wv.loadURL(url);
                        return "OK";
                    } catch (e) {
                        lastErr = String(e?.message ?? e);
                        await new Promise((r) => setTimeout(r, 2000));
                    }
                }
                return `LOAD_FAILED: ${lastErr}`;
            }, rafUrl);
            wvReady = nav === "OK";
            if (!wvReady) {
                report("webview-throttle", false, `setup: ${nav}`);
            }
        }
    }
    function readGuestRaf() {
        return page.evaluate((url) => {
            const wv = [...document.querySelectorAll("webview")].find((w) => {
                try {
                    return w.getURL() === url;
                } catch {
                    return false;
                }
            });
            if (!wv) {
                throw new Error("raf webview not found");
            }
            return wv.executeJavaScript("window.__raf");
        }, rafUrl);
    }
    async function guestRafRate(sampleMs) {
        try {
            const a = await readGuestRaf();
            await sleep(sampleMs);
            const b = await readGuestRaf();
            return ((b - a) * 1000) / sampleMs;
        } catch {
            return -1;
        }
    }
    const visRafRate = wvReady ? await guestRafRate(2000) : 0;

    // 4./5. background the flooding tab (and the webview) behind a fresh empty tab;
    // on macOS compare renderer CPU, everywhere compare the guest's rAF rate
    await sleep(4000);
    const active = IsMac ? rendererCpuSum() : null;
    const added = await page.evaluate(() => {
        const btn = document.querySelector("button[title='Add Tab']");
        if (!btn) {
            return "NOT_FOUND";
        }
        btn.click();
        return "OK";
    });
    if (added !== "OK") {
        report("throttle", false, "Add Tab button not found");
        if (wvReady) {
            report("webview-throttle", false, "could not background the tab");
        }
    } else {
        await sleep(12_000);
        if (IsMac) {
            const hidden = rendererCpuSum();
            const ok = hidden.sum < Math.max(15, active.sum * 0.5);
            report(
                "throttle",
                ok,
                `renderer CPU sum ${active.sum.toFixed(1)}% active → ${hidden.sum.toFixed(1)}% hidden (${hidden.detail})`
            );
        } else {
            report("throttle", null, "macOS-only (top sampling)");
        }
        if (wvReady) {
            const guestVis = await page
                .evaluate((url) => {
                    const wv = [...document.querySelectorAll("webview")].find((w) => {
                        try {
                            return w.getURL() === url;
                        } catch {
                            return false;
                        }
                    });
                    return wv ? wv.executeJavaScript("document.visibilityState") : "not-found";
                }, rafUrl)
                .catch(() => "unknown");
            const hidRafRate = await guestRafRate(3000);
            const mainState = await app
                .evaluate(({ webContents }, url) => {
                    const guest = webContents.getAllWebContents().find((w) => {
                        try {
                            return w.getType() === "webview" && w.getURL() === url;
                        } catch {
                            return false;
                        }
                    });
                    if (!guest) {
                        return "guest=not-found";
                    }
                    const host = guest.hostWebContents;
                    return `guestThrottling=${guest.getBackgroundThrottling()} embedderThrottling=${host?.getBackgroundThrottling()}`;
                }, rafUrl)
                .catch((e) => `main=? (${e.message})`);
            const embedderState = await page
                .evaluate((url) => {
                    const wv = [...document.querySelectorAll("webview")].find((w) => {
                        try {
                            return w.getURL() === url;
                        } catch {
                            return false;
                        }
                    });
                    return `embedderVis=${document.visibilityState} wvDisplay=${wv ? getComputedStyle(wv).display : "?"}`;
                }, rafUrl)
                .catch(() => "embedder=?");
            const ok = visRafRate > 20 && hidRafRate >= 0 && hidRafRate < 5;
            report(
                "webview-throttle",
                ok,
                `guest rAF ${visRafRate.toFixed(0)}/s visible → ${hidRafRate.toFixed(0)}/s hidden (guest visibilityState=${guestVis}, ${embedderState}, ${mainState})`
            );
        }
    }

    // 5b. webview-resume: switch back to the first tab — the guest must come back to
    // life (parked rAF callbacks release, compositing restores after display:none)
    if (wvReady) {
        const back = await page.evaluate(() => {
            const chip = document.querySelector(".tab-bar [data-tab-id]");
            if (!chip) {
                return "NOT_FOUND";
            }
            chip.click();
            return "OK";
        });
        if (back !== "OK") {
            report("webview-resume", false, "first tab chip not found");
        } else {
            await sleep(3000);
            const resumeRate = await guestRafRate(2000);
            const shotDir = process.env.SCREENSHOT_DIR || "/tmp/shots";
            fs.mkdirSync(shotDir, { recursive: true });
            await page.screenshot({ path: path.join(shotDir, "webview-resume.png") }).catch(() => {});
            report(
                "webview-resume",
                resumeRate > 20,
                `guest rAF ${resumeRate.toFixed(0)}/s after re-show (screenshot: ${shotDir}/webview-resume.png)`
            );
        }
    }

    // 6. undo-close-tab: closing a tab snapshots it into the tab trash, and undo brings it
    // back at the index it was closed from, with its blocks.
    // Two deliberate detours around this harness: the close goes through the tab's own X
    // button, because each tab renders in its own webContents and closing the tab this page
    // is attached to would destroy the page mid-check; and the undo goes through the dev-only
    // window.__undoCloseTab hook rather than Cmd+Shift+T, because the fresh-install sandbox
    // leaves global keybindings disabled (onboarding turns them off) — verified with Cmd+T,
    // which does not open a tab here either.
    {
        const tabIds = () =>
            page.evaluate(() => [
                ...new Set(
                    Array.from(document.querySelectorAll(".tab-bar [data-tab-id]")).map((el) =>
                        el.getAttribute("data-tab-id")
                    )
                ),
            ]);
        const until = async (fn, ms = 10_000) => {
            const end = Date.now() + ms;
            while (Date.now() < end) {
                if (await fn()) {
                    return true;
                }
                await sleep(300);
            }
            return false;
        };
        const closeTabById = (tabId) =>
            page.evaluate((id) => {
                const btn = document.querySelector(`.tab-bar [data-tab-id="${id}"] button.close`);
                if (btn == null) {
                    return false;
                }
                btn.click();
                return true;
            }, tabId);

        const before = await tabIds();
        await page.evaluate(() => window.api.createTab());
        const created = await until(async () => (await tabIds()).length > before.length);
        const afterCreate = await tabIds();
        const tmpId = afterCreate.find((id) => !before.includes(id));
        if (!created || tmpId == null) {
            report(
                "undo-close-tab",
                false,
                `could not create a scratch tab (tabs ${before.length} -> ${afterCreate.length})`
            );
        } else {
            const tmpIdx = afterCreate.indexOf(tmpId);
            const clicked = await closeTabById(tmpId);
            const closed = clicked && (await until(async () => !(await tabIds()).includes(tmpId)));
            const undone = await page
                .evaluate(() => window.__undoCloseTab?.() ?? Promise.resolve(null))
                .catch((e) => `ERR ${e.message}`);
            const restored = await until(async () => (await tabIds()).includes(tmpId));
            const restoredIdx = (await tabIds()).indexOf(tmpId);
            const blockCount = restored
                ? await page.evaluate(() => document.querySelectorAll("[data-blockid]").length)
                : 0;
            const ok = closed && restored && restoredIdx === tmpIdx && undone === tmpId;
            report(
                "undo-close-tab",
                ok,
                ok
                    ? `tab ${tmpId.slice(0, 8)} reopened at index ${restoredIdx} (${blockCount} block(s) rendered)`
                    : `close-button=${clicked} closed=${closed} undo=${undone} restored=${restored} index ${tmpIdx} -> ${restoredIdx}`
            );
            if (restored) {
                await closeTabById(tmpId);
                await until(async () => !(await tabIds()).includes(tmpId));
            }
        }

        // tab-menu: a right-click on a tab must request exactly one native menu. A second one
        // (the app-level menu, which shows up when the clipboard holds a URL) wipes the click
        // handlers of the first, and its items silently do nothing. The native menu cannot be
        // clicked from here, so popup is intercepted and the item's click is invoked instead.
        {
            // The main process sends menu clicks to the active tab, and the check above left
            // another one in front.
            await page.evaluate(() => window.api.setActiveTab(window.globalStore.get(window.globalAtoms.staticTabId)));
            await sleep(2000);
            const beforeDup = await tabIds();
            await page.evaluate(() => {
                navigator.clipboard.readText = async () => "https://example.com/smoke";
            });
            await app.evaluate(({ Menu }) => {
                globalThis.__smokeMenus = [];
                globalThis.__smokePopup = Menu.prototype.popup;
                Menu.prototype.popup = function () {
                    globalThis.__smokeMenus.push(this);
                };
            });
            await page.locator(".tab-bar [data-tab-id]").first().click({ button: "right" });
            await sleep(1000);
            const menuCount = await app.evaluate(({ Menu }) => {
                Menu.prototype.popup = globalThis.__smokePopup;
                const items = globalThis.__smokeMenus.flatMap((m) => m.items);
                items.find((i) => i.label === "Duplicate Tab")?.click();
                return globalThis.__smokeMenus.length;
            });
            await page.evaluate(() => {
                delete navigator.clipboard.readText;
            });
            const duplicated = await until(async () => (await tabIds()).length === beforeDup.length + 1);
            report("tab-menu", menuCount === 1 && duplicated, `menus=${menuCount} duplicated=${duplicated}`);
            const dupId = (await tabIds()).find((id) => !beforeDup.includes(id));
            if (dupId != null) {
                await closeTabById(dupId);
                await until(async () => !(await tabIds()).includes(dupId));
            }
        }

        // term-output-gap: output events published while the websocket is down, or while a tab is
        // loading, never reach the terminal. It has to read them back from the term file, or a
        // full-screen TUI stays garbled until it repaints everything.
        {
            const LineCount = 400;
            const runNumbered = async (tag) => {
                await page.evaluate(() => {
                    const known = (window.__smokeKnownTerms = [...window.__termwraps.keys()]);
                    return known.length;
                });
                await runTerminalCommand(
                    page,
                    `for i in $(seq 1 ${LineCount}); do printf '${tag}%04d\\n' $i; sleep 0.01; done`
                );
                return page.evaluate(
                    () => [...window.__termwraps.keys()].find((id) => !window.__smokeKnownTerms.includes(id)) ?? null
                );
            };
            const readNumbered = (blockId, tag) =>
                page.evaluate(
                    ({ blockId, tag }) => {
                        const buf = window.__termwraps?.get(blockId)?.terminal.buffer.active;
                        const nums = [];
                        for (let i = 0; buf != null && i < buf.length; i++) {
                            const m = buf.getLine(i).translateToString(true).match(new RegExp(`^${tag}(\\d{4})$`));
                            if (m) {
                                nums.push(Number(m[1]));
                            }
                        }
                        return nums;
                    },
                    { blockId, tag }
                );
            const verdict = async (blockId, tag) => {
                await until(async () => (await readNumbered(blockId, tag)).includes(LineCount), 15_000);
                await sleep(1500);
                const nums = await readNumbered(blockId, tag);
                const intact = nums.length === LineCount && nums.every((n, i) => n === i + 1);
                return { intact, detail: `${new Set(nums).size}/${LineCount} lines, ${nums.length} printed` };
            };

            const dropBlock = await runNumbered("drop");
            for (let i = 0; i < 3; i++) {
                await sleep(700);
                await page.evaluate(() => window.globalWS.wsConn.close());
            }
            const drop = await verdict(dropBlock, "drop");

            const loadBlock = await runNumbered("load");
            await sleep(500);
            await page.reload();
            const load = await verdict(loadBlock, "load");
            report("term-output-gap", drop.intact && load.intact, `ws drop: ${drop.detail}; reload: ${load.detail}`);
        }

        // tab-evict-guard: a dirty tab and a clean tab go to the background, then the cache is
        // cleared. `page` is made the active tab first — active tabs are never evicted and the
        // remaining checks still drive it.
        {
            const EvictMarker = "SMOKE-UNSAVED-EDIT";
            const ownTabId = await page.evaluate(() => window.globalStore.get(window.globalAtoms.staticTabId));
            // finds the renderer currently on screen; each tab is its own page
            const onScreenPage = async () => {
                const mark = `evict-${Date.now()}`;
                await app.evaluate(async ({ BaseWindow }, mark) => {
                    const win = BaseWindow.getAllWindows().find((w) => w.contentView?.children?.length > 0);
                    const v = win.contentView.children.find((c) => {
                        const b = c.getBounds();
                        return b.x === 0 && b.y === 0 && b.width > 0 && c.webContents;
                    });
                    await v.webContents.executeJavaScript(`window.__smokeMark = ${JSON.stringify(mark)}`);
                }, mark);
                for (const p of app.windows()) {
                    if ((await p.evaluate(() => window.__smokeMark).catch(() => null)) === mark) {
                        return p;
                    }
                }
                return null;
            };
            const editorText = (p) =>
                p.evaluate(() => document.querySelector(".monaco-editor .view-lines")?.textContent ?? "");

            const beforeIds = await tabIds();
            await page.evaluate(() => window.api.createTab());
            await until(async () => (await tabIds()).length > beforeIds.length);
            const dirtyId = (await tabIds()).find((id) => !beforeIds.includes(id));
            await sleep(1500);
            const dirtyPage = await onScreenPage();
            let typed = "";
            if (dirtyPage != null && (await clickWidget(dirtyPage, "smokeedit")) === "OK") {
                await sleep(4000);
                await dirtyPage.click(".monaco-editor .view-lines", { timeout: 10_000 }).catch(() => {});
                await sleep(300);
                await dirtyPage.keyboard.type(EvictMarker, { delay: 20 });
                await sleep(800);
                typed = await editorText(dirtyPage);
            }
            const midIds = await tabIds();
            await page.evaluate(() => window.api.createTab());
            await until(async () => (await tabIds()).length > midIds.length);
            const cleanId = (await tabIds()).find((id) => !midIds.includes(id));
            await sleep(1500);
            await page.evaluate((id) => window.api.setActiveTab(id), ownTabId);
            await sleep(1500);

            markLog();
            const clicked = await app.evaluate(({ Menu }) => {
                const find = (menu) => {
                    for (const item of menu?.items ?? []) {
                        if (item.label === "Clear Tab Cache") {
                            return item;
                        }
                        const sub = find(item.submenu);
                        if (sub) {
                            return sub;
                        }
                    }
                    return null;
                };
                const item = find(Menu.getApplicationMenu());
                item?.click();
                return item != null;
            });
            const evictedClean = clicked && (await waitForLog(new RegExp(`evicting cached tab ${cleanId} clear`), 10_000));
            const keptDirty = clicked && (await waitForLog(new RegExp(`keeping cached tab .*${dirtyId} clear`), 10_000));
            await page.evaluate((id) => window.api.setActiveTab(id), dirtyId);
            await sleep(1500);
            const backPage = await onScreenPage();
            const survived = backPage != null ? await editorText(backPage) : "";
            const ok =
                typed.includes(EvictMarker) && evictedClean != null && keptDirty != null && survived.includes(EvictMarker);
            report(
                "tab-evict-guard",
                ok,
                ok
                    ? `clean tab ${cleanId.slice(0, 8)} evicted, dirty tab ${dirtyId.slice(0, 8)} kept with its edit`
                    : `typed=${typed.includes(EvictMarker)} menu=${clicked} cleanEvicted=${evictedClean != null} dirtyKept=${keptDirty != null} editSurvived=${survived.includes(EvictMarker)}`
            );
            await page.evaluate((id) => window.api.setActiveTab(id), ownTabId);
            await sleep(1000);
            for (const id of [dirtyId, cleanId]) {
                if (id != null) {
                    await closeTabById(id);
                    await until(async () => !(await tabIds()).includes(id));
                }
            }

            // webgl-hidden-release: a terminal in a background tab gives up its WebGL context
            // after the 60 s grace period and gets it back the moment its tab is shown.
            const glIds = await tabIds();
            await page.evaluate(() => window.api.createTab());
            await until(async () => (await tabIds()).length > glIds.length);
            const glTabId = (await tabIds()).find((id) => !glIds.includes(id));
            await sleep(2500);
            const glPage = await onScreenPage();
            const glRenderers = () =>
                glPage
                    .evaluate(() =>
                        [...(window.__termwraps?.values() ?? [])].map((w) => w.getTermRenderer()).join(",")
                    )
                    .catch(() => "");
            const shownRenderers = glPage != null ? await glRenderers() : "";
            await page.evaluate((id) => window.api.setActiveTab(id), ownTabId);
            let hiddenRenderers = "";
            const released = await until(async () => {
                hiddenRenderers = await glRenderers();
                return /^(dom,?)+$/.test(hiddenRenderers);
            }, 120_000);
            await page.evaluate((id) => window.api.setActiveTab(id), glTabId);
            let reshownRenderers = "";
            const restored = await until(async () => {
                reshownRenderers = await glRenderers();
                return /^(webgl,?)+$/.test(reshownRenderers);
            }, 5_000);
            report(
                "webgl-hidden-release",
                /^(webgl,?)+$/.test(shownRenderers) && released && restored,
                `shown=${shownRenderers} hidden=${hiddenRenderers} reshown=${reshownRenderers}`
            );
            await page.evaluate((id) => window.api.setActiveTab(id), ownTabId);
            await sleep(1000);
            if (glTabId != null) {
                await closeTabById(glTabId);
                await until(async () => !(await tabIds()).includes(glTabId));
            }
        }
    }

    // 7. notify-skip: done while focused → main process logs SKIP. Needs the window
    // to be OS-focused, which means stealing focus from the user — only done with
    // SMOKE_FOREGROUND=1; in background mode the check reports SKIP.
    markLog();
    if (Background) {
        report("notify-skip", null, "background mode (needs focus steal; run with SMOKE_FOREGROUND=1)");
    } else {
        await app.evaluate(({ app: eApp }) => eApp.focus({ steal: true }));
        await sleep(500);
        await runTerminalCommand(page, "sleep 3 && echo SMOKE_SKIP");
        await app.evaluate(({ app: eApp }) => eApp.focus({ steal: true }));
        const skip = await waitForLog(/\[term-notify\] done blk=\w+ SKIP \(window focused\)/, 20_000);
        if (skip != null) {
            report("notify-skip", true, skip[0].trim());
        } else {
            // On a desktop where the user is actively working, the app cannot hold OS
            // focus, the done event QUEUEs instead of SKIPping, and the check cannot
            // assert anything — report SKIP (not FAIL) in that case.
            const focused = await app
                .evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().some((w) => w.isFocused()))
                .catch(() => false);
            const termNotifyLines =
                logTail()
                    .split("\n")
                    .filter((l) => l.includes("[term-notify]"))
                    .slice(-3)
                    .join(" | ") || "(none)";
            if (!focused) {
                report("notify-skip", null, `window focus contended (user active elsewhere); ${termNotifyLines}`);
            } else {
                report("notify-skip", false, `no SKIP line within 20s; term-notify lines: ${termNotifyLines}`);
            }
        }
    }

    // 8. notify-fire: hide the app (all windows unfocused), done → QUEUED + fire
    if (IsMac) {
        markLog();
        await runTerminalCommand(page, "sleep 3 && echo SMOKE_FIRE");
        await sleep(500);
        await app.evaluate(({ app: eApp }) => eApp.hide());
        const queued = await waitForLog(/\[term-notify\] done blk=\w+ QUEUED/, 20_000);
        const fired = queued ? await waitForLog(/\[term-notify\] fire done/, 15_000) : null;
        report(
            "notify-fire",
            queued != null && fired != null,
            fired ? fired[0].trim() : queued ? "queued but never fired" : "no QUEUED line within 20s"
        );
    } else {
        report("notify-fire", null, "macOS-only (app.hide)");
    }
} catch (e) {
    failedHard = true;
    console.error("SUITE ERROR:", e.message);
} finally {
    try {
        await app?.close();
    } catch {
        /* already gone */
    }
    rafServer.close();
    fs.rmSync(SandboxDir, { recursive: true, force: true });
}

console.log("\n=== smoke summary ===");
for (const r of results) {
    console.log(`${r.ok === null ? "SKIP" : r.ok ? "PASS" : "FAIL"}  ${r.name}`);
}
const failed = failedHard || results.some((r) => r.ok === false);
process.exit(failed ? 1 : 0);
