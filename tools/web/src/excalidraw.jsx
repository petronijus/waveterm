// Excalidraw in a web view. The app reads and writes the file; this page tells
// it about every change of the drawing, and puts pushed scenes into it.
import "@excalidraw/excalidraw/index.css";
import "./excalidraw.css";

import {
    CaptureUpdateAction,
    Excalidraw,
    convertToExcalidrawElements,
    getSceneVersion,
    serializeAsJSON,
} from "@excalidraw/excalidraw";
import { useCallback, useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";

import { applyColors, listen, send } from "./host.js";

window.EXCALIDRAW_ASSET_PATH = new URL("./", location.href).href;

// Turning a scene into JSON takes a moment, so not on every move of a drag.
const DraftDelayMs = 200;

/** What has to be remembered between changes; no part of it is drawn. */
class Scene {
    api = null;
    #setOpened = null;
    #opened = new Promise((resolve) => (this.#setOpened = resolve));
    /** The file's, or that of the last draft. */
    version = 0;
    background = undefined;
    pushId = null;
    pushes = 0;
    draft = null;
    timer = null;

    open(scene) {
        this.version = getSceneVersion(scene?.elements ?? []);
        this.background = scene?.appState?.viewBackgroundColor;
        this.pushId = scene?.wavepushid ?? this.pushId;
    }

    changed(elements, appState, files) {
        // The first change is that of opening the file, which would undo what
        // was pushed before it.
        this.#setOpened();
        // A scene without a file starts with Excalidraw's own background.
        this.background ??= appState?.viewBackgroundColor;
        const version = getSceneVersion(elements);
        if (version === this.version && appState?.viewBackgroundColor === this.background) {
            return;
        }
        this.keep(elements, appState, files);
    }

    keep(elements, appState, files) {
        this.version = getSceneVersion(elements);
        this.background = appState?.viewBackgroundColor;
        if (this.draft == null) {
            send("changed");
        }
        this.draft = { elements, appState: appState ?? {}, files: files ?? {} };
        clearTimeout(this.timer);
        this.timer = setTimeout(() => this.sendDraft(), DraftDelayMs);
    }

    sendDraft() {
        const { elements, appState, files } = this.draft;
        this.draft = null;
        const scene = JSON.parse(serializeAsJSON(elements, appState, files, "local"));
        if (this.pushId) {
            scene.wavepushid = this.pushId;
        }
        send("draft", { text: JSON.stringify(scene, null, 2) });
    }

    async push(data) {
        const turn = ++this.pushes;
        // By then there are also the fonts that texts are measured with.
        await this.#opened;
        const scene = data.format === "mermaid" ? await fromMermaid(data.scenedata) : fromJson(data);
        if (turn !== this.pushes) {
            return;
        }
        this.pushId = data.pushid ?? null;
        this.apply(scene);
    }

    apply({ elements, appState, files }) {
        if (files != null && Object.keys(files).length > 0) {
            this.api.addFiles(Object.values(files));
        }
        this.api.updateScene({ elements, appState, captureUpdate: CaptureUpdateAction.IMMEDIATELY });
        this.keep(elements, appState, files);
    }
}

/** What Excalidraw writes a new text with, the second one for CJK. */
const NewTextFonts = ["Excalifont", "Xiaolai"];

class Problem extends Error {
    constructor(status, text) {
        super(text);
        this.status = status;
    }
}

/** Texts that are measured before their font is there stay as wide as they
 * were, and are drawn in another font until something else changes. */
async function loadFonts(texts) {
    const text = texts.join("");
    const fonts = [...document.fonts].map((font) => font.family.replaceAll('"', ""));
    const needed = [...new Set(fonts)].filter((family) => NewTextFonts.includes(family));
    await Promise.allSettled(needed.map((family) => document.fonts.load(`20px "${family}"`, text)));
}

async function fromMermaid(text) {
    try {
        const { parseMermaidToExcalidraw } = await import("@excalidraw/mermaid-to-excalidraw");
        const { elements, files } = await parseMermaidToExcalidraw(text);
        await loadFonts(elements.map((element) => element.label?.text ?? element.text ?? ""));
        return { elements: convertToExcalidrawElements(elements), appState: {}, files };
    } catch (error) {
        throw new Problem("Mermaid Conversion Failed", `${error}`);
    }
}

function fromJson(data) {
    const scene = data.scenedata ?? data;
    if (scene?.type === "excalidraw") {
        return { elements: scene.elements ?? [], appState: scene.appState ?? {}, files: scene.files };
    }
    if (Array.isArray(scene)) {
        return { elements: scene, appState: {} };
    }
    throw new Problem(
        "Invalid Push Data",
        'Pushed scene must be an excalidraw scene object (with "type": "excalidraw") or an array of elements.'
    );
}

function parse(text) {
    if (text == null || text.trim() === "") {
        return null;
    }
    try {
        return JSON.parse(text);
    } catch {
        throw new Problem(
            "Invalid Diagram File",
            "The file does not contain valid Excalidraw JSON. The file may be corrupted."
        );
    }
}

function App() {
    const scene = useRef(new Scene()).current;
    const [opened, setOpened] = useState(null);
    const [theme, setTheme] = useState("dark");
    const [problem, setProblem] = useState(null);

    useEffect(() => {
        const show = (error) => setProblem({ status: error.status ?? "Error", text: error.message });
        listen({
            open: ({ text }) => {
                let file = null;
                try {
                    file = parse(text);
                    scene.open(file);
                } catch (error) {
                    show(error);
                }
                setOpened({ file });
            },
            theme: ({ dark, colors }) => {
                applyColors(colors);
                setTheme(dark ? "dark" : "light");
            },
            push: ({ data }) => scene.push(data).catch(show),
            problem: ({ status, text }) => setProblem({ status, text }),
        });
        send("ready");
    }, []);

    const onChange = useCallback((...change) => scene.changed(...change), []);
    const onApi = useCallback((api) => (scene.api = api), []);
    return (
        <>
            {problem && (
                <div className="problem" role="alert">
                    <span className="sign">!</span>
                    <div className="message">
                        <div className="status">{problem.status}</div>
                        <div className="text">{problem.text}</div>
                    </div>
                    <button onClick={() => navigator.clipboard.writeText(problem.text)}>Copy</button>
                    <button onClick={() => setProblem(null)}>Dismiss</button>
                </div>
            )}
            {opened && <Excalidraw initialData={opened.file} theme={theme} onChange={onChange} excalidrawAPI={onApi} />}
        </>
    );
}

createRoot(document.getElementById("root")).render(<App />);
