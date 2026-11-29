import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { desktopBridgeDescriptor } from "../wire-descriptors.mjs";

const webDir = dirname(fileURLToPath(new URL("../package.json", import.meta.url)));

test("desktop bridge descriptor matches rsi.desktop.bridge wire contract", async () => {
  const descriptor = await desktopBridgeDescriptor();
  assert.equal(descriptor.name, "rsi.desktop.bridge");
  assert.equal(typeof descriptor.version, "number");
  assert.ok(descriptor.version >= 1);
});

test("zero-WASM launcher bundle contains no WASM, Worker, or IndexedDB draft storage", async () => {
  for (const script of ["app.js", "build.mjs", "wire-descriptors.mjs"]) {
    const check = spawnSync(process.execPath, ["--check", join(webDir, script)], {
      encoding: "utf8",
    });
    assert.equal(check.status, 0, check.stderr);
  }
  const html = await readFile(join(webDir, "index.html"), "utf8");
  const appJs = await readFile(join(webDir, "app.js"), "utf8");
  const logo = await readFile(join(webDir, "public/logo.svg"), "utf8");

  assert.match(html, /<script type="module" src="\/app\.js"><\/script>/);
  assert.match(html, /href="\/logo\.svg"/);
  assert.doesNotMatch(html, /style=/i);

  assert.match(appJs, /\/api\/v2\/browser-bootstrap/);
  assert.match(appJs, /\/document\//);
  assert.doesNotMatch(appJs, /indexedDB|rsi-web-drafts|new Worker|\.wasm/i);
  assert.match(logo, /<svg\b/);
});
