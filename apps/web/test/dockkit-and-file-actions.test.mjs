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
} from "../src/kernel/dockkit.ts";
import { createFileTransferManager } from "../src/features/files/file-drag.ts";
import { bindInspectorDrag } from "../src/primitives/inspector-divider.ts";

test("an inspector gesture follows only its own pointer and ends at cancellation or release", () => {
  const handle = new EventTarget();
  const captures = [], movements = [];
  handle.setPointerCapture = id => captures.push(id);
  bindInspectorDrag(handle, start => move => movements.push(move.clientX - start.clientX));
  function send(type, pointerId, clientX, button = 0) {
    handle.dispatchEvent(Object.assign(new Event(type), {isPrimary:true, pointerId, clientX, button}));
  }
  send("pointerdown", 1, 40, 2);
  send("pointerdown", 2, 100);
  send("pointerdown", 3, 20);
  send("pointermove", 3, 30);
  send("pointerup", 3, 50);
  send("pointermove", 2, 90);
  send("pointercancel", 2, 80);
  send("pointermove", 2, 70);
  send("pointerdown", 4, 140);
  send("lostpointercapture", 4, 150);
  send("pointermove", 4, 160);
  send("pointerdown", 5, 10);
  send("pointerup", 5, 32);
  send("pointermove", 5, 80);
  assert.deepEqual(captures, [2,4,5]);
  assert.deepEqual(movements, [-10,22]);
});

test("workspace byte paths round-trip Unicode and preserve the distinction between bytes and text", () => {
  const path = "\uFEFFDocuments/笔记 1.txt";
  assert.equal(workspacePathText(workspacePathHex(path)), path);
  assert.equal(workspacePathText("ff"), null);
  assert.equal(workspacePathText("6162"), "ab");
  assert.equal(workspacePathHex("6162"), "36313632");
});

test("selecting the secondary inspector tab never shows the same tab twice", () => {
  const dock = createDockStore(1440);
  for (const select of [dock.toggleRight, dock.selectRightTab]) {
    dock.selectRightTab({kind:"builtin", tab:"tasks"});
    dock.toggleSplit();
    const review = {kind:"builtin", tab:"review"};
    assert.equal(dock.store.getSnapshot().secondaryTab, "review");
    select(review);
    const state = dock.store.getSnapshot();
    assert(state.rightOpen);
    assert.deepEqual(state.rightTab, review);
    assert.equal(state.secondaryTab, null);
  }
});

test("returning to Files cannot duplicate it after a browser or plugin disappears", () => {
  for (const leave of ["reset", "close", "uninstall"]) {
    const dock = createDockStore(1440);
    dock.selectRightTab({kind:"builtin", tab:"review"});
    dock.toggleSplit();
    assert.equal(dock.store.getSnapshot().secondaryTab, "files");
    if (leave === "uninstall") {
      dock.selectRightTab({kind:"plugin", key:"notes:panel"});
      dock.reconcilePluginTabs(new Set());
    } else {
      const id = dock.openBrowserTab();
      if (leave === "close") dock.closeBrowserTab(id);
      else dock.resetBrowserTabs([]);
    }
    const state = dock.store.getSnapshot();
    assert.deepEqual(state.rightTab, {kind:"builtin", tab:"files"});
    assert.equal(state.secondaryTab, null);
  }
});

test("the viewport takes priority over the floating inspector minimum size", () => {
  const rect = {x:500, y:600, width:800, height:600};
  for (const [width, height] of [[320, 640], [900, 240], [320, 220]]) {
    const box = clampFloatRect(rect, width, height);
    assert(box.x >= 8 && box.width > 0 && box.x + box.width <= width - 8);
    assert(box.y >= DOCK_FLOAT_TOP_CLEARANCE && box.height > 0 && box.y + box.height <= height - 8);
  }
});

test("dockkit supports multi-tab browser occurrences, bounded split, clamped float, and fullscreen", () => {
  const dock = createDockStore(1440);
  const id1 = dock.openBrowserTab();
  const id2 = dock.openBrowserTab();
  assert.equal(dock.store.getSnapshot().browserTabs.length, 2);
  assert.deepEqual(dock.store.getSnapshot().rightTab, { kind: "browser", id: id2 });

  const target = {kind:"https", title:"Docs Portal", url:"https://docs.example/"};
  assert.equal(dock.navigateBrowserTab(id2, target), true);
  const tabs = dock.store.getSnapshot().browserTabs;
  assert.equal(tabs.find(t => t.id === id2)?.target, target);
  assert.equal(dock.navigateBrowserTab(id2, {...target}), false);
  assert.equal(dock.store.getSnapshot().browserTabs, tabs);

  dock.toggleSplit();
  assert.equal(dock.store.getSnapshot().secondaryTab, "review");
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
  const before = dock.store.getSnapshot();
  dock.setFloatRect({ ...rect, x: -500 }, 1280, 800);
  assert.equal(dock.store.getSnapshot(), before);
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
