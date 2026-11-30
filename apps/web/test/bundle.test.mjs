import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { gunzipSync } from "node:zlib";
import { desktopBridgeDescriptor } from "../wire-descriptors.mjs";

const webDir = dirname(fileURLToPath(new URL("../package.json", import.meta.url)));

test("desktop bridge descriptor matches rsi.desktop.bridge wire contract", async () => {
  const descriptor = await desktopBridgeDescriptor();
  assert.equal(descriptor.name, "rsi.desktop.bridge");
  assert.equal(typeof descriptor.version, "number");
  assert.ok(descriptor.version >= 1);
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

test("vendored DSH workbench payload tree matches provenance digests and contains frontend index", async () => {
  const vendorDir = join(webDir, "vendor/dsh");
  const provenance = JSON.parse(await readFile(join(vendorDir, "provenance.json"), "utf8"));
  const gz = await readFile(join(vendorDir, "workbench.tree.gz"));
  const sha = buf => createHash("sha256").update(buf).digest("hex");
  assert.equal(sha(gz), provenance.archive_sha256);
  const tree = gunzipSync(gz);
  assert.equal(tree.length, provenance.uncompressed_bytes);
  assert.equal(sha(tree), provenance.tree_sha256);
  assert.equal(tree.subarray(0, 8).toString("ascii"), "RSITREE1");
  const headerLen = tree.readUInt32LE(8);
  assert.equal(sha(tree.subarray(0, 12 + headerLen)), provenance.index_digest);
  const header = JSON.parse(tree.subarray(12, 12 + headerLen).toString("utf8"));
  assert.equal(header.files.length, provenance.file_count);
  assert.ok(
    header.files.some(f => f.path === "node_modules/@deepseek-ai/dsh-web-frontend/dist/index.html"),
  );
  assert.ok(
    header.files.some(f => f.path === "node_modules/@deepseek-ai/dsh-client-modules/package.json"),
  );
});
