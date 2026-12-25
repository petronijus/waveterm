import "highlight.js/styles/github-dark-dimmed.min.css";
import "./markdown.css";

import { useEffect, useId, useState } from "react";
import ReactMarkdown from "react-markdown";
import rehypeHighlight from "rehype-highlight";
import rehypeRaw from "rehype-raw";
import rehypeSanitize, { defaultSchema } from "rehype-sanitize";
import rehypeSlug from "rehype-slug";
import remarkGfm from "remark-gfm";

const Schema = {
    ...defaultSchema,
    attributes: {
        ...defaultSchema.attributes,
        code: [["className", /^language-./, /^hljs/]],
        span: [...(defaultSchema.attributes.span ?? []), ["className", /^hljs/]],
        video: ["src", "width", "height", "controls", "poster"],
    },
    tagNames: [...defaultSchema.tagNames, "video"],
};

let mermaid = null;

function loadMermaid() {
    mermaid ??= import("mermaid").then(({ default: library }) => {
        library.initialize({ startOnLoad: false, theme: "dark", securityLevel: "strict" });
        return library;
    });
    return mermaid;
}

function Mermaid({ chart }) {
    const id = `mermaid-${useId().replace(/\W/g, "")}`;
    const [state, setState] = useState({ text: "Loading diagram..." });
    useEffect(() => {
        let isCurrent = true;
        const show = (next) => isCurrent && setState(next);
        loadMermaid()
            .then((library) => library.render(id, chart))
            .then(({ svg }) => show({ svg }))
            .catch((error) => show({ text: `Error: Failed to render diagram: ${error.message ?? error}`, failed: true }));
        return () => {
            isCurrent = false;
        };
    }, [chart]);
    if (state.svg) {
        return <div className="mermaid" dangerouslySetInnerHTML={{ __html: state.svg }} />;
    }
    return <div className={state.failed ? "mermaid error" : "mermaid"}>{state.text}</div>;
}

function textOf(node) {
    if (node.type === "text") {
        return node.value;
    }
    return (node.children ?? []).map(textOf).join("");
}

function CodeBlock({ node, children }) {
    const code = node.children[0];
    if (code?.properties?.className?.includes("language-mermaid")) {
        return <Mermaid chart={textOf(code)} />;
    }
    return (
        <pre className="codeblock">
            {children}
            <button title="Copy" onClick={() => navigator.clipboard.writeText(textOf(node).replace(/\n$/, ""))}>
                Copy
            </button>
        </pre>
    );
}

const isRemote = (src) => /^(https?:|data:image\/)/.test(src ?? "");

export function Markdown({ text, style, className, scrollable = true, rehype = true }) {
    const prefix = `${useId()}-`;
    const components = {
        // A link in the page opens outside of it, see `webhost::pages`.
        a: ({ node, href, ...props }) => (
            <a href={href?.startsWith("#") ? `#${prefix}${href.slice(1)}` : href} {...props} />
        ),
        p: ({ node, ...props }) => <div className="paragraph" {...props} />,
        img: ({ node, src, ...props }) => (isRemote(src) ? <img src={src} {...props} /> : <span>{`[img:${src}]`}</span>),
        video: ({ node, src, ...props }) =>
            isRemote(src) ? <video src={src} {...props} controls preload="metadata" /> : <span>[video]</span>,
        pre: CodeBlock,
    };
    const plugins = [
        rehypeRaw,
        [rehypeHighlight, { ignoreMissing: true }],
        [rehypeSanitize, Schema],
        [rehypeSlug, { prefix }],
    ];
    const classes = ["markdown", scrollable ? "scrollable" : "", className ?? ""].join(" ");
    return (
        <div className={classes} style={style}>
            <ReactMarkdown remarkPlugins={[remarkGfm]} rehypePlugins={rehype ? plugins : []} components={components}>
                {text ?? ""}
            </ReactMarkdown>
        </div>
    );
}
