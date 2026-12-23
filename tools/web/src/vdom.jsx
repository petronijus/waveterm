// A program's virtual DOM ("vdom" panes), drawn with React as Wave does.
import "./vdom.css";

import { Fragment, createElement, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";

import { applyColors, listen, send } from "./host.js";
import { isPressed, toWaveKey } from "./keys.js";
import { Markdown } from "./markdown.jsx";
import { Model } from "./vdom-model.js";
import { resourceUrl, scopeCss, scopeStyle, scopedId } from "./vdom-style.js";

const words = (text) => new Set(text.trim().split(/\s+/));

const SvgTags = words(`svg circle ellipse line path polygon polyline rect g text tspan textPath use defs linearGradient
    radialGradient stop clipPath mask pattern image marker symbol filter feBlend feColorMatrix feComponentTransfer
    feComposite feConvolveMatrix feDiffuseLighting feDisplacementMap feFlood feGaussianBlur feImage feMerge
    feMorphology feOffset feSpecularLighting feTile feTurbulence`);
const Tags = words(`div b i p s span a img h1 h2 h3 h4 h5 h6 ul ol li input button textarea select option form label
    table thead tbody tr th td hr br pre code canvas`);
const VoidTags = words("img input hr br");
const IdProps = words("id for aria-labelledby aria-describedby aria-controls aria-owns form headers usemap list");
const SvgUrlProps = words(
    "clip-path mask filter fill stroke marker-start marker-mid marker-end text-decoration"
);

const model = new Model();

function isTyped(value, type) {
    return value != null && typeof value === "object" && value.type === type;
}

function bound(value) {
    return isTyped(value, "binding") ? model.atoms.get(value.bind?.replace(/^\$\./, "")) : value;
}

function handler(declared, waveid, name) {
    return (event) => {
        if (name.startsWith("onKeyDown") && declared["#keys"]) {
            const key = toWaveKey(event);
            if (!declared["#keys"].some((description) => isPressed(key, description))) {
                return;
            }
            event.preventDefault();
            event.stopPropagation();
        } else {
            if (declared.preventdefault) event.preventDefault();
            if (declared.stoppropagation) event.stopPropagation();
        }
        model.call(declared, event, waveid, name);
    };
}

function toProps(element) {
    const props = {};
    for (const [name, value] of Object.entries(element.props ?? {})) {
        const converted = toProp(element, name, value);
        if (converted !== undefined) {
            props[name] = converted;
        }
    }
    return props;
}

/** Undefined leaves the prop out. */
function toProp({ tag, waveid }, name, value) {
    if (value == null) {
        return undefined;
    }
    if (name === "ref") {
        return isTyped(value, "ref") ? model.ref(value) : undefined;
    }
    if (isTyped(value, "func")) {
        return handler(value, waveid, name);
    }
    if (isTyped(value, "binding")) {
        return bound(value);
    }
    if (name === "style" && typeof value === "object") {
        const style = Object.fromEntries(Object.entries(value).map(([key, part]) => [key, bound(part)]));
        return scopeStyle(model.blockId, style);
    }
    if (IdProps.has(name)) {
        return scopedId(model.blockId, value);
    }
    if (SvgTags.has(tag)) {
        if (name === "href" && (tag === "use" || tag === "textPath")) {
            return value.startsWith("#") ? `#${scopedId(model.blockId, value.slice(1))}` : undefined;
        }
        if (SvgUrlProps.has(name) && value.startsWith("url(")) {
            const id = value.match(/^url\(#(.*)\)$/)?.[1];
            return id != null ? `url(#${scopedId(model.blockId, id)})` : undefined;
        }
    }
    if (name === "src" && value.startsWith("vdom://")) {
        return resourceUrl(value) ?? undefined;
    }
    return value;
}

function textOf(element) {
    return element.text ?? (element.children ?? []).map(textOf).join("");
}

function draw(element) {
    if (element == null) {
        return null;
    }
    return element.tag === "#text" ? element.text : <Element key={element.waveid} element={element} />;
}

function Element({ element }) {
    const { tag, waveid } = element;
    const props = toProps(element);
    if (tag === "wave:null") {
        return null;
    }
    if (tag === "wave:text") {
        return props.text;
    }
    if (tag === "wave:markdown") {
        return <Markdown {...props} />;
    }
    if (tag === "style") {
        return <style>{scopeCss(model.blockId, textOf(element))}</style>;
    }
    if (tag === "wave:style") {
        return <ProgramStyle src={props.src} />;
    }
    const children = (element.children ?? []).map(draw);
    if (tag === "#fragment") {
        return <Fragment>{children}</Fragment>;
    }
    if (!Tags.has(tag) && !SvgTags.has(tag)) {
        return <div>{`Invalid Tag <${tag}>`}</div>;
    }
    return createElement(tag, props, ...(VoidTags.has(tag) ? [] : children));
}

function ProgramStyle({ src, onDone }) {
    const [css, setCss] = useState(null);
    useEffect(() => {
        fetch(src)
            .then((response) => (response.ok ? response.text() : Promise.reject(new Error(response.statusText))))
            .then((text) => setCss(scopeCss(model.blockId, text)))
            .catch((error) => console.error(`no CSS from ${src}`, error))
            .finally(() => onDone?.());
    }, [src]);
    return css && <style>{css}</style>;
}

function Page() {
    const version = useSyncExternalStore(model.watch, model.currentVersion);
    const [styled, setStyled] = useState(false);
    const view = useRef(null);
    const needsStyle = version > 0 && model.options.globalstyles;
    const isShown = version > 0 && (!needsStyle || styled);
    useEffect(() => {
        model.view = view.current;
        send("ready");
    }, []);
    useEffect(() => {
        if (isShown) {
            model.drawn();
        }
    }, [version, isShown]);
    return (
        <div className={`view vdom-${model.blockId}`} ref={view}>
            {needsStyle && <ProgramStyle src="resource/wave/global.css" onDone={() => setStyled(true)} />}
            {isShown && <div className="vdom">{draw(model.root)}</div>}
        </div>
    );
}

document.addEventListener("keydown", (event) => {
    if (model.pressed(event)) {
        event.preventDefault();
        event.stopPropagation();
    }
});

listen({
    theme: ({ colors }) => applyColors(colors),
    start: ({ block, focused }) => model.start(block, focused),
    focused: ({ value }) => (model.focused = value),
    answer: ({ parts }) => model.answered(parts),
    // The program has something new.
    changed: () => model.request(true),
    end: () => model.end(),
});
createRoot(document.getElementById("root")).render(<Page />);
