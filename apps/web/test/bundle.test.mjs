import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import {
  MAXIMUM_WORKBENCH_GZIP_BYTES,
  MAXIMUM_WORKBENCH_TREE_BYTES,
  compileOwnedWorkbenchAssets,
  packWorkbenchTree,
} from "../scripts/build-workbench.mjs";
import { desktopBridgeDescriptor } from "../wire-descriptors.mjs";

const webDir = dirname(fileURLToPath(new URL("../package.json", import.meta.url)));

test("desktop bridge descriptor matches rsi.desktop.bridge v6 wire contract", async () => {
  const descriptor = await desktopBridgeDescriptor();
  assert.equal(descriptor.name, "rsi.desktop.bridge");
  assert.equal(descriptor.version, 6);
});

test("zero-WASM launcher bundle contains no WASM, Worker, or IndexedDB draft storage and supports Serve login", async () => {
  for (const script of ["app.js", "build.mjs", "wire-descriptors.mjs"]) {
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
  assert.match(html, /href="\/logo\.svg"/);
  assert.doesNotMatch(html, /style=/i);
  assert.match(css, /:root/);

  assert.match(appJs, /\/api\/v2\/browser-bootstrap/);
  assert.match(appJs, /\/api\/v2\/login/);
  assert.match(appJs, /\/document\//);
  assert.doesNotMatch(appJs, /indexedDB|rsi-web-drafts|new Worker|\.wasm/i);
  assert.match(logo, /<svg\b/);
});

test("owned workbench tree contains index.html, stylesheet, and module entry within size budgets", async () => {
  const files = await compileOwnedWorkbenchAssets({ minify: true });
  const packed = packWorkbenchTree(files);
  assert.equal(packed.tree.subarray(0, 8).toString("ascii"), "RSITREE1");
  assert.ok(packed.uncompressedBytes <= MAXIMUM_WORKBENCH_TREE_BYTES);
  assert.ok(packed.gzipBytes <= MAXIMUM_WORKBENCH_GZIP_BYTES);

  const headerLen = packed.tree.readUInt32LE(8);
  const header = JSON.parse(packed.tree.subarray(12, 12 + headerLen).toString("utf8"));
  assert.equal(header.format, 1);
  assert.ok(header.files.some(f => f.path === "index.html"));
  assert.ok(header.files.some(f => f.path.endsWith(".css")));
  assert.ok(header.files.some(f => f.path.endsWith(".js")));
});
