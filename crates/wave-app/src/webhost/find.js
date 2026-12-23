// Marks what is searched for. `step` moves the current match by that many;
// an empty `query` clears the marks. Returns [index, count], from 1.
(query, step) => {
    const Kept = Symbol.for("waveterm-next.find");
    const highlights = CSS.highlights;
    highlights?.delete("wave-find");
    highlights?.delete("wave-find-current");
    if (query === "") {
        delete window[Kept];
        return [0, 0];
    }
    const text = [];
    let whole = "";
    const Hidden = "script,style,noscript,template,textarea,select,option,[hidden]";
    const walker = document.createTreeWalker(document.body ?? document, NodeFilter.SHOW_TEXT);
    let block = null;
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        const parent = node.parentElement;
        if (!parent || parent.closest(Hidden) || parent.checkVisibility?.() === false) continue;
        let outer = parent;
        while (outer.parentElement && getComputedStyle(outer).display.startsWith("inline")) outer = outer.parentElement;
        // No match reaches from one paragraph into the next.
        if (outer !== block) whole += "\n";
        block = outer;
        text.push([whole.length, node]);
        whole += node.data;
    }
    const at = (offset) => {
        let [low, high] = [0, text.length - 1];
        while (low < high) {
            const middle = (low + high + 1) >> 1;
            if (text[middle][0] <= offset) low = middle;
            else high = middle - 1;
        }
        return [text[low][1], offset - text[low][0]];
    };
    const pattern = new RegExp(query.replace(/[.*+?^${}()|[\]\\/-]/g, "\\$&").replace(/\s+/g, "\\s+"), "gi");
    const ranges = [];
    for (const match of whole.matchAll(pattern)) {
        const range = document.createRange();
        const [last, end] = at(match.index + match[0].length - 1);
        range.setStart(...at(match.index));
        range.setEnd(last, Math.min(end + 1, last.length));
        ranges.push(range);
    }
    const kept = window[Kept];
    const from = kept?.query === query ? kept.index + step : 0;
    const index = ranges.length ? ((from % ranges.length) + ranges.length) % ranges.length : 0;
    window[Kept] = { query, index };
    const current = ranges[index];
    if (!current) return [0, 0];
    if (highlights) {
        const Style = Symbol.for("waveterm-next.find-style");
        if (!document[Style]) {
            document[Style] = new CSSStyleSheet();
            document[Style].replaceSync(
                "::highlight(wave-find){background:#ffe066;color:#000}" +
                    "::highlight(wave-find-current){background:#ff9632;color:#000}"
            );
            document.adoptedStyleSheets = [...document.adoptedStyleSheets, document[Style]];
        }
        highlights.set("wave-find", new Highlight(...ranges));
        const mark = new Highlight(current);
        mark.priority = 1;
        highlights.set("wave-find-current", mark);
    } else {
        getSelection().removeAllRanges();
        getSelection().addRange(current);
    }
    const box = current.getBoundingClientRect();
    if (box.top < 0 || box.bottom > innerHeight || box.left < 0 || box.right > innerWidth) {
        current.startContainer.parentElement?.scrollIntoView({ block: "center", inline: "nearest" });
    }
    return [index + 1, ranges.length];
}
