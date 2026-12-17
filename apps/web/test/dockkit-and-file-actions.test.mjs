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
import { fileBlob, saveFile } from "../src/features/files/file-actions.ts";
import { createFileTransferManager } from "../src/features/files/file-drag.ts";
import { createInspectorDrag } from "../src/primitives/inspector-divider.ts";

test("file saves write just the requested view and abort after a failed write or close", async () => {
  const frame = Uint8Array.of(11,12,13,14);
  const part = frame.subarray(1,3);
  const blob = fileBlob(part, "image/png");
  assert.equal(blob.type, "image/png");
  assert.deepEqual(new Uint8Array(await blob.arrayBuffer()), part);
  for (const [failure, expected] of [
    ["write", ["write", "abort"]],
    ["close", ["write", "close", "abort"]],
    [null, ["write", "close"]],
  ]) {
    const order = [];
    const failed = new Error("failed");
    const handle = {
      async createWritable() {
        return {
          async write(bytes) {
            order.push("write");
            assert.equal(bytes,part);
            if (failure === "write") throw failed;
          },
          async close() {
            order.push("close");
            if (failure === "close") throw failed;
          },
          async abort(reason) {
            assert.equal(reason,failed);
            order.push("abort");
          },
        };
      },
    };
    if (failure) await assert.rejects(saveFile(handle,part), failed);
    else await saveFile(handle,part);
    assert.deepEqual(order, expected);
  }
});

test("inspector handles share a gesture through early capture loss and release all listeners on exit", () => {
  const view = new EventTarget();
  const shields = new Set();
  const drag = createInspectorDrag({
    defaultView:view,
    createElement:() => ({remove() { shields.delete(this); }}),
    body:{append(el) { shields.add(el); }},
  });
  const captures = [], movements = [];
  const handles = [new EventTarget(), new EventTarget()];
  for (const handle of handles) {
    let captured;
    handle.setPointerCapture = id => { captures.push(id); captured = id; };
    handle.hasPointerCapture = id => id === captured;
    handle.releasePointerCapture = () => { captured = undefined; };
    drag.bind(handle, start => move => movements.push(move.clientX - start.clientX));
  }
  function send(target, type, pointerId, clientX, button = 0) {
    target.dispatchEvent(Object.assign(new Event(type), {isPrimary:true, pointerId, clientX, button}));
  }
  send(handles[0], "pointerdown", 1, 40, 2);
  send(handles[0], "pointerdown", 2, 100);
  send(handles[1], "pointerdown", 3, 20);
  send(view, "pointermove", 3, 30);
  send(view, "pointerup", 3, 50);
  assert.equal(shields.size, 1);
  send(view, "pointermove", 2, 90);
  send(view, "pointercancel", 2, 80);
  assert.equal(shields.size, 0);
  send(view, "pointermove", 2, 70);
  send(handles[1], "pointerdown", 4, 140);
  handles[1].releasePointerCapture(4);
  send(handles[1], "lostpointercapture", 4, 150);
  send(view, "pointermove", 4, 160);
  send(view, "pointerup", 4, 170);
  assert.equal(shields.size, 0);
  send(view, "pointermove", 4, 180);
  send(handles[0], "pointerdown", 5, 10);
  view.dispatchEvent(new Event("blur"));
  assert.equal(handles[0].hasPointerCapture(5), false);
  assert.equal(shields.size, 0);
  send(view, "pointerup", 5, 32);
  send(handles[1], "pointerdown", 5, 100);
  drag.cancel();
  assert.equal(handles[1].hasPointerCapture(5), false);
  assert.equal(shields.size, 0);
  send(view, "pointermove", 5, 200);
  assert.deepEqual(captures, [2,4,5,5]);
  assert.deepEqual(movements, [-10,20,30]);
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
