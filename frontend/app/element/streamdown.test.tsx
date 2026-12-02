// Copyright 2026, Command Line Inc.
// SPDX-License-Identifier: Apache-2.0

import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { WaveStreamdown } from "./streamdown";

describe("WaveStreamdown", () => {
    // streamdown 2 dropped built-in KaTeX; without the math plugin a formula renders as raw text
    it("renders block math with KaTeX", () => {
        const html = renderToStaticMarkup(<WaveStreamdown text={"$$\nE = mc^2\n$$"} />);
        expect(html).toContain('class="katex');
        expect(html).not.toContain("$$");
    });

    it("renders plain markdown", () => {
        const html = renderToStaticMarkup(<WaveStreamdown text={"Some **bold** text"} />);
        expect(html).toContain("<strong");
        expect(html).toContain("bold");
    });
});
