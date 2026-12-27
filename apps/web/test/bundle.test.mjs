import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtemp, readFile, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import {
  compileOwnedWorkbenchAssets,
  writeOwnedWorkbenchToDirectory,
} from "../scripts/build-workbench.mjs";

const webDir = dirname(fileURLToPath(new URL("../package.json", import.meta.url)));

test("zero-WASM launcher bundle contains no WASM, Worker, or IndexedDB draft storage and builds without Cargo", async () => {
  for (const script of ["app.js", "build.mjs"]) {
    const check = spawnSync(process.execPath, ["--check", join(webDir, script)], {
      encoding: "utf8",
    });
    assert.equal(check.status, 0, check.stderr);
  }
  const html = await readFile(join(webDir, "index.html"), "utf8");
  const css = await readFile(join(webDir, "launcher.css"), "utf8");
  const appJs = await readFile(join(webDir, "app.js"), "utf8");
  const logo = await readFile(join(webDir, "public/logo.svg"), "utf8");

  assert.match(html, /<script type="module" src="\/app\.js"><\/script>/);
  assert.match(html, /href="\/launcher\.css"/);
  assert.match(html, /href="\/assets\/workbench\.css"/);
  assert.doesNotMatch(html, /(?:href|src)="\/assets\/workbench\.js"/);
  assert.match(html, /href="\/logo\.svg"/);
  assert.doesNotMatch(html, /style=/i);
  assert.match(css, /:root/);

  assert.match(appJs, /\/api\/v2\/browser-bootstrap/);
  assert.match(appJs, /\/api\/v2\/login/);
  assert.match(appJs, /\/assets\/workbench\.js/);
  assert.match(appJs, /rsi-authenticated-bootstrap/);
  assert.doesNotMatch(appJs, /indexedDB|rsi-web-drafts|new Worker|\.wasm/i);
  assert.match(logo, /<svg\b/);
});

test("release workbench loads one JavaScript shell and stylesheet with source maps", async () => {
  const files = await compileOwnedWorkbenchAssets({ minify: true, releaseVersion: '1.2.3+"test&<build' });
  assert.ok(files.has("index.html"));
  assert.match(files.get("index.html").toString(), /data-rsi-version="1\.2\.3\+&quot;test&amp;&lt;build"/);
  assert.ok(files.has("assets/workbench.css"));
  const jsAssets = [...files.keys()].filter(path => path.endsWith(".js")).sort();
  for (const required of [
    "assets/chat-import.js",
    "assets/preview-layout.js",
    "assets/preview-xls.js",
    "assets/workbench.js",
  ]) {
    assert.ok(jsAssets.includes(required), `missing expected JS asset ${required} in ${JSON.stringify(jsAssets)}`);
  }
  const chunkAssets = jsAssets.filter(path => path.startsWith("assets/chunks/"));
  for (const prefix of ["katex-", "local-preview-", "models-settings-", "workspace-files-"]) {
    assert.ok(
      chunkAssets.some(path => path.startsWith(`assets/chunks/${prefix}`)),
      `missing expected lazy chunk ${prefix}* in ${JSON.stringify(chunkAssets)}`,
    );
  }
  assert.ok(
    jsAssets.every(path =>
      [
        "assets/chat-import.js",
        "assets/preview-layout.js",
        "assets/preview-xls.js",
        "assets/workbench.js",
      ].includes(path) || path.startsWith("assets/chunks/"),
    ),
    `unexpected top-level JS asset in ${JSON.stringify(jsAssets)}`,
  );
  assert.doesNotMatch(files.get("index.html").toString(), /chat-import|preview-xls|katex|local-preview|models-settings/);
  const notices = files.get("assets/THIRD_PARTY_NOTICES.md").toString();
  const license = "chat-import-LICENSE.txt";
  assert.ok(notices.includes(license));
  assert.deepEqual(files.get("assets/" + license), await readFile(join(webDir, "node_modules/unzipit/LICENSE.md")));
  const archive = JSON.parse(files.get("assets/chat-import.js.map"));
  assert.ok(archive.sources.some(path => path.includes("unzipit/")));
  const shell = JSON.parse(files.get("assets/workbench.js.map"));
  assert.ok(!shell.sources.some(path => /(?:unzipit|katex|dompurify|fflate|saxes)\//.test(path)));
  assert.ok(!shell.sources.some(path => path.includes("models-settings.ts") || path.includes("local-preview.js")));
  assert.ok(!shell.sources.some(path => /plugins\/(?:workspace-files|document-preview|review-lines)\.ts$/.test(path)));
  const inlinePreview = chunkAssets.find(path => path.startsWith("assets/chunks/local-preview-"));
  const viewer = JSON.parse(files.get(`${inlinePreview}.map`));
  assert.ok(!viewer.sources.some(path => /dompurify\/|preview-frame\.js$/.test(path)));
  const parser = chunkAssets.find(path => path.startsWith("assets/chunks/markdown-grammar-"));
  const grammar = JSON.parse(files.get(`${parser}.map`));
  assert.ok(grammar.sources.some(path => path.includes("marked/")), "the parser entry carries the lexer in a single request");
  assert.ok(!shell.sources.some(path => /(?:marked|entities)\//.test(path)));
  const katexChunk = chunkAssets.find(path => path.startsWith("assets/chunks/katex-"));
  const math = JSON.parse(files.get(`${katexChunk}.map`));
  assert.ok(math.sources.some(path => path.includes("katex/")));
  assert.match(files.get("assets/markdown-LICENSE.txt").toString(), /katex/i);
  const preview = JSON.parse(files.get("assets/preview-layout.js.map"));
  for (const library of ["pdf-parser.js","openxml-sheet.js"]) assert.ok(preview.sources.some(path => path.includes(library)));
  const xlsMap = JSON.parse(files.get("assets/preview-xls.js.map"));
  assert.equal(xlsMap.version, 3);
  assert.ok(xlsMap.sources.some(path => path.includes("xlsx/")));
  assert.ok(!xlsMap.sources.some(path => /openxml-|delimited-|pdf-parser|fflate|saxes/.test(path)));
  const licenses = files.get("assets/preview-sheet-LICENSE.txt").toString();
  for (const name of ["dompurify", "fflate", "xlsx", "saxes", "xmlchars"]) assert.ok(licenses.includes(name));
  for (const path of ["assets/workbench.js", "assets/workbench.css"]) {
    assert.ok(files.get("index.html").toString().includes(`/document/${path}`));
    assert.equal(JSON.parse(files.get(`${path}.map`).toString()).version, 3);
  }

  const out = await mkdtemp(join(tmpdir(), "rsi-web-open-build-"));
  try {
    const report = await writeOwnedWorkbenchToDirectory(out, { minify: true });
    assert.equal(report.fileCount, files.size);
    assert.ok(report.uncompressedBytes > 0);
    assert.equal((await stat(join(out, "document/index.html"))).isFile(), true);
    assert.doesNotMatch(await readFile(join(out, "document/index.html"), "utf8"), /data-rsi-version/);
    assert.equal((await stat(join(out, "document/assets/workbench.js"))).isFile(), true);
    assert.equal((await stat(join(out, "assets/workbench.js"))).isFile(), true);
    assert.equal((await stat(join(out, "assets/workbench.css"))).isFile(), true);
  } finally {
    await rm(out, { recursive: true, force: true });
  }
});
