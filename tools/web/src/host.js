// The other side is `webhost::pages` in the app: JSON in both directions.

const listeners = [];

/** Tells the app something. */
export function send(type, data = {}) {
    window.ipc.postMessage(JSON.stringify({ type, ...data }));
}

/** Hears from the app; `handlers` has a function for each type of message. */
export function listen(handlers) {
    listeners.push(handlers);
}

Object.defineProperty(window, "fromApp", {
    value: (message) => {
        for (const handlers of listeners) {
            handlers[message.type]?.(message);
        }
    },
});

/** The colours of the app, as CSS variables on the page. */
export function applyColors(colors) {
    for (const [name, value] of Object.entries(colors)) {
        document.documentElement.style.setProperty(`--${name}`, value);
    }
}
