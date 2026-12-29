import { hash } from "node:crypto";
import { mkdir, readdir, readFile, writeFile } from "node:fs/promises";
import { stripTypeScriptTypes } from "node:module";
import { dirname, join, posix, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const scriptsDir = dirname(fileURLToPath(import.meta.url));
const webDir = resolve(scriptsDir, "..");

// Sandboxed documents have opaque origins. Route only physical UI chords to their parent.
const frameChords = `<script>
addEventListener("keydown", event => {
  if (!event.isTrusted || event.isComposing || event.repeat || event.defaultPrevented || event.getModifierState("AltGraph")) return;
  const {code,ctrlKey,altKey,shiftKey,metaKey} = event;
  if (!(ctrlKey || altKey || metaKey || code === "Escape" || /^F[0-9]+$/.test(code))) return;
  parent.postMessage(["rsi.ui.chord",code,ctrlKey,altKey,shiftKey,metaKey],location.origin);
});
</script>`;

export async function pluginSandboxDocument() {
  const html = await readFile(join(webDir, "plugin-sandbox.html"), "utf8");
  return html.replace("</body>", () => frameChords + "</body>");
}

export async function localPreviewDocument() {
  const { build } = await import("esbuild");
  const [html, bundled] = await Promise.all([
    readFile(join(webDir, "preview-local.html"), "utf8"),
    build({
      absWorkingDir: webDir,
      entryPoints: ["viewers/preview-frame.js"],
      outfile: "preview-frame.js",
      bundle: true,
      minify: true,
      format: "iife",
      define: { "__RSI_PREVIEW_FRAME__": "true" },
      write: false,
    }),
  ]);
  const script = bundled.outputFiles.find(file => file.path.endsWith(".js")).text;
  const styles = bundled.outputFiles.find(file => file.path.endsWith(".css")).text;
  return html.replace("/* preview styles */", () => styles)
    .replace("<!-- preview script -->", () => frameChords + "<script>" + script + "</script>");
}

// The terminal projects an RGB color as six hexadecimal digits, keeping
// both CSP and the set of rules independent of the PTY byte stream.
function terminalColors() {
  // Base palette, then its readable text variants on light and dark screens.
  const ansi = [
    ["1c1f24", "1c1f24", "92989f"],
    ["d9534f", "c33f3c"],
    ["3fb950", "15803d"],
    ["d29922", "986100"],
    ["4c8bf5", "215ecb"],
    ["b36ae2", "8d3fbb"],
    ["39c5cf", "00757c"],
    ["d0d7de", "58616b"],
    ["6e7681", "6e7681", "82878e"],
    ["ff7b72", "bd4641"],
    ["56d364", "128236"],
    ["e3b341", "925f00"],
    ["79c0ff", "2563cb"],
    ["d2a8ff", "8e4ab1"],
    ["56d4dd", "0a757c"],
    ["f0f6fc", "73777b"],
  ];
  let css = "";
  for (const [i, [base, light, dark = base]] of ansi.entries()) {
    css += `.rsi-term-fg-${i}{--rsi-term-fg:#${base}}`;
    css += `.rsi-term-bg-${i}{--rsi-term-bg:#${base}}`;
    css += `.rsi-term-ink-${i}{--rsi-term-fg:light-dark(#${light},#${dark})}`;
  }
  for (const [side, prefix] of [["fg","tf"], ["bg","tb"], ["cursor","tc"]]) {
    const channels = [];
    for (let i = 0; i < 6; i++) {
      const digit = prefix + i;
      for (let n = 0; n < 16; n++) {
        css += `.${digit}${n.toString(16)}{--${digit}:${i % 2 ? n : n * 16}}`;
      }
      if (i % 2) channels.push(`calc(var(--${prefix}${i-1}) + var(--${digit}))`);
    }
    css += `.rsi-term-${side}-rgb{--rsi-term-${side}:rgb(${channels.join(" ")})}`;
  }
  return Buffer.from(css);
}

async function collectTsModules(srcRoot) {
  const map = new Map();
  async function walk(dir) {
    const entries = (await readdir(dir, { withFileTypes: true })).sort((a, b) =>
      a.name.localeCompare(b.name),
    );
    for (const entry of entries) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) {
        await walk(full);
      } else if (entry.isFile() && entry.name.endsWith(".ts")) {
        const rel = relative(srcRoot, full).split("\\").join("/");
        map.set(rel, await readFile(full, "utf8"));
      }
    }
  }
  await walk(srcRoot);
  return map;
}

/**
 * Fast zero-ceremony ESM builder using Node's built-in TypeScript stripper.
 * Emits standard inspectable ES modules and stylesheets directly to disk without
 * custom binary archives, content-hash manifests, or artificial bundle size locks.
 */
async function buildWithNativeStrip(srcRoot) {
  const rawModules = await collectTsModules(srcRoot);
  const outputFiles = new Map();
  const { build } = await import("esbuild");
  const dependencies = ["uqr", "marked", "marked-cjk-friendly", "katex", "entities/decode"];
  const vendor = await build({
    absWorkingDir:webDir, outdir:"assets", chunkNames:"vendor/chunk-[hash]",
    bundle:true, splitting:true, format:"esm", write:false,
    define: { "__RSI_PREVIEW_FRAME__": "false" },
    external:["*.woff2", "/logo.svg"],
    entryPoints: [
      { in: "src/workbench.css", out: "workbench" },
      ...dependencies.map(name => ({ in: fileURLToPath(import.meta.resolve(name)), out: "vendor/" + name })),
      { in: "viewers/local-preview.js", out: "vendor/local-preview" },
    ],
  });
  collectOutputs(outputFiles, vendor.outputFiles);
  for (const [rel, tsSource] of rawModules) {
    // Keep the inspectable module graph while embedding the native descriptor
    // and inlining the lazy zh-CN dictionary chunk for zero-latency dev/test boots.
    const js = rel === "kernel/desktop-bridge.ts"
      ? (await build({
          entryPoints:[join(srcRoot, rel)], format:"esm", bundle:true,
          external:["*.ts"], write:false,
        })).outputFiles[0].text
      : rel === "kernel/i18n.ts"
      ? (await build({
          entryPoints:[join(srcRoot, rel)], format:"esm", bundle:true,
          external:["./store.ts"], write:false,
        })).outputFiles[0].text
      : stripTypeScriptTypes(tsSource, { mode: "strip" });
    const jsRel = rel.replace(/\.ts$/, ".js");
    const rewritten = js.replace(
      /(from\s+["']|import\(\s*["']|import\s+["'])(\.\.?\/[^"']+?)\.ts(["'])/g,
      "$1$2.js$3",
    ).replace(/(from\s+|import\(\s*)(["'])([^"']+)\2/g,
      (match, prefix, quote, name) => {
        const vendorName = name === "../../viewers/local-preview.js" ? "local-preview"
          : dependencies.includes(name) ? name : null;
        if (!vendorName) return match;
        const path = relative(dirname(jsRel), "vendor/" + vendorName + ".js").split("\\").join("/");
        return prefix + quote + (path.startsWith(".") ? path : "./" + path) + quote;
      });
    outputFiles.set(`assets/${jsRel}`, Buffer.from(rewritten, "utf8"));
  }
  return {
    entryPath: "assets/main.js",
    files: outputFiles,
  };
}

function collectOutputs(files, outputs) {
  for (const { path, contents } of outputs) {
    const bytes = Buffer.from(contents.buffer, contents.byteOffset, contents.byteLength);
    files.set(relative(webDir, path).split("\\").join("/"), bytes);
  }
}

// Static dependencies ship in the shell. A lazy module links to their exports
// through a build-time re-export, so esbuild also maps the final import columns.
async function linkShell(build, files, outputs, entry) {
  const shell = new Set([entry]);
  for (const path of shell) {
    for (const dependency of outputs[path].imports) {
      if (dependency.kind === "import-statement" && dependency.path.startsWith("assets/chunks/")) {
        shell.add(dependency.path);
      }
    }
  }
  if (shell.size === 1) return;

  const entryLines = [`export * from "./${entry}";`];
  const bindings = new Map();
  for (const path of shell) {
    if (path === entry) continue;
    const exports = outputs[path].exports;
    const prefix = `_${bindings.size}_`;
    const expose = exports.map(name => `${name} as ${prefix}${name}`);
    const consume = exports.map(name => `export {${prefix}${name} as ${name}} from "../workbench.js";`);
    entryLines.push(`export {${expose.join(",")}} from "./${path}";`);
    bindings.set(path, consume.join("\n"));
  }

  const lazy = Object.keys(outputs).filter(path =>
    path.endsWith(".js") && !shell.has(path) &&
    outputs[path].imports.some(dependency => bindings.has(dependency.path)));
  const linked = await build({
    absWorkingDir: webDir, outdir: "assets",
    entryPoints: [
      { in: "shell-entry.js", out: "workbench" },
      ...lazy.map(path => ({ in: path, out: path.slice("assets/".length, -3) })),
    ],
    format: "esm", bundle: true, minify: true, charset: "utf8", sourcemap: "external", write: false,
    plugins: [{
      name: "link-workbench",
      setup(plugin) {
        plugin.onResolve({filter: /.*/}, ({kind, path, importer, namespace}) => {
          if (kind === "entry-point") {
            const name = posix.normalize(path);
            return {path: name, namespace: name === "shell-entry.js" ? "shell" : "lazy"};
          }
          // A lazy view is loaded by the already running shell. Unused bindings have no effect.
          if (namespace === "bindings") return {path, external: true, sideEffects: false};
          const target = posix.join(posix.dirname(importer), path);
          if (namespace === "lazy" && bindings.has(target)) return {path: target, namespace: "bindings"};
          if (namespace === "shell") {
            if (shell.has(target)) return {path: target, namespace};
            if (target.startsWith("assets/chunks/")) path = "./" + posix.relative("assets", target);
          }
          return {path, external: true};
        });
        plugin.onLoad({filter: /.*/}, ({path, namespace}) => {
          if (namespace === "bindings") return {contents: bindings.get(path)};
          if (path === "shell-entry.js") return {contents: entryLines.join("\n")};
          const map = files.get(path + ".map").toString("base64");
          return {contents: files.get(path) + "//# sourceMappingURL=data:application/json;base64," + map};
        });
      },
    }],
  });
  for (const path of bindings.keys()) {
    files.delete(path);
    files.delete(path + ".map");
  }
  collectOutputs(files, linked.outputFiles);
}

function linkSourceMaps(files) {
  for (const [path, bytes] of files) {
    if (!path.endsWith(".js.map") && !path.endsWith(".css.map")) continue;
    const owner = path.slice(0, -4);
    const name = `sha256-${hash("sha256", bytes)}.map`;
    const link = owner.endsWith(".css")
      ? `/*# sourceMappingURL=${name} */\n`
      : `//# sourceMappingURL=${name}\n`;
    files.set(owner, Buffer.concat([files.get(owner), Buffer.from(link)]));
    files.delete(path);
    files.set(posix.join(posix.dirname(path), name), bytes);
  }
}

export async function compileOwnedWorkbenchAssets({ minify = false, releaseVersion } = {}) {
  const srcRoot = join(webDir, "src");
  const cssRelPath = "assets/workbench.css";

  const files = new Map();
  for (const [path, source] of [
    ["assets/montserrat-light.woff2", join(srcRoot, "theme/montserrat-light.woff2")],
    ["assets/montserrat-regular.woff2", join(srcRoot, "theme/montserrat-regular.woff2")],
    ["assets/montserrat-medium.woff2", join(srcRoot, "theme/montserrat-medium.woff2")],
    ["assets/Montserrat-OFL.txt", join(srcRoot, "theme/Montserrat-OFL.txt")],
    ["assets/THIRD_PARTY_NOTICES.md", join(webDir, "THIRD_PARTY_NOTICES.md")],
  ]) {
    files.set(path, await readFile(source));
  }

  let entryRelPath;
  const { build } = await import("esbuild");
  const workers = await build({
    absWorkingDir: webDir, entryPoints: ["viewers/preview-xls.js", "viewers/preview-layout.js", "workers/chat-import.js"],
    entryNames: "[name]", outdir: "assets",
    bundle: true, minify: true, charset: "utf8", sourcemap: "external", format: "iife", write: false,
  });
  collectOutputs(files, workers.outputFiles);
  files.set("assets/chat-import-LICENSE.txt", await readFile(join(webDir, "node_modules/unzipit/LICENSE.md")));
  const licenseTexts = names => Promise.all(names.map(async name =>
    name + "\n\n" + await readFile(join(webDir, "node_modules", name, "LICENSE"), "utf8")));
  const markdown = await licenseTexts(["marked", "marked-cjk-friendly", "entities", "katex", "yaml"]);
  files.set("assets/markdown-LICENSE.txt", Buffer.from(markdown.join("\n\n")));
  const licenses = await licenseTexts(["dompurify", "fflate", "xlsx", "xmlchars"]);
  // saxes 6.0.0 omits its upstream LICENSE from the npm tarball.
  licenses.push("saxes\n\n" + await readFile(join(webDir, "viewers/saxes-LICENSE.txt"), "utf8"));
  files.set("assets/preview-sheet-LICENSE.txt", Buffer.from(licenses.join("\n\n")));
  if (minify) {
    const output = await build({
      absWorkingDir: webDir,
      entryPoints: [
        { in: "src/main.ts", out: "workbench" },
        { in: "src/workbench.css", out: "workbench" },
      ],
      outdir: "assets",
      format: "esm",
      splitting: true,
      chunkNames: "chunks/[name]-[hash]",
      bundle: true,
      minify: true,
      charset: "utf8",
      metafile: true,
      define: { "__RSI_RELEASE_BUNDLE__": "true", "__RSI_PREVIEW_FRAME__": "false" },
      sourcemap: "external",
      external: ["*.woff2", "/logo.svg"],
      write: false,
    });
    entryRelPath = "assets/workbench.js";
    collectOutputs(files, output.outputFiles);
    await linkShell(build, files, output.metafile.outputs, entryRelPath);
  } else {
    const modules = await buildWithNativeStrip(srcRoot);
    entryRelPath = modules.entryPath;
    for (const [path, bytes] of modules.files) files.set(path, bytes);
    files.set("assets/workbench.js", Buffer.from('export { bootOwnedWorkbench } from "./main.js";\n', "utf8"));
  }

  files.set(cssRelPath, Buffer.concat([files.get(cssRelPath), terminalColors()]));
  linkSourceMaps(files);
  const indexHtml = [
    "<!doctype html>",
    releaseVersion
      ? `<html data-rsi-preferences lang="en" data-rsi-version="${releaseVersion.replaceAll("&", "&amp;").replaceAll('"', "&quot;").replaceAll("<", "&lt;")}">`
      : '<html data-rsi-preferences lang="en">',
    "<head>",
    '  <meta charset="utf-8">',
    '  <meta name="viewport" content="width=device-width, initial-scale=1">',
    '  <meta name="color-scheme" content="light dark">',
    "  <title>RSIversi</title>",
    '  <link rel="icon" type="image/svg+xml" href="/logo.svg">',
    `  <link rel="stylesheet" href="/document/${cssRelPath}">`,
    `  <script type="module" src="/document/${entryRelPath}"></script>`,
    "</head>",
    "<body>",
    '  <div id="root"></div>',
    "</body>",
    "</html>",
    "",
  ].join("\n");
  files.set("index.html", Buffer.from(indexHtml, "utf8"));

  return files;
}

export async function writeOwnedWorkbenchToDirectory(destination, options = {}) {
  const files = await compileOwnedWorkbenchAssets(options);
  const documentDir = join(destination, "document");
  await mkdir(documentDir, { recursive: true });
  let totalPayloadBytes = 0;
  for (const [rel, bytes] of files) {
    const target = join(documentDir, rel);
    await mkdir(dirname(target), { recursive: true });
    await writeFile(target, bytes);
    totalPayloadBytes += bytes.byteLength;
  }
  return {
    uncompressedBytes: totalPayloadBytes,
    fileCount: files.size,
  };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [outDir, ...flags] = process.argv.slice(2);
  if (!outDir || flags.length > 1 || flags.some(flag => flag !== "--dev")) {
    throw new Error("Usage: node scripts/build-workbench.mjs <output-dir> [--dev]");
  }
  const report = await writeOwnedWorkbenchToDirectory(resolve(outDir), { minify: !flags.length });
  process.stdout.write(
    `${JSON.stringify({
      event: "owned-workbench-built",
      uncompressedBytes: report.uncompressedBytes,
      fileCount: report.fileCount,
    })}\n`,
  );
}
