// Bundles the pages of the app's own web views into assets/web, which the app
// carries inside its binary: `just build-pages`. The result is committed, so
// building the app needs no Node.
import * as esbuild from "esbuild";
import { cp, mkdir, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const out = join(here, "../../assets/web");
const pages = { excalidraw: "Excalidraw", vdom: "Wave App" };

/** Excalidraw's package has the settings of its own web site in it, with the site's Firebase key. Nothing here reads
 * them, and a key in the repository alarms everybody who scans it. */
const withoutFirebaseKey = {
    name: "without-firebase-key",
    setup(build) {
        const setting = /(VITE_APP_FIREBASE_CONFIG:)'[^']*'/g;
        let found = 0;
        build.onLoad({ filter: /@excalidraw[\\/]excalidraw[\\/]dist[\\/]prod[\\/].*\.js$/ }, async ({ path }) => {
            const contents = await readFile(path, "utf8");
            found += contents.match(setting)?.length ?? 0;
            return { contents: contents.replace(setting, "$1'{}'") };
        });
        // Another version may write it in another way, and then this has to change with it.
        build.onEnd(() => (found ? {} : { errors: [{ text: "Excalidraw's Firebase settings were not found" }] }));
    },
};

await rm(out, { recursive: true, force: true });
await mkdir(out, { recursive: true });
const { metafile } = await esbuild.build({
    metafile: true,
    absWorkingDir: here,
    entryPoints: Object.keys(pages).map((page) => `src/${page}.jsx`),
    outdir: out,
    bundle: true,
    splitting: true,
    format: "esm",
    minify: true,
    // All of them are in licenses.txt instead.
    legalComments: "none",
    jsx: "automatic",
    target: ["safari16", "chrome120"],
    chunkNames: "chunks/[name]-[hash]",
    assetNames: "chunks/[name]-[hash]",
    conditions: ["production"],
    define: { "process.env.NODE_ENV": '"production"', "import.meta.env": "{}" },
    // Excalidraw's own fonts come from fonts/, by the names it asks for.
    loader: { ".woff2": "file" },
    logLevel: "warning",
    plugins: [withoutFirebaseKey],
});
await cp(join(here, "node_modules/@excalidraw/excalidraw/dist/prod/fonts"), join(out, "fonts"), { recursive: true });
for (const [page, title] of Object.entries(pages)) {
    await writeFile(
        join(out, `${page}.html`),
        `<!doctype html>
<html lang="en">
    <head>
        <meta charset="utf-8" />
        <title>${title}</title>
        <link rel="stylesheet" href="${page}.css" />
    </head>
    <body>
        <div id="root"></div>
        <script type="module" src="${page}.js"></script>
    </body>
</html>
`
    );
}
await writeFile(join(out, "licenses.txt"), await licenses(Object.keys(metafile.inputs)));
console.log(`${(await readdir(out, { recursive: true })).length} files in assets/web`);

/** What the packages that ended up in the bundle want to be passed on. */
async function licenses(inputs) {
    const packages = inputs.map((input) => /^(?:.*\/)?node_modules\/(?:@[^/]+\/)?[^/]+/.exec(input)?.[0]);
    const texts = [...new Set(packages.filter(Boolean))].sort().map(async (directory) => {
        const from = join(here, directory);
        const { name, version, license } = JSON.parse(await readFile(join(from, "package.json"), "utf8"));
        const files = (await readdir(from)).filter((file) => /^(licen[cs]e|copying|notice)/i.test(file)).sort();
        const text = await Promise.all(files.map((file) => readFile(join(from, file), "utf8")));
        return [`${name} ${version} (${license ?? "see its text"})`, ...text.map((text) => text.trim())].join("\n\n");
    });
    return `${(await Promise.all(texts)).join(`\n\n${"-".repeat(72)}\n\n`)}\n`;
}
