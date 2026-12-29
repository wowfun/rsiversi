import { workspacePathHex, workspacePathText } from "../src/features/files/file-path.ts";
import assert from "node:assert/strict";
import test from "node:test";
import {
  clampFloatRect,
  clampSplitRatio,
  maxInspectorWidth,
  maxSidebarWidth,
  createDockStore,
  DOCK_FLOAT_TOP_CLEARANCE,
  DOCK_SPLIT_MAX_FRACTION,
  DOCK_SPLIT_MIN_FRACTION,
} from "../src/kernel/dockkit.ts";
import { fileBlob, saveFile } from "../src/features/files/file-actions.ts";
import { inspectorTabTitle } from "../src/plugins/inspector-tabs.ts";
import { createFileTransferManager } from "../src/features/files/file-drag.ts";
import { createPanelDrag } from "../src/primitives/inspector-divider.ts";

test("file tabs distinguish repeated names with the shortest relative suffix", () => {
  const item = textPath => ({id:textPath, type:"file",path:workspacePathHex(textPath),textPath,name:"index.ts"});
  const first = item("common/one/src/index.ts");
  const second = item("common/two/src/index.ts");
  const root = item("index.ts");
  const bytes = {id:"raw",type:"file",path:"ff",textPath:null,name:"�"};
  const labels = (...documents) => documents.map(({id}) => inspectorTabTitle({kind:"document",id},{documents}));
  assert.deepEqual(labels(first,bytes), ["index.ts","�"]);
  assert.deepEqual(labels(first,root), ["src/index.ts","index.ts"]);
  assert.deepEqual(labels(first,second,root), ["one/src/index.ts","two/src/index.ts","index.ts"]);
  assert.deepEqual(labels(root,second,first), ["index.ts","two/src/index.ts","one/src/index.ts"]);
  const plain = item("src/index.ts");
  assert.deepEqual(labels(first,plain,item("lib/mysrc/index.ts")),
    ["one/src/index.ts","src/index.ts","mysrc/index.ts"]);
  const tail = "s/".repeat(1800) + "index.ts";
  assert.deepEqual(labels(item("a/" + tail),item("b/" + tail)), ["a/" + tail,"b/" + tail]);
});

test("navigation resizing leaves room for content and for a visible inline inspector", () => {
  assert.equal(maxSidebarWidth(520,false),280);
  assert.equal(maxSidebarWidth(640,false),400);
  assert.equal(maxSidebarWidth(900,true),420);
  assert.equal(maxSidebarWidth(1100,true),400);
  assert.equal(maxInspectorWidth(1100,400),300);
  assert.equal(maxSidebarWidth(1100,false),420);
  assert.equal(maxSidebarWidth(1600,true),420);
});

test("Save As streams the original view and aborts the destination after an interrupted read", async context => {
  const part = Uint8Array.of(11,12,13,14).subarray(1,3);
  const blob = fileBlob(part, "image/png");
  assert.equal(blob.type, "image/png");
  assert.deepEqual(new Uint8Array(await blob.arrayBuffer()), part);
  const failed = new Error("read interrupted");
  let interrupt = false;
  context.mock.method(globalThis, "fetch", async (url, {mode,redirect}) => {
    assert.equal(mode,"same-origin");
    assert.equal(redirect,"error");
    assert.equal(url,"/api/v2/session-file");
    return new Response(new ReadableStream({
      start(source) { source.enqueue(part); },
      pull(source) { if (interrupt) source.error(failed); else source.close(); },
    }));
  });
  for (interrupt of [false,true]) {
    const order = [];
    const handle = {async createWritable() {
      return new WritableStream({
        write(bytes) { order.push("write"); assert.deepEqual(bytes,part); },
        close() { order.push("close"); },
        abort(reason) { assert.equal(reason,failed); order.push("abort"); },
      });
    }};
    const result = saveFile(handle,"/api/v2/session-file",new AbortController().signal);
    if (interrupt) await assert.rejects(result,failed);
    else await result;
    assert.deepEqual(order,["write",interrupt?"abort":"close"]);
  }
});

test("inspector handles share a gesture through early capture loss and release all listeners on exit", () => {
  const view = new EventTarget();
  const shields = new Set();
  const drag = createPanelDrag({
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
    assert.deepEqual(dock.store.getSnapshot().secondaryTab, review);
    select(review);
    const state = dock.store.getSnapshot();
    assert(state.rightOpen);
    assert.deepEqual(state.rightTab, review);
    assert.equal(state.secondaryTab, null);
  }
});

test("closing or removing an active browser or plugin tab preserves the secondary file pane", () => {
  for (const leave of ["reset", "close", "uninstall"]) {
    const dock = createDockStore(1440);
    dock.selectRightTab({kind:"builtin", tab:"review"});
    dock.toggleSplit();
    assert.deepEqual(dock.store.getSnapshot().secondaryTab, {kind:"builtin", tab:"files"});
    if (leave === "uninstall") {
      dock.selectRightTab({kind:"plugin", key:"notes:panel"});
      dock.reconcilePluginTabs(new Set());
    } else {
      const id = dock.openBrowserTab();
      if (leave === "close") dock.closeTab({ kind:"browser", id });
      else dock.resetBrowserTabs([]);
    }
    const state = dock.store.getSnapshot();
    assert.deepEqual(state.rightTab, {kind:"builtin", tab:"review"});
    assert.deepEqual(state.secondaryTab, {kind:"builtin", tab:"files"});
    dock.selectRightTab({kind:"builtin",tab:"files"});
    assert.equal(dock.store.getSnapshot().secondaryTab, null);
  }
});

test("dynamic right dock starts on Start, replaces Start on selection, and collapses on sole non-Start tab close", () => {
  const dock = createDockStore(1440);
  assert.deepEqual(dock.store.getSnapshot().openTabs, [{kind:"builtin", tab:"guide"}]);
  dock.selectRightTab({kind:"builtin", tab:"files"});
  assert.deepEqual(dock.store.getSnapshot().openTabs, [{kind:"builtin", tab:"files"}]);
  dock.selectRightTab({kind:"builtin", tab:"guide"});
  assert.deepEqual(dock.store.getSnapshot().openTabs, [
    {kind:"builtin", tab:"files"},
    {kind:"builtin", tab:"guide"},
  ]);
  dock.selectRightTab({kind:"builtin", tab:"terminal"});
  assert.deepEqual(dock.store.getSnapshot().openTabs, [
    {kind:"builtin", tab:"files"},
    {kind:"builtin", tab:"terminal"},
  ]);
  dock.closePeerTabs({kind:"builtin", tab:"terminal"},"others");
  assert.deepEqual(dock.store.getSnapshot().openTabs, [{kind:"builtin", tab:"terminal"}]);
  dock.closeTab({kind:"builtin", tab:"terminal"});
  assert.equal(dock.store.getSnapshot().rightOpen, false);
  assert.deepEqual(dock.store.getSnapshot().openTabs, [{kind:"builtin", tab:"guide"}]);
  assert.deepEqual(dock.store.getSnapshot().rightTab, {kind:"builtin", tab:"guide"});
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
  dock.navigateBrowserTab(id2, target);
  const tabs = dock.store.getSnapshot().browserTabs;
  assert.equal(tabs.find(t => t.id === id2)?.target, target);
  dock.navigateBrowserTab(id2, {...target});
  assert.equal(dock.store.getSnapshot().browserTabs, tabs);

  dock.toggleSplit();
  assert.deepEqual(dock.store.getSnapshot().secondaryTab, {kind:"builtin", tab:"review"});
  dock.setSplitRatio(0.05);
  assert.equal(dock.store.getSnapshot().splitRatio, DOCK_SPLIT_MIN_FRACTION);
  dock.setSplitRatio(0.95);
  assert.equal(dock.store.getSnapshot().splitRatio, DOCK_SPLIT_MAX_FRACTION);
  assert.equal(clampSplitRatio(Number.NaN), 0.5);

  // Floating clamps top >= 20px and keeps rect inside viewport.
  dock.syncViewportWidth(1280, 800);
  const tab = dock.store.getSnapshot().rightTab;
  dock.floatTab(tab);
  assert.equal(dock.store.getSnapshot().floating.length, 1);
  dock.setFloatRect(tab, { x: -100, y: 0, width: 500, height: 400 });
  const rect = dock.store.getSnapshot().floating[0].rect;
  assert.ok(rect.y >= DOCK_FLOAT_TOP_CLEARANCE);
  assert.ok(rect.x >= 8 && rect.x + rect.width <= 1280);
  const before = dock.store.getSnapshot();
  dock.setFloatRect(tab, { ...rect, x: -500 });
  assert.equal(dock.store.getSnapshot(), before);
  assert.equal(clampFloatRect({ x: 9999, y: -50, width: 400, height: 300 }, 1000, 600).y, DOCK_FLOAT_TOP_CLEARANCE);

  // Fullscreen does not discard the independent floating window.
  dock.toggleFullscreen();
  assert.equal(dock.store.getSnapshot().fullscreen, true);
  assert.equal(dock.store.getSnapshot().floating.length, 1);
  dock.dockTab(tab);

  // Closing browser tabs promotes the split review before returning to Start.
  dock.closeTab({ kind:"browser", id:id2 });
  assert.deepEqual(dock.store.getSnapshot().rightTab, { kind: "browser", id: id1 });
  dock.closeTab({ kind:"browser", id:id1 });
  assert.deepEqual(dock.store.getSnapshot().rightTab, {kind:"builtin",tab:"review"});
  dock.closeTab(dock.store.getSnapshot().rightTab);
  assert.deepEqual(dock.store.getSnapshot().rightTab, { kind: "builtin", tab: "guide" });
});

test("file drag accepts only the current gesture in its session", async t => {
  const win = new EventTarget();
  const transfers = createFileTransferManager(win);
  const blobs = [];
  const revoked = [];
  t.mock.method(URL, "createObjectURL", blob => "blob:test/" + blobs.push(blob));
  t.mock.method(URL, "revokeObjectURL", url => revoked.push(url));

  const start = (bytes, source = new EventTarget()) => {
    const data = new Map([["text/plain", "stale"]]);
    const transfer = {
      items: {clear: () => data.clear()},
      get types() { return [...data.keys()]; },
      setData: (type, value) => data.set(type, value),
      getData: type => data.get(type) ?? "",
    };
    const blob = bytes && fileBlob(bytes, "text/plain");
    transfers.beginDrag(source, transfer, {
      sessionId: "a", path: "src/main.rs", name: "main.rs", blob,
    });
    if (blob) assert.equal(blobs.at(-1), blob, "drag export uses the owner's immutable file");
    assert.equal(transfer.effectAllowed, "copy");
    assert.equal(transfers.canDrop(transfer), true);
    return transfer;
  };
  const source = new EventTarget();
  const first = start(undefined, source);
  assert.deepEqual(first.types, ["application/x-rsi-workspace-file"]);
  assert.equal(transfers.canDrop({types: ["text/plain"]}), false);
  const data = Uint8Array.of(1, 2, 3);
  const next = start(data.subarray(1));
  assert.equal(next.getData("DownloadURL"), "text/plain:main.rs:blob:test/1");
  assert.deepEqual(new Uint8Array(await blobs[0].arrayBuffer()), data.subarray(1));
  source.dispatchEvent(new Event("dragend"));
  assert.equal(transfers.acceptDrop("a", first), undefined);
  assert.equal(transfers.acceptDrop("a", next), "src/main.rs");
  assert.equal(transfers.acceptDrop("a", next), undefined);
  assert.equal(transfers.canDrop(next), false);
  assert.equal(transfers.canDrop({types: ["Files"]}), false);
  const session = {sourceSessionId:"other",label:"Review"};
  const fromRow = start();
  transfers.beginDrag(new EventTarget(),fromRow,session);
  assert.equal(fromRow.types.length,1);
  assert(!fromRow.getData(fromRow.types[0]).includes(session.sourceSessionId));
  assert.deepEqual(transfers.acceptDrop("a",fromRow),session);
  assert.equal(transfers.acceptDrop("a",fromRow),undefined);
  transfers.beginDrag(new EventTarget(),fromRow,session);
  assert.equal(transfers.acceptDrop("other",fromRow),undefined);
  assert.equal(transfers.acceptDrop("b", start(data)), undefined);

  start(new Uint8Array(0));
  win.dispatchEvent(new Event("drop"));
  const later = start(data, source);
  await Promise.resolve();
  assert.equal(transfers.canDrop(later), true);
  source.dispatchEvent(new Event("dragend"));
  start(data);
  win.dispatchEvent(new Event("pagehide"));
  start(data);
  transfers.cancel();
  assert.deepEqual(revoked, [1, 2, 3, 4, 5, 6].map(n => "blob:test/" + n));
});

test("document tabs retain selection only within their Session and reuse each file path", () => {
  const dock = createDockStore(1440);
  const state = dock.store.getSnapshot;
  const plan = {id:"plan-12",type:"plan",seq:12};
  const file = {id:"file-78",type:"file",path:"78",textPath:"x",name:"x"};
  dock.selectSession("A");
  dock.openDocument(plan);
  dock.openDocument(file);
  const selected = state();
  dock.openDocument(file);
  assert.equal(state(), selected);
  dock.openDocument({...file,line:6});
  assert.equal(state().documents.length, 2);
  dock.selectSession("B");
  assert(!state().rightOpen);
  assert.deepEqual(state().documents, []);
  dock.openDocument(plan);
  dock.selectSession("A");
  assert.equal(state().rightTab.id, file.id);
  assert.equal(state().documents[1].line, 6);
  dock.closeTab(state().rightTab);
  assert.equal(state().rightTab.id, plan.id);
  dock.closeTab(state().rightTab);
  assert.equal(state().rightTab.tab, "guide");
  dock.selectSession("B");
  assert.equal(state().rightTab.id, plan.id);
  assert.equal(state().documents.length, 1);
});

test("returning from a preview keeps the other pane and unrelated tab bindings", () => {
  for (const split of [false, true]) {
    const dock = createDockStore(1440);
    const get = dock.store.getSnapshot;
    dock.selectSession("session");
    const other = {kind:"builtin",tab:"tasks"};
    const files = {kind:"builtin",tab:"files"};
    const file = {id:"file-78",type:"file",path:"78",textPath:"x",name:"x"};
    dock.openBrowserTab();
    dock.openChatTab({id:"child", title:"Child"});
    dock.selectRightTab(other);
    dock.selectRightTab(files, {split});
    dock.openDocument(file, {split});
    const before = get();
    const updates = [];
    dock.store.subscribe(() => updates.push(get()));
    dock.returnToFiles(file.id, split);
    const next = get();
    assert.deepEqual(updates,[next]);
    assert.deepEqual(next.rightTab,split ? other : files);
    assert.deepEqual(next.secondaryTab,split ? files : null);
    assert.deepEqual(next.documents,[]);
    assert.equal(next.chatTabs,before.chatTabs);
    assert.equal(next.browserTabs,before.browserTabs);
    assert.equal(next.floating,before.floating);
  }
});
