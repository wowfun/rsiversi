import assert from "node:assert/strict";
import test from "node:test";
import {
  MAXIMUM_WORKBENCH_GZIP_BYTES,
  MAXIMUM_WORKBENCH_TREE_BYTES,
  compileOwnedWorkbenchAssets,
  packWorkbenchTree,
} from "../scripts/build-workbench.mjs";
import { MuxFrameKind, decodeMuxFrame, encodeJsonPayload, encodeMuxFrame } from "../src/kernel/mux-client.ts";
import { SlotRegistry } from "../src/kernel/slots.ts";
import { MAXIMUM_DIFF_LINE_BYTES, StreamingDiffParser } from "../src/models/review-diff.ts";
import { sanitizeLinkHref } from "../src/plugins/markdown.ts";

test("owned workbench compiles within 4.0 MiB uncompressed / 1.2 MiB gzip budgets and produces valid RSITREE1", async () => {
  const files = await compileOwnedWorkbenchAssets({ minify: true });
  assert.ok(files.has("index.html"));
  const packed = packWorkbenchTree(files);
  assert.ok(packed.uncompressedBytes <= MAXIMUM_WORKBENCH_TREE_BYTES);
  assert.ok(packed.gzipBytes <= MAXIMUM_WORKBENCH_GZIP_BYTES);
  assert.equal(packed.tree.subarray(0, 8).toString("ascii"), "RSITREE1");
});

test("StreamingDiffParser handles cross-64KiB hunk assembly and truncates >256KiB lines safely", () => {
  const parser = new StreamingDiffParser();
  const header = "@@ -10,2 +10,3 @@ fn demo()\n";
  const normal = " unchanged\n-old\n+new1\n";
  const giant = `+${"Z".repeat(MAXIMUM_DIFF_LINE_BYTES + 4096)}\n+after_giant\n`;
  const combined = Buffer.from(header + normal + giant, "utf8");

  for (let offset = 0; offset < combined.byteLength; offset += 64 * 1024) {
    parser.pushChunk(combined.subarray(offset, offset + 64 * 1024));
  }
  const hunks = parser.finish();
  assert.equal(hunks.length, 1);
  assert.equal(hunks[0].truncation, "line_too_long");
  assert.ok(hunks[0].lines.some(l => l.truncated));
  assert.ok(hunks[0].lines.some(l => l.kind === "add" && l.text === "after_giant"));
});

test("MuxClient binary frame codec round-trips headers and payloads losslessly", () => {
  const header = encodeJsonPayload({ path: "/api/v2/rsi.session.api/43/session/recent/1/read" });
  const body = encodeJsonPayload({ limit: 25 });
  const encoded = encodeMuxFrame(MuxFrameKind.OpenCall, 42, header, body);
  const decoded = decodeMuxFrame(encoded);
  assert.equal(decoded.kind, MuxFrameKind.OpenCall);
  assert.equal(decoded.muxId, 42);
  assert.deepEqual(decoded.jsonBytes, header);
  assert.deepEqual(decoded.binaryBytes, body);
});

test("SlotRegistry isolates multi-instance contributions and invalidates stale action tokens on session switch", () => {
  const slots = new SlotRegistry();
  slots.setActiveSession("session-A");

  const validTokens = [];
  slots.register({
    id: "plugin.card",
    slot: "conversation.turn.renderer",
    pluginId: "sample-plugin",
    order: 10,
    render: (_el, ctx) => {
      validTokens.push({ instanceId: ctx.instanceId, check: ctx.isActionValid });
    },
  });

  const fakeContainer = () => ({
    replaceChildren() {},
    appendChild() {},
  });

  const contrib = slots.contributionsFor("conversation.turn.renderer")[0];
  assert.ok(contrib);
  const unmount1 = slots.mountContribution(contrib, fakeContainer(), "turn-1");
  const unmount2 = slots.mountContribution(contrib, fakeContainer(), "turn-2");

  assert.equal(validTokens.length, 2);
  assert.equal(validTokens[0].check(), true);
  assert.equal(validTokens[1].check(), true);

  // Unmounting instance 1 invalidates ONLY instance 1!
  unmount1();
  assert.equal(validTokens[0].check(), false);
  assert.equal(validTokens[1].check(), true);

  // Switching session invalidates ALL remaining action callbacks from session-A!
  slots.setActiveSession("session-B");
  assert.equal(validTokens[1].check(), false);
  unmount2();
});

test("sanitizeLinkHref blocks javascript: and data: URIs while admitting https: and mailto:", () => {
  assert.equal(sanitizeLinkHref("javascript:alert(1)"), null);
  assert.equal(sanitizeLinkHref("data:text/html,<script>alert(1)</script>"), null);
  assert.equal(sanitizeLinkHref("https://example.com/docs"), "https://example.com/docs");
  assert.equal(sanitizeLinkHref("mailto:dev@example.com"), "mailto:dev@example.com");
});

test("compiled ESM workbench modules link cleanly with zero missing exports", async () => {
  const { mkdir, mkdtemp, rm, writeFile } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { dirname, join } = await import("node:path");
  const { pathToFileURL } = await import("node:url");

  const temp = await mkdtemp(join(tmpdir(), "rsi-web-esm-link-"));
  try {
    const files = await compileOwnedWorkbenchAssets({ minify: false });
    for (const [rel, buf] of files) {
      const dest = join(temp, rel);
      await mkdir(dirname(dest), { recursive: true });
      await writeFile(dest, buf);
    }
    for (const [rel] of files) {
      if (!rel.endsWith(".js") || rel === "assets/main.js") continue;
      const mod = await import(pathToFileURL(join(temp, rel)).href);
      assert.ok(mod && typeof mod === "object", `linked ${rel}`);
    }
  } finally {
    await rm(temp, { recursive: true, force: true });
  }
});
