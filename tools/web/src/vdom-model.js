// What a program behind a "vdom" pane has said so far, and what it still has
// to hear. The app carries the messages: it knows the program's address.
import { send } from "./host.js";
import { isPressed, toWaveKey } from "./keys.js";
import { drawOnCanvas } from "./vdom-canvas.js";

const UpdateIntervalMs = 100;
const UpdateDelayMs = 10;
// A pane in a hidden tab may have no size until somebody looks at it.
const LayoutLimitMs = 500;

/** Until an element has a size, which programs want to know. */
function laidOut(element) {
    return new Promise((resolve) => {
        const observer = new ResizeObserver(() => element.offsetWidth > 0 && done());
        const timer = setTimeout(done, LayoutLimitMs);
        function done() {
            observer.disconnect();
            clearTimeout(timer);
            resolve();
        }
        observer.observe(element);
    });
}

export class Model {
    blockId = "";
    focused = false;
    /** The element the program's page is drawn in. */
    view = null;
    root = null;
    options = {};
    atoms = new Map();
    refs = new Map();
    kept = new Map();
    events = [];
    messages = [];
    rootRef = crypto.randomUUID();
    /** Counts the program's answers; what is drawn follows it. */
    version = 0;

    #watchers = new Set();
    #hasWork = false;
    #resync = true;
    #dispose = false;
    #ended = false;
    #pending = false;
    #again = false;
    #timer = null;
    #timerIsQuick = false;
    #lastUpdate = 0;

    watch = (changed) => {
        this.#watchers.add(changed);
        return () => this.#watchers.delete(changed);
    };

    currentVersion = () => this.version;

    async start(blockId, focused) {
        this.focused = focused;
        await laidOut(this.view);
        this.blockId = blockId;
        this.request(true);
    }

    end() {
        this.#ended = true;
        clearTimeout(this.#timer);
    }

    /** Asks the program for its page: at once, or together with what else
     * happens in the next moments. */
    request(quick = false) {
        if (this.#ended) {
            return;
        }
        if (this.#timer != null) {
            if (!quick || this.#timerIsQuick) {
                return;
            }
            clearTimeout(this.#timer);
        }
        const sinceLast = Date.now() - this.#lastUpdate;
        const delay = quick ? 0 : Math.max(UpdateDelayMs, UpdateIntervalMs - sinceLast);
        this.#timerIsQuick = quick;
        this.#timer = setTimeout(() => this.#render(quick), delay);
    }

    #render(quick) {
        this.#timer = null;
        if (this.#ended || this.blockId === "") {
            return;
        }
        if (this.#pending) {
            this.#again ||= quick;
            return;
        }
        this.#pending = true;
        this.#again = false;
        const update = {
            type: "frontendupdate",
            ts: Date.now(),
            blockid: this.blockId,
            rendercontext: {
                blockid: this.blockId,
                focused: this.focused,
                width: this.view?.offsetWidth ?? 0,
                height: this.view?.offsetHeight ?? 0,
                rootrefid: this.rootRef,
                background: false,
            },
            dispose: this.#dispose,
            resync: this.#resync,
            events: this.events,
            refupdates: this.#refUpdates(),
            messages: this.messages,
        };
        this.#resync = false;
        this.events = [];
        this.messages = [];
        if (this.#dispose) {
            this.end();
        }
        send("render", { update });
    }

    /** The program's answer in its parts, or none when it gave none. */
    answered(parts) {
        this.#pending = false;
        this.#lastUpdate = Date.now();
        const update = merge(parts);
        if (update != null) {
            this.#apply(update);
        }
        if (this.#again) {
            this.request(true);
        }
    }

    #apply(update) {
        this.options = update.opts ?? this.options;
        this.#changeTree(update.renderupdates ?? []);
        for (const { atom, value } of update.statesync ?? []) {
            this.atoms.set(atom, value);
        }
        for (const operation of update.refoperations ?? []) {
            this.#operate(operation);
        }
        for (const { messagetype, message, stacktrace } of update.messages ?? []) {
            console.log("vdom-message", messagetype, message, stacktrace ?? "");
        }
        this.#hasWork ||= update.haswork ?? false;
        this.version++;
        for (const changed of this.#watchers) {
            changed();
        }
    }

    #changeTree(updates) {
        const byId = new Map();
        collect(this.root, byId);
        for (const { updatetype, waveid, index, vdom } of updates) {
            if (updatetype === "root") {
                this.root = vdom;
                continue;
            }
            const parent = byId.get(waveid);
            if (parent == null) {
                this.#complain(`Could not find vdom with id ${waveid} (for renderupdates)`);
                continue;
            }
            const children = (parent.children ??= []);
            const isInside = index >= 0 && index < children.length;
            if (updatetype === "append") children.push(vdom);
            else if (updatetype === "replace" && isInside) children[index] = vdom;
            else if (updatetype === "remove" && isInside) children.splice(index, 1);
            else if (updatetype === "insert" && index >= 0 && index <= children.length) children.splice(index, 0, vdom);
            else if (["replace", "remove", "insert"].includes(updatetype))
                this.#complain(`Could not find child at index ${index} (for renderupdates)`);
            else this.#complain(`Unknown updatetype ${updatetype}`);
        }
    }

    #operate(operation) {
        const { refid, op } = operation;
        const element = refid === this.rootRef ? this.view : this.refs.get(refid)?.element;
        if (element == null) {
            this.#complain(`Could not find ref with id ${refid}`);
        } else if (element instanceof HTMLCanvasElement) {
            drawOnCanvas(element, operation, this.kept);
        } else if (op === "focus") {
            element.focus();
        } else {
            this.#complain(`Unknown ref operation ${refid} ${op}`);
        }
    }

    #complain(message) {
        this.messages.push({ messagetype: "error", message });
    }

    ref(declared) {
        let ref = this.refs.get(declared.refid);
        if (ref == null) {
            ref = { declared, element: null, updated: false };
            ref.set = (element) => {
                ref.element = element;
                const exists = element != null;
                if ((declared.hascurrent ?? false) !== exists) {
                    ref.updated = true;
                    declared.hascurrent = exists;
                }
            };
            this.refs.set(declared.refid, ref);
        }
        return ref.set;
    }

    #refUpdates() {
        const updates = [];
        for (const ref of this.refs.values()) {
            const { declared, element } = ref;
            const isTracked = declared.trackposition && element != null;
            if (!ref.updated && !isTracked) {
                continue;
            }
            const update = { refid: declared.refid, hascurrent: declared.hascurrent ?? false };
            if (isTracked) {
                update.position = {
                    offsetheight: element.offsetHeight,
                    offsetwidth: element.offsetWidth,
                    scrollheight: element.scrollHeight,
                    scrollwidth: element.scrollWidth,
                    scrolltop: Math.round(element.scrollTop),
                    boundingclientrect: element.getBoundingClientRect(),
                };
            }
            updates.push(update);
            ref.updated = false;
        }
        return updates;
    }

    /** After the page followed the program's last answer. */
    drawn() {
        const hasUpdates = [...this.refs.values()].some((ref) => ref.updated);
        if (hasUpdates || this.#hasWork) {
            this.#hasWork = false;
            this.request(true);
        }
    }

    call(declared, event, waveid, name) {
        const call = { waveid, eventtype: name, ...describe(name, event) };
        if (declared.globalevent) {
            call.globaleventtype = declared.globalevent;
        }
        this.events.push(call);
        this.request(true);
    }

    /** Keys that no element took. */
    pressed(event) {
        const key = toWaveKey(event);
        if (this.options.closeonctrlc && isPressed(key, "Ctrl:c")) {
            this.#dispose = true;
            this.request(true);
            return true;
        }
        if (!this.options.globalkeyboardevents || key.cmd || key.meta) {
            return false;
        }
        this.events.push({ globaleventtype: "onKeyDown", waveid: "", eventtype: "onKeyDown", keydata: key });
        this.request();
        return true;
    }
}

function collect(element, byId) {
    if (element == null) {
        return;
    }
    if (element.waveid != null) {
        byId.set(element.waveid, element);
    }
    for (const child of element.children ?? []) {
        collect(child, byId);
    }
}

/** One update from its parts, with the elements that came as a flat list put
 * back into trees. */
function merge(parts) {
    if (parts.length === 0) {
        return null;
    }
    const [first, ...others] = parts;
    const same = others.filter((part) => part.blockid === first.blockid && part.ts === first.ts);
    const all = (key) => [first, ...same].flatMap((part) => part[key] ?? []);
    const update = { ...first, statesync: all("statesync") };
    const transferred = all("transferelems").filter((element) => element.waveid);
    const byId = new Map(transferred.map((element) => [element.waveid, { ...element, children: [] }]));
    for (const { waveid, children } of transferred) {
        byId.get(waveid).children = (children ?? []).map((id) => byId.get(id)).filter((child) => child != null);
    }
    for (const change of update.renderupdates ?? []) {
        if (change.vdomwaveid) {
            change.vdom = byId.get(change.vdomwaveid);
        }
    }
    return update;
}

function describe(name, event) {
    if (event == null) {
        return {};
    }
    if (name === "onChange") {
        return { targetvalue: event.target?.value, targetchecked: event.target?.checked };
    }
    if (name === "onKeyDown") {
        return { keydata: toWaveKey(event) };
    }
    if (name !== "onClick" && name !== "onMouseDown") {
        return {};
    }
    const { cmd, option } = toWaveKey(event);
    return {
        mousedata: {
            button: event.button,
            buttons: event.buttons,
            alt: event.altKey,
            control: event.ctrlKey,
            shift: event.shiftKey,
            meta: event.metaKey,
            clientx: Math.round(event.clientX),
            clienty: Math.round(event.clientY),
            pagex: Math.round(event.pageX),
            pagey: Math.round(event.pageY),
            screenx: Math.round(event.screenX),
            screeny: Math.round(event.screenY),
            movementx: Math.round(event.movementX),
            movementy: Math.round(event.movementY),
            cmd,
            option,
        },
    };
}
