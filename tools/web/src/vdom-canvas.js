/** One call on a canvas's 2D context, or one property of it. `kept` holds the
 * results that later calls refer to. */
export function drawOnCanvas(canvas, { op, params, outputref }, kept) {
    const context = canvas.getContext("2d");
    if (context == null || !op) {
        return;
    }
    const given = (params ?? []).flatMap((param) => {
        if (typeof param !== "string") return [param];
        if (param.startsWith("#ref:")) return [kept.get(param.slice("#ref:".length))];
        if (param.startsWith("#spreadRef:")) return kept.get(param.slice("#spreadRef:".length)) ?? [];
        return [param];
    });
    if (op === "dropRef") {
        kept.delete(params?.[0]);
    } else if (op === "addRef" && outputref) {
        kept.set(outputref, given[0]);
    } else if (typeof context[op] === "function") {
        context[op](...given);
    } else if (op in context) {
        context[op] = given[0];
    } else {
        console.error(`unsupported canvas operation: ${op}`);
    }
}
