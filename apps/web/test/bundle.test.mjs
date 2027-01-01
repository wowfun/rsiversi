import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { hash } from "node:crypto";
import { mkdtemp, readFile, rm, stat } from "node:fs/promises";
import { SourceMap } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join, posix } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import {
  compileOwnedWorkbenchAssets,
  localPreviewDocument,
  writeOwnedWorkbenchToDirectory,
} from "../scripts/build-workbench.mjs";

const webDir = dirname(fileURLToPath(new URL("../package.json", import.meta.url)));

function checkBrandFont(files, styles) {
  const fonts = [...files.keys()].filter(path => /\/montserrat-.*\.woff2$/.test(path));
  assert.deepEqual(fonts, ["assets/montserrat-medium.woff2"]);
  assert.ok(files.has("assets/Montserrat-OFL.txt"));
  assert.match(styles, /@font-face\s*\{[^}]*montserrat-medium\.woff2[^}]*font-weight:\s*500/);
}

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
  assert.doesNotMatch(html, /(?:href|src)="\/(?:document\/)?assets\/workbench\.(?:js|css)"/);
  assert.match(html, /href="\/logo\.svg"/);
  assert.doesNotMatch(html, /style=/i);
  assert.match(css, /:root/);

  assert.match(appJs, /\/api\/v2\/browser-bootstrap/);
  assert.match(appJs, /\/api\/v2\/login/);
  assert.match(appJs, /\/document\/assets\/workbench\.js/);
  assert.match(appJs, /\/document\/assets\/workbench\.css/);
  assert.match(appJs, /rsi-authenticated-bootstrap/);
  assert.doesNotMatch(appJs, /indexedDB|rsi-web-drafts|new Worker|\.wasm/i);
  assert.match(logo, /<svg\b/);
});

test("the HTML and XLS frame excludes inline document controls", async () => {
  const frame = await localPreviewDocument();
  assert.match(frame, /html-sandbox-host/);
  assert.match(frame, /sheet-toolbar/);
  assert.match(frame, /<style>[^<]*\.source-find/);
  assert.doesNotMatch(frame, /@import\b|<link\b/);
  assert.doesNotMatch(frame, /img-stage|is-panning|md-frontmatter|md-chunk|md-tail-sentinel|ooxml-page|pdf-page/);
  assert.doesNotMatch(frame, /sourcePosition|textActions|wrap-source|sourceCopy|rsi-copy-source|rotateLeft|pageNotice|frontmatter/);
});

test("development workbench keeps shared preview styles in the shell", async () => {
  const files = await compileOwnedWorkbenchAssets();
  const styles = files.get("assets/workbench.css").toString();
  checkBrandFont(files, styles);
  assert.match(styles, /\.source-find/);
  assert.match(styles, /\.sheet-toolbar/);
  assert.doesNotMatch(styles, /@import\b/);
  assert.ok(files.has("assets/vendor/local-preview.js"));
  assert.match(files.get("assets/kernel/i18n.js").toString(), /import\("\.\/i18n-zh\.js"\)/);
  assert.ok(files.has("assets/kernel/i18n-zh.js"));
});

test("release workbench loads one JavaScript shell and stylesheet with source maps", async () => {
  const files = await compileOwnedWorkbenchAssets({ minify: true, releaseVersion: '1.2.3+"test&<build' });
  assert.ok(files.has("index.html"));
  assert.match(files.get("index.html").toString(), /data-rsi-version="1\.2\.3\+&quot;test&amp;&lt;build"/);
  assert.ok(files.has("assets/workbench.css"));
  const styles = files.get("assets/workbench.css").toString();
  checkBrandFont(files, styles);
  assert.match(styles, /\.source-find/);
  assert.doesNotMatch(styles, /@import\b/);
  assert.equal(files.has("assets/icons.svg"), false, "workbench controls own their inline SVGs");
  const jsAssets = [...files.keys()].filter(path => path.endsWith(".js")).sort();
  for (const required of [
    "assets/chat-import.js",
    "assets/preview-layout.js",
    "assets/preview-xls.js",
    "assets/workbench.js",
    "assets/kernel/i18n-zh.js",
  ]) {
    assert.ok(jsAssets.includes(required), `missing expected JS asset ${required} in ${JSON.stringify(jsAssets)}`);
  }
  const maps = new Map();
  const linked = new Set();
  for (const path of [...jsAssets, "assets/workbench.css"]) {
    const code = files.get(path).toString();
    const link = path.endsWith(".css")
      ? /\/\*# sourceMappingURL=(sha256-[0-9a-f]{64}\.map) \*\/\s*$/
      : /\/\/# sourceMappingURL=(sha256-[0-9a-f]{64}\.map)\s*$/;
    const name = link.exec(code)?.[1];
    assert.ok(name, `missing relative map link in ${path}`);
    const mapPath = posix.join(posix.dirname(path), name);
    linked.add(mapPath);
    const bytes = files.get(mapPath);
    assert.equal(name, `sha256-${hash("sha256", bytes)}.map`);
    const map = JSON.parse(bytes);
    assert.equal(map.version, 3);
    maps.set(path, map);
  }
  assert.deepEqual(linked, new Set([...files.keys()].filter(path => path.endsWith(".map"))));
  assert.ok(maps.get("assets/workbench.css").sources.some(source => source.endsWith("viewers/preview.css")));
  assert.match(files.get("assets/workbench.js").toString(), /import\("\.\/kernel\/i18n-zh\.js"\)/);
  const chunkAssets = jsAssets.filter(path => path.startsWith("assets/chunks/"));
  for (const prefix of ["katex-", "local-preview-", "models-settings-", "workspace-files-", "directory-browser-"]) {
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
        "assets/kernel/i18n-zh.js",
      ].includes(path) || path.startsWith("assets/chunks/"),
    ),
    `unexpected top-level JS asset in ${JSON.stringify(jsAssets)}`,
  );
  assert.doesNotMatch(files.get("index.html").toString(), /chat-import|preview-xls|katex|local-preview|models-settings/);
  const notices = files.get("assets/THIRD_PARTY_NOTICES.md").toString();
  const license = "chat-import-LICENSE.txt";
  assert.ok(notices.includes(license));
  assert.deepEqual(files.get("assets/" + license), await readFile(join(webDir, "node_modules/unzipit/LICENSE.md")));
  const archive = maps.get("assets/chat-import.js");
  assert.ok(archive.sources.some(path => path.includes("unzipit/")));
  const shell = maps.get("assets/workbench.js");
  assert.ok(!shell.sources.some(path => /(?:unzipit|katex|dompurify|fflate|saxes)\//.test(path)));
  assert.ok(!shell.sources.some(path => /plugins\/(?:plugin-market|plugin-detail|plugin-configuration)\.ts$/.test(path)), "package management loads with Plugins");
  const plugins = chunkAssets.find(path => path.startsWith("assets/chunks/plugin-workspace-"));
  const schedules = chunkAssets.find(path => path.startsWith("assets/chunks/schedule-workspace-"));
  for (const [chunk, artwork] of [[plugins, "plugin-artwork-subagent"], [schedules, "reminders-empty"]]) {
    assert.ok(!files.get("assets/workbench.js").includes(artwork), `${artwork} stays out of startup`);
    assert.ok(files.get(chunk).includes(artwork), `${artwork} loads with its view`);
  }
  for (const operation of ["configuration/plugins/", "profile-leaves/", "enhancements/catalog/"]) {
    assert.ok(!files.get("assets/workbench.js").includes(operation), `${operation} must stay out of startup`);
    assert.ok(files.get(plugins).includes(operation), `${operation} loads with Plugins`);
  }
  assert.ok(!shell.sources.some(path => path.includes("models-settings.ts") || path.includes("local-preview.js")));
  const models = chunkAssets.find(path => path.startsWith("assets/chunks/models-settings-"));
  // The generated position must include any imports that the linker emits.
  const operation = "providers/replace/1/mutation";
  const emitted = files.get(models).toString();
  const index = emitted.indexOf(operation);
  assert.ok(index >= 0);
  const lines = emitted.slice(0, index).split("\n");
  const payload = maps.get(models);
  const origin = new SourceMap(payload).findEntry(lines.length - 1, lines.at(-1).length);
  assert.ok(origin.originalSource.endsWith("models/provider-actions.ts"));
  const source = payload.sourcesContent[payload.sources.indexOf(origin.originalSource)];
  assert.ok(source.split("\n")[origin.originalLine].includes(operation),
    `provider replacement points at the wrong TypeScript line ${origin.originalLine + 1}`);
  for (const marker of ["deepseek-v4-pro", "providers/quota/", "providers/discover/", "providers/replace/", "providers/remove/"]) {
    assert.ok(!files.get("assets/workbench.js").includes(marker), `${marker} must stay out of startup`);
    assert.ok(files.get(models).includes(marker), `${marker} loads with Models`);
  }
  assert.ok(files.get(models).includes("provider-credentials/"), "Provider key changes load with Models");
  assert.ok(!shell.sources.some(path => /plugins\/(?:workspace-files|document-preview|review-lines|directory-browser)\.ts$/.test(path)));
  assert.ok(shell.sources.some(path => path.endsWith("/standard-view.ts")));
  assert.ok(shell.sources.some(path => path.endsWith("/tool-output.ts")), "Tool summaries render with their rows");
  assert.ok(!shell.sources.some(path => /\/(?:session-surfaces-view|plugin-sandbox-host)\.ts$/.test(path)),
    "standard views leave live plugin execution unloaded");
  const inlinePreview = chunkAssets.find(path => path.startsWith("assets/chunks/local-preview-"));
  assert.doesNotMatch(files.get(inlinePreview).toString(), /html-sandbox-host|preview-parser|staticSafe|scripted:/);
  const viewer = maps.get(inlinePreview);
  assert.ok(!viewer.sources.some(path => /dompurify\/|preview-frame\.js$/.test(path)));
  const parser = chunkAssets.find(path => path.startsWith("assets/chunks/markdown-grammar-"));
  const grammar = maps.get(parser);
  assert.ok(grammar.sources.some(path => path.includes("marked/")), "the parser entry carries the lexer in a single request");
  assert.ok(!shell.sources.some(path => /(?:marked|entities)\//.test(path)));
  assert.ok(grammar.sources.some(path => path.endsWith("/site-hosts.ts")));
  assert.ok(![...shell.sources, ...grammar.sources].some(path => path.endsWith("/site-glyph.ts")),
    "site artwork stays out of ordinary Markdown");
  const katexChunk = chunkAssets.find(path => path.startsWith("assets/chunks/katex-"));
  const math = maps.get(katexChunk);
  assert.ok(math.sources.some(path => path.includes("katex/")));
  assert.match(files.get("assets/markdown-LICENSE.txt").toString(), /katex/i);
  const preview = maps.get("assets/preview-layout.js");
  for (const library of ["pdf-parser.js","openxml-sheet.js"]) assert.ok(preview.sources.some(path => path.includes(library)));
  const xlsMap = maps.get("assets/preview-xls.js");
  assert.equal(xlsMap.version, 3);
  assert.ok(xlsMap.sources.some(path => path.includes("xlsx/")));
  assert.ok(!xlsMap.sources.some(path => /openxml-|delimited-|pdf-parser|fflate|saxes/.test(path)));
  const licenses = files.get("assets/preview-sheet-LICENSE.txt").toString();
  for (const name of ["dompurify", "fflate", "xlsx", "saxes", "xmlchars"]) assert.ok(licenses.includes(name));
  for (const path of ["assets/workbench.js", "assets/workbench.css"]) {
    assert.ok(files.get("index.html").toString().includes(`/document/${path}`));
  }

  const out = await mkdtemp(join(tmpdir(), "rsi-web-open-build-"));
  try {
    const report = await writeOwnedWorkbenchToDirectory(out, { minify: true });
    assert.equal(report.fileCount, files.size);
    assert.ok(report.uncompressedBytes > 0);
    assert.equal((await stat(join(out, "document/index.html"))).isFile(), true);
    assert.doesNotMatch(await readFile(join(out, "document/index.html"), "utf8"), /data-rsi-version/);
    assert.equal((await stat(join(out, "document/assets/workbench.js"))).isFile(), true);
    assert.equal((await stat(join(out, "document/assets/workbench.css"))).isFile(), true);
    await assert.rejects(stat(join(out, "assets")), {code: "ENOENT"});
    for (const path of linked) {
      assert.deepEqual(await readFile(join(out, "document", path)), files.get(path));
    }
  } finally {
    await rm(out, { recursive: true, force: true });
  }
});
