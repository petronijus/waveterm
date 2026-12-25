// The program's CSS, held inside its own pane: ids get the block's prefix,
// vdom:// addresses become ones this page can load, and rules that reach out
// of the pane are dropped.
import * as csstree from "css-tree";

const BlockedRules = ["import", "font-face", "keyframes", "namespace", "supports"];

/** `vdom:///path` is answered by the program, through the app. */
export function resourceUrl(url) {
    const path = url?.startsWith("vdom://") ? url.slice("vdom://".length) : url;
    return path?.startsWith("/") ? `resource${path}` : null;
}

export function scopedId(blockId, id) {
    return `${blockId}::${id}`;
}

export function scopeCss(blockId, text) {
    try {
        const tree = csstree.parse(text);
        csstree.walk(tree, (node, item, list) => {
            if (node.type === "Atrule" && BlockedRules.includes(node.name)) {
                list.remove(item);
            } else if (
                node.type === "Selector" &&
                node.children.some((child) => child.type === "PseudoClassSelector" && child.name === "root")
            ) {
                list.remove(item);
            } else if (node.type === "IdSelector") {
                node.name = scopedId(blockId, node.name);
            } else if (node.type === "Declaration" && ["filter", "mask"].includes(node.property)) {
                csstree.walk(node, (inner) => scopeReference(blockId, inner));
            } else {
                loadFromProgram(node, item, list);
            }
        });
        return `.vdom-${blockId} { ${csstree.generate(tree)} }`;
    } catch (error) {
        console.error("unreadable CSS", error);
        return null;
    }
}

export function scopeStyle(blockId, style) {
    const scoped = {};
    for (const [property, value] of Object.entries(style)) {
        if (value == null || value === "") {
            continue;
        }
        const refers = typeof value === "string" && (value.includes("vdom://") || value.includes("url(#"));
        scoped[property] = refers ? scopeValue(blockId, property, value) : value;
    }
    return scoped;
}

function scopeValue(blockId, property, value) {
    try {
        const tree = csstree.parse(value, { context: "value" });
        csstree.walk(tree, (node, item, list) => {
            if (property === "filter" || property === "mask") {
                scopeReference(blockId, node);
            }
            loadFromProgram(node, item, list);
        });
        return csstree.generate(tree);
    } catch (error) {
        console.error("unreadable style", error);
        return value;
    }
}

function scopeReference(blockId, node) {
    const own = `#${blockId}::`;
    if (node.type === "Url" && node.value.startsWith("#") && !node.value.startsWith(own)) {
        node.value = own + node.value.slice(1);
    }
}

function loadFromProgram(node, item, list) {
    if (node.type !== "Url" || !node.value?.startsWith("vdom://")) {
        return;
    }
    const url = resourceUrl(node.value);
    if (url == null) {
        list.remove(item);
    } else {
        node.value = url;
    }
}
