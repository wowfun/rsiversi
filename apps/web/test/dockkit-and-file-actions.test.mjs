import { workspacePathHex, workspacePathText } from "../src/features/files/file-path.ts";
import assert from "node:assert/strict";
import test from "node:test";
import {
  clampFloatRect,
  clampSplitRatio,
  createDockStore,
  DOCK_FLOAT_TOP_CLEARANCE,
  DOCK_SPLIT_MAX_FRACTION,
  DOCK_SPLIT_MIN_FRACTION,
  DOCK_SPLIT_MIN_WIDTH,
} from "../src/kernel/dockkit.ts";
import { createFileTransferManager } from "../src/features/files/file-drag.ts";

test("workspace byte paths round-trip Unicode and preserve the distinction between bytes and text", () => {
  const path = "\uFEFFDocuments/笔记 1.txt";
  assert.equal(workspacePathText(workspacePathHex(path)), path);
  assert.equal(workspacePathText("ff"), null);
  assert.equal(workspacePathText("6162"), "ab");
  assert.equal(workspacePathHex("6162"), "36313632");
});

test("dockkit supports multi-tab browser occurrences, bounded split, clamped float, and fullscreen", () => {
  const dock = createDockStore(1440);
  const id1 = dock.openBrowserTab("https://one.example/");
  const id2 = dock.openBrowserTab("https://two.example/");
  assert.equal(dock.store.getSnapshot().browserTabs.length, 2);
  assert.deepEqual(dock.store.getSnapshot().rightTab, { kind: "browser", id: id2 });

  dock.updateBrowserTabTitle(id2, "Docs Portal");
  assert.equal(dock.store.getSnapshot().browserTabs.find(t => t.id === id2)?.title, "Docs Portal");

  // Room guard rejects split when width < DOCK_SPLIT_MIN_WIDTH.
  dock.toggleSplit({ kind: "builtin", tab: "review" }, DOCK_SPLIT_MIN_WIDTH - 10);
  assert.equal(dock.store.getSnapshot().secondaryTab, null);

  // Room guard admits split when width >= DOCK_SPLIT_MIN_WIDTH and clamps split ratio to [0.2, 0.8].
  dock.toggleSplit({ kind: "builtin", tab: "review" }, DOCK_SPLIT_MIN_WIDTH + 100);
  assert.deepEqual(dock.store.getSnapshot().secondaryTab, { kind: "builtin", tab: "review" });
  dock.setSplitRatio(0.05);
  assert.equal(dock.store.getSnapshot().splitRatio, DOCK_SPLIT_MIN_FRACTION);
  dock.setSplitRatio(0.95);
  assert.equal(dock.store.getSnapshot().splitRatio, DOCK_SPLIT_MAX_FRACTION);
  assert.equal(clampSplitRatio(Number.NaN), 0.5);

  // Floating clamps top >= 20px and keeps rect inside viewport.
  dock.toggleFloat(1280, 800);
  assert.equal(dock.store.getSnapshot().floatMode, true);
  dock.setFloatRect({ x: -100, y: 0, width: 500, height: 400 }, 1280, 800);
  const rect = dock.store.getSnapshot().floatRect;
  assert.ok(rect.y >= DOCK_FLOAT_TOP_CLEARANCE);
  assert.ok(rect.x >= 8 && rect.x + rect.width <= 1280);
  assert.equal(clampFloatRect({ x: 9999, y: -50, width: 400, height: 300 }, 1000, 600).y, DOCK_FLOAT_TOP_CLEARANCE);

  // Fullscreen clears float mode.
  dock.toggleFullscreen();
  assert.equal(dock.store.getSnapshot().fullscreen, true);
  assert.equal(dock.store.getSnapshot().floatMode, false);

  // Closing active browser tab falls back to remaining browser tab, then files.
  dock.closeBrowserTab(id2);
  assert.deepEqual(dock.store.getSnapshot().rightTab, { kind: "browser", id: id1 });
  dock.closeBrowserTab(id1);
  assert.deepEqual(dock.store.getSnapshot().rightTab, { kind: "builtin", tab: "files" });
});

test("FileTransferManager binds gesture tokens and revokes Blob URLs on cancel, drop, session switch, and unload", () => {
  let seq = 0;
  const revoked = [];
  const listeners = new Map();
  const mgr = createFileTransferManager({
    createObjectURL: () => `blob:test/${++seq}`,
    revokeObjectURL: url => revoked.push(url),
    addWindowListener: (ev, fn) => listeners.set(ev, fn),
    removeWindowListener: ev => listeners.delete(ev),
  });

  const data = new Map();
  const dt = {
    effectAllowed: "none",
    setData: (type, val) => data.set(type, val),
  };
  const token = mgr.beginDrag(
    {
      sessionId: "sess-1",
      path: "src/main.rs",
      name: "main.rs",
      mime: "text/plain",
      bytes: new TextEncoder().encode("fn main() {}"),
    },
    dt,
  );
  assert.equal(token.blobUrl, "blob:test/1");
  assert.equal(mgr.activeBlobUrlCount, 1);
  assert.equal(data.get("text/plain"), "@src/main.rs");
  assert.equal(data.get("DownloadURL"), "text/plain:main.rs:blob:test/1");

  // Wrong-session drop rejects and revokes.
  assert.equal(mgr.acceptDrop("sess-other"), null);
  assert.equal(mgr.activeBlobUrlCount, 0);
  assert.deepEqual(revoked, ["blob:test/1"]);

  // Session switch revokes an in-flight drag.
  mgr.beginDrag(
    { sessionId: "sess-1", path: "a.png", name: "a.png", mime: "image/png", bytes: new Uint8Array([1, 2]) },
    null,
  );
  assert.equal(mgr.activeBlobUrlCount, 1);
  mgr.onSessionChange("sess-2");
  assert.equal(mgr.activeBlobUrlCount, 0);
  assert.equal(mgr.getActive(), null);

  // pagehide revokes an in-flight drag.
  mgr.beginDrag(
    { sessionId: "sess-2", path: "b.txt", name: "b.txt", mime: "text/plain", bytes: new Uint8Array([3]) },
    null,
  );
  listeners.get("pagehide")?.(new Event("pagehide"));
  assert.equal(mgr.activeBlobUrlCount, 0);

  mgr.dispose();
  assert.equal(listeners.size, 0);
});
