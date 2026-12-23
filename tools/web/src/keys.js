// Wave's names for keys: "Cmd:Shift:d", "Ctrl:c{Digit1}".

const IsMac = navigator.platform.startsWith("Mac");

export function toWaveKey(event) {
    return {
        type: event.type,
        key: event.key,
        code: event.code,
        location: event.location,
        repeat: event.repeat,
        shift: event.shiftKey,
        control: event.ctrlKey,
        alt: event.altKey,
        meta: event.metaKey,
        cmd: IsMac ? event.metaKey : event.altKey,
        option: IsMac ? event.altKey : event.metaKey,
    };
}

function parse(description) {
    const press = { shift: false, control: false, alt: false, meta: false, key: "", code: "" };
    for (const part of description.replace(/[()]/g, "").split(":")) {
        const code = part.match(/^c\{(.*)\}$/)?.[1];
        if (part === "Cmd") press[IsMac ? "meta" : "alt"] = true;
        else if (part === "Option") press[IsMac ? "alt" : "meta"] = true;
        else if (part === "Alt") press.alt = true;
        else if (part === "Meta") press.meta = true;
        else if (part === "Shift") press.shift = true;
        else if (part === "Ctrl") press.control = true;
        else if (code != null) press.code = code;
        else {
            press.shift ||= /^[A-Z]$/.test(part);
            press.key = part === " " ? "Space" : part;
        }
    }
    return press;
}

export function isPressed(key, description) {
    const press = parse(description);
    if (["shift", "control", "alt", "meta"].some((name) => press[name] !== key[name])) {
        return false;
    }
    if (press.code !== "") {
        return press.code === key.code;
    }
    if (/^[A-Z]$/.test(key.key)) {
        return key.key.toLowerCase() === press.key.toLowerCase();
    }
    return (key.key === " " ? "Space" : key.key) === press.key;
}
