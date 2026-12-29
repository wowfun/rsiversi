import assert from "node:assert/strict";
import test from "node:test";
import {
  createBoundedPreviewTask,
} from "../src/kernel/dockkit.ts";
import { createVirtualList } from "../src/primitives/virtual-list.ts";

class FakeNode {
  constructor(tag, doc) {
    this.tagName = tag.toUpperCase();
    this.nodeType = 1;
    this.ownerDocument = doc;
    this.parentNode = null;
    this.children = [];
    this.className = "";
    this.hidden = false;
    this.style = {};
    this.attrs = new Map();
    this.dataset = {};
    this.listeners = new Map();
    this.scrollTop = 0;
    this.clientHeight = 600;
    this._measuredHeight = 0;
  }
  get firstChild() {
    return this.children[0] ?? null;
  }
  get firstElementChild() {
    return this.children[0] ?? null;
  }
  get nextSibling() {
    if (!this.parentNode) return null;
    const idx = this.parentNode.children.indexOf(this);
    return idx >= 0 ? (this.parentNode.children[idx + 1] ?? null) : null;
  }
  get isConnected() {
    let cur = this;
    while (cur) {
      if (cur === this.ownerDocument.root) return true;
      cur = cur.parentNode;
    }
    return false;
  }
  get rowHeight() {
    return this.style.height ? Number.parseFloat(this.style.height) : this._measuredHeight || 100;
  }
  getBoundingClientRect() {
    if (this.className === "rsi-transcript-rows") return { top:0, bottom:0, height:0, width:0 };
    const host = this.parentNode;
    if (host?.className !== "rsi-transcript-rows") {
      return { top:0, bottom:this.clientHeight, height:this.clientHeight, width:800 };
    }
    const port = host.parentNode;
    let top = -port.scrollTop;
    for (const sibling of host.children) {
      if (sibling === this) break;
      top += sibling.rowHeight + (port._gap ?? 0);
    }
    return { top, bottom:top+this.rowHeight, height:this.rowHeight, width:800 };
  }
  get scrollHeight() {
    const rows = this.children.flatMap(el => el.className === "rsi-transcript-rows" ? el.children : el);
    const visible = rows.filter(row => !row.hidden);
    return visible.reduce((sum,row) => sum + row.rowHeight, 0) + Math.max(0, visible.length - 1) * (this._gap ?? 0);
  }
  setAttribute(k, v) {
    this.attrs.set(k, String(v));
  }
  getAttribute(k) {
    return this.attrs.get(k) ?? null;
  }
  contains(node) {
    let cur = node;
    while (cur) {
      if (cur === this) return true;
      cur = cur.parentNode;
    }
    return false;
  }
  append(...nodes) {
    for (const n of nodes) this.insertBefore(n, null);
  }
  insertBefore(node, ref) {
    if (node.parentNode) node.remove();
    node.parentNode = this;
    if (!ref) {
      this.children.push(node);
    } else {
      const idx = this.children.indexOf(ref);
      if (idx < 0) this.children.push(node);
      else this.children.splice(idx, 0, node);
    }
    return node;
  }
  remove() {
    if (!this.parentNode) return;
    const idx = this.parentNode.children.indexOf(this);
    if (idx >= 0) this.parentNode.children.splice(idx, 1);
    this.parentNode = null;
  }
  focus() {
    this.ownerDocument.activeElement = this;
  }
  addEventListener(type, fn, opts) {
    const list = this.listeners.get(type) ?? [];
    list.push(fn);
    this.listeners.set(type, list);
    opts?.signal?.addEventListener("abort", () => {
      const cur = this.listeners.get(type);
      if (cur) this.listeners.set(type, cur.filter(x => x !== fn));
    });
  }
  dispatch(type, event = {}) {
    for (const fn of [...(this.listeners.get(type) ?? [])]) fn(event);
  }
}

function makeFakeDoc() {
  const doc = {
    defaultView: {ResizeObserver: globalThis.ResizeObserver ?? class { observe() {} unobserve() {} disconnect() {} }},
    activeElement: null,
    selection: null,
    listeners: new Map(),
    root: null,
    createElement(tag) {
      return new FakeNode(tag, doc);
    },
    getSelection() {
      return doc.selection;
    },
    addEventListener(type, fn, opts) {
      const list = doc.listeners.get(type) ?? [];
      list.push(fn);
      doc.listeners.set(type, list);
      opts?.signal?.addEventListener("abort", () => {
        const cur = doc.listeners.get(type);
        if (cur) doc.listeners.set(type, cur.filter(x => x !== fn));
      });
    },
    dispatch(type, event = {}) {
      for (const fn of [...(doc.listeners.get(type) ?? [])]) fn(event);
    },
  };
  doc.root = new FakeNode("div", doc);
  return doc;
}

function capturedMeasurements(t) {
  const previous = globalThis.ResizeObserver;
  let notify;
  const watched = new Set();
  globalThis.ResizeObserver = class {
    constructor(callback) { notify = callback; }
    observe(el) { watched.add(el); }
    unobserve(el) { watched.delete(el); }
    disconnect() { watched.clear(); }
  };
  t.after(() => { globalThis.ResizeObserver = previous; });
  return (target, height) => {
    assert.ok(watched.has(target));
    notify([{target, borderBoxSize:[{blockSize:height}]}]);
  };
}

test("append revisits the changed suffix but refreshes mounted rows and the last gap", t => {
  const measure = capturedMeasurements(t);
  const doc = makeFakeDoc();
  const scrollPort = doc.createElement("section");
  const host = doc.createElement("div");
  doc.root.append(scrollPort);
  scrollPort.append(host);
  let estimates=0, reads=0, renders=0, gap=4;
  const list = createVirtualList({
    doc, scrollPort, host, getGap:()=>gap,
    getKey(row) { reads++; return row.id; },
    estimateHeight(row, mode) { estimates++; return mode==="chat" ? row.height : 30; },
    renderItem(item, existing) {
      renders++;
      const el = existing ?? doc.createElement("article");
      el.dataset.key=item.id;
      return el;
    },
  });
  const rows = Object.freeze(Array.from({length:400}, (_,i)=>({id:"row"+i,height:50})));
  list.update(rows,"chat");
  measure(list.getMountedElement("row0"),90);
  const base=list.getTotalHeight();
  assert.equal(base,400*54-4+40);
  const extended=Object.freeze([...rows,{id:"end",height:71}]);
  estimates=reads=renders=0;
  list.update(extended,"chat");
  assert.equal(reads,1,"read just the appended key");
  assert(estimates<=2);
  assert.equal(renders,list.getMountedCount());
  assert.equal(list.getTotalHeight(),base+75);
  list.update(rows,"chat");
  assert.equal(list.getTotalHeight(),base);
  assert.equal(list.scrollToKey("end"),undefined);
  const replaced=Object.freeze(rows.with(10,{id:"new",height:93}));
  list.update(replaced,"chat");
  assert.equal(list.getTotalHeight(),base+43);
  assert.equal(list.scrollToKey("row10"),undefined);
  gap=1;
  list.update(replaced,"chat");
  assert.equal(list.getTotalHeight(),base+43-399*3);
  list.clearMeasurements();
  list.update(replaced,"chat");
  assert.equal(list.getTotalHeight(),400*51-1+43);
  list.update(replaced,"trajectory");
  assert.equal(list.getTotalHeight(),400*31-1);
  const mutable=rows.slice();
  list.update(mutable,"chat");
  mutable[10]={id:"different",height:75};
  list.update(mutable,"chat");
  assert.equal(list.getTotalHeight(),400*51-1+25);
  assert.equal(list.scrollToKey("row10"),undefined);
  assert.equal(list.scrollToKey("different").dataset.key,"different");
  list.update([],"chat");
  assert.equal(list.getTotalHeight(),0);
  list.dispose();
});

test("VirtualList keeps <=160 items unvirtualized and virtualizes >160 items with exact flex-gap spacer math", t => {
  const measure = capturedMeasurements(t);
  const doc = makeFakeDoc();
  const scrollPort = doc.createElement("section");
  scrollPort.clientHeight = 600;
  scrollPort._gap = 16;
  const host = doc.createElement("div");
  host.className = "rsi-transcript-rows";
  scrollPort.append(host);
  doc.root.append(scrollPort);

  const items128 = Array.from({ length: 128 }, (_, i) => ({ id: `row-${i}`, h: 100 }));
  const vlist = createVirtualList({
    doc,
    scrollPort,
    host,
    getKey: item => item.id,
    estimateHeight: (_item, mode) => (mode === "chat" ? 100 : 37),
    getGap: mode => (mode === "chat" ? 16 : 0),
    threshold: 160,
    overscanPx: 300,
    renderItem(item, existing) {
      const el = existing ?? doc.createElement("article");
      el.dataset.id = item.id;
      el._measuredHeight = item.h;
      return el;
    },
  });

  vlist.update(items128, "chat");
  assert.equal(vlist.isVirtualized(), false);
  assert.equal(vlist.getMountedCount(), 128);
  assert.equal(host.children.filter(c => c.className === "rsi-virtual-spacer").length, 0);

  // 480 items: verify bounded mount count, exact total height, and exact spacer flex-gap math.
  const items480 = Array.from({ length: 480 }, (_, i) => ({ id: `row-${i}`, h: 100 }));
  vlist.update(items480, "chat", { anchorToEnd: true });
  assert.equal(vlist.isVirtualized(), true);
  assert.ok(vlist.getMountedCount() < 30, `expected <30 mounted rows, got ${vlist.getMountedCount()}`);
  assert.ok(vlist.getMountedElement("row-479"), "tail row must be mounted synchronously on anchorToEnd");
  assert.equal(vlist.getMountedElement("row-0"), undefined, "head row must stay unmounted at tail");

  const expectedTotal = 480 * 100 + 479 * 16;
  assert.equal(vlist.getTotalHeight(), expectedTotal);
  assert.equal(scrollPort.scrollHeight, expectedTotal, "rendered spacer + mounted rows + flex gaps must match exact total height");

  const end = scrollPort.scrollHeight - scrollPort.clientHeight;
  scrollPort.scrollTop = end - 26;
  scrollPort.dispatch("scroll");
  assert.equal(vlist.isPinnedToEnd(), false, "leave the reader at an earlier line");
  scrollPort.scrollTop = end - 25;
  scrollPort.dispatch("scroll");
  assert.equal(vlist.isPinnedToEnd(), true, "returning to the end resumes following");
  const tail = vlist.getMountedElement("row-479");
  // The scroll extent has already changed when ResizeObserver is notified.
  tail._measuredHeight = 2100;
  measure(tail, 2100);
  assert.equal(scrollPort.scrollTop, scrollPort.scrollHeight);
  tail._measuredHeight = 100;
  measure(tail, 100);

  // A long reply above a jump may grow by more than the entire overscan.
  const jumped = vlist.scrollToKey("row-200", "start");
  assert.ok(jumped);
  assert.equal(scrollPort.scrollTop, 200 * 116);
  assert.equal(vlist.isPinnedToEnd(), false);
  measure(vlist.getMountedElement("row-199"), 1800);
  assert.equal(scrollPort.scrollTop, 200 * 116 + 1700);
  assert.equal(vlist.itemAtViewportOffset(24), items480[200]);
  assert.equal(vlist.itemAtViewportOffset(116), items480[201]);
  assert.equal(vlist.getMountedElement("row-200"), jumped);
  measure(vlist.getMountedElement("row-199"), 100);
  assert.equal(vlist.getMountedElement("row-200"), jumped);

  // Dynamic height update above viewport compensates scrollTop cleanly.
  scrollPort.scrollTop = 20_000;
  scrollPort.dispatch("scroll");
  const prevScroll = scrollPort.scrollTop;
  measure(vlist.getMountedElement("row-171"), 160);
  assert.equal(scrollPort.scrollTop, prevScroll + 60);
  assert.equal(vlist.getTotalHeight(), expectedTotal + 60);

  // Mode switch Chat -> Trajectory preserves middle-of-list anchor key and separate mode heights.
  const anchor = vlist.captureAnchor();
  assert.ok(anchor, "captureAnchor must return top visible key");
  scrollPort._gap = 0;
  vlist.update(items480, "trajectory", { anchor });
  assert.equal(vlist.getTotalHeight(), 480 * 37);
  assert.ok(vlist.getMountedElement(anchor.key), "anchor row must be mounted after mode switch");
  assert.ok(vlist.getMountedCount() < 60, `trajectory mount count should stay bounded, got ${vlist.getMountedCount()}`);

  vlist.dispose();
  assert.equal(vlist.getMountedCount(), 0);
  assert.equal(host.children.length, 0);
});

test("uniform rows use one height per update and exact spacers across gaps and changes of pitch", () => {
  const doc = makeFakeDoc();
  const scrollPort = doc.createElement("section");
  scrollPort.clientHeight = 40;
  scrollPort._gap = 6;
  const host = doc.createElement("div");
  host.className = "rsi-transcript-rows";
  scrollPort.append(host);
  doc.root.append(scrollPort);
  const items = Array.from({length:3_000}, (_, i) => i);
  let reads = 0;
  const list = createVirtualList({
    doc, host, scrollPort, getKey:String, getGap:() => 6, overscanPx:0,
    fixedHeight(mode) { reads++; return mode === "small" ? 34 : 44; },
    renderItem(id, existing, mode) {
      const row = existing ?? doc.createElement("article");
      row._measuredHeight = mode === "small" ? 34 : 44;
      return row;
    },
  });
  list.update(items, "small");
  assert.equal(list.itemAtViewportOffset(33), 0);
  assert.equal(list.itemAtViewportOffset(34), 1);
  assert.equal(list.itemAtViewportOffset(40), 1);
  assert.equal(scrollPort.scrollHeight, 3_000 * 40 - 6);
  list.scrollToKey("1", "start");
  assert.equal(host.firstChild.style.height, "34px");
  list.scrollToKey("900", "start");
  assert.equal(scrollPort.scrollTop, 36_000);
  assert.equal(host.firstChild.style.height, "35994px");
  const anchor = list.captureAnchor();
  assert.equal(anchor.key, "900");
  list.update(items, "touch", {anchor});
  assert.equal(scrollPort.scrollTop, 45_000);
  assert.equal(scrollPort.scrollHeight, 3_000 * 50 - 6);
  let top = scrollPort.scrollTop;
  const end = scrollPort.scrollHeight - scrollPort.clientHeight;
  Object.defineProperty(scrollPort, "scrollTop", {
    get: () => top,
    set(value) { top = Math.min(end, value); },
  });
  list.update(items, "touch", {anchorToEnd:true});
  assert.ok(list.getMountedElement("2999"));
  scrollPort.scrollTop -= 25;
  scrollPort.dispatch("scroll");
  assert.ok(list.getMountedElement("2998"), "a small movement can still reveal another row");
  assert.equal(list.isPinnedToEnd(), true);
  assert.equal(reads, 3);
  list.update([], "small");
  assert.equal(list.getTotalHeight(), 0);
  assert.equal(scrollPort.scrollHeight, 0);
  list.dispose();
});

test("scroll and measurement reuse mounted bindings until the list updates", t => {
  const measure = capturedMeasurements(t);
  for (const uniform of [false, true]) {
    const doc = makeFakeDoc();
    const scrollPort = doc.createElement("section");
    scrollPort.clientHeight = 380;
    const host = doc.createElement("div");
    host.className = "rsi-transcript-rows";
    scrollPort.append(host);
    doc.root.append(scrollPort);
    const rendered = [];
    const list = createVirtualList({
      doc, host, scrollPort, getKey: String, overscanPx: 0,
      ...(uniform ? {fixedHeight: () => 100} : {estimateHeight: () => 100}),
      renderItem(id, existing, mode) {
        rendered.push(id);
        const row = existing ?? doc.createElement("article");
        row.textContent = mode + id;
        return row;
      },
    });
    const items = Array.from({ length: 300 }, (_, i) => i);
    list.update(items, "a");
    assert.deepEqual(rendered.splice(0), [0, 1, 2, 3]);
    const first = list.getMountedElement("0");
    const retained = list.getMountedElement("1");
    scrollPort.scrollTop = 100;
    scrollPort.dispatch("scroll");
    assert.deepEqual(rendered.splice(0), [4]);
    assert.equal(list.getMountedElement("1"), retained);
    assert.equal(list.getMountedElement("4").textContent, "a4");
    if (uniform) assert.equal(list.getMountedElement("4"), first);
    else measure(list.getMountedElement("2"), 110);
    assert.deepEqual(rendered, []);
    list.update(items, "b");
    assert.deepEqual(rendered, [1, 2, 3, 4]);
    assert.equal(retained.textContent, "b1");
    list.dispose();
  }
});

test("capturing the first visible row reads logarithmically many mounted boxes", () => {
  const doc = makeFakeDoc();
  const port = doc.createElement("section");
  const host = doc.createElement("div");
  host.className = "rsi-transcript-rows";
  port.append(host);
  let reads = 0;
  const list = createVirtualList({
    doc, host, scrollPort:port, fixedHeight:() => 100, getKey:String,
    renderItem() {
      const row = doc.createElement("article");
      const rect = row.getBoundingClientRect.bind(row);
      row.getBoundingClientRect = () => { reads++; return rect(); };
      return row;
    },
  });
  list.update(Array.from({length:160}, (_, i) => i), "chat");
  port.scrollTop = 14608;
  reads = 0;
  assert.deepEqual(list.captureAnchor(), {key:"146", offsetFromViewportTop:-8});
  assert(reads <= 9, "row boxes read: " + reads);
  port.scrollTop = 14700;
  assert.equal(list.captureAnchor().key, "147");
  list.dispose();
});

test("a taller view mounts the saved reading position before the browser clamps its offset", () => {
  const doc = makeFakeDoc();
  const port = doc.createElement("section");
  const host = doc.createElement("div");
  host.className = "rsi-transcript-rows";
  port.append(host);
  doc.root.append(port);
  let top = 0;
  Object.defineProperty(port, "scrollTop", {
    get: () => top,
    set: value => { top = Math.max(0, Math.min(value, port.scrollHeight - port.clientHeight)); },
  });
  const list = createVirtualList({
    doc, host, scrollPort:port, getKey:String, fixedHeight:mode => mode === "chat" ? 120 : 37,
    renderItem(_, existing, mode) {
      const row = existing ?? doc.createElement("article");
      row._measuredHeight = mode === "chat" ? 120 : 37;
      return row;
    },
  });
  const items = Array.from({length:400}, (_, i) => i);
  list.update(items, "trajectory");
  port.scrollTop = 200 * 37 + 5;
  port.dispatch("scroll");
  const anchor = list.captureAnchor();
  assert.deepEqual(anchor, {key:"200",offsetFromViewportTop:-5});
  list.update(items, "chat", {anchor});
  assert.equal(top, 200 * 120 + 5);
  assert.ok(list.getMountedElement("200"));
  assert.deepEqual(list.captureAnchor(), anchor);
  port.getBoundingClientRect = () => ({top:0, height:600});
  host.getBoundingClientRect = () => ({top:120 - top, height:list.getTotalHeight()});
  list.update(items, "chat", {anchor:{key:"0",offsetFromViewportTop:40}});
  assert.equal(top, 80, "a heading can precede the first anchored row");
  list.dispose();
});

test("a layout read while rendering the last window cannot clamp a jump to the end", () => {
  const doc = makeFakeDoc();
  const port = doc.createElement("section");
  port.clientHeight = 600;
  const host = doc.createElement("div");
  host.className = "rsi-transcript-rows";
  port.append(host);
  doc.root.append(port);
  const list = createVirtualList({
    doc, host, scrollPort: port, getKey: String, estimateHeight: () => 100, overscanPx: 300,
    renderItem(_, row) {
      // Model the browser's range clamp when a renderer needs layout.
      port.scrollTop = Math.max(0, Math.min(port.scrollTop, port.scrollHeight - port.clientHeight));
      return row ?? doc.createElement("article");
    },
  });
  list.update(Array.from({ length: 300 }, (_, i) => i), "chat");
  const end = port.scrollHeight - port.clientHeight;
  for (const gap of [0, 25]) {
    port.scrollTop = 0;
    port.dispatch("scroll");
    assert.equal(list.isPinnedToEnd(), false);
    port.scrollTop = end - gap;
    port.dispatch("scroll");
    assert.equal(port.scrollTop, end - gap);
    assert.ok(list.getMountedElement("299"));
  }
  list.dispose();
});

test("VirtualList pins focused and text-selected rows outside viewport and steps focus on ArrowUp/ArrowDown", () => {
  const doc = makeFakeDoc();
  const scrollPort = doc.createElement("section");
  scrollPort.clientHeight = 400;
  scrollPort._gap = 0;
  const host = doc.createElement("div");
  host.className = "rsi-transcript-rows";
  scrollPort.append(host);
  doc.root.append(scrollPort);

  const items = Array.from({ length: 240 }, (_, i) => ({ id: `t-${i}` }));
  const vlist = createVirtualList({
    doc,
    scrollPort,
    host,
    getKey: item => item.id,
    estimateHeight: () => 40,
    getGap: () => 0,
    threshold: 160,
    overscanPx: 120,
    getFocusTarget: el => el.firstElementChild ?? el,
    renderItem(item, existing) {
      if (existing) return existing;
      const article = doc.createElement("article");
      article.dataset.id = item.id;
      article._measuredHeight = 40;
      const btn = doc.createElement("button");
      btn.dataset.toggle = item.id;
      article.append(btn);
      return article;
    },
  });

  let reads = 0;
  doc.getSelection = () => { reads++; return doc.selection; };
  vlist.update(items, "trajectory");
  assert.equal(reads, 0, "a first mount has no text to pin");
  const row2 = vlist.getMountedElement("t-2");
  const row5 = vlist.getMountedElement("t-5");
  assert.ok(row2 && row5);

  // Focus row 2 and create a non-collapsed text selection in row 5, then jump scroll to bottom.
  row2.firstElementChild.focus();
  doc.selection = {
    isCollapsed: false,
    rangeCount: 1,
    getRangeAt: () => ({ startContainer: row5.firstElementChild, endContainer: row5.firstElementChild }),
  };

  scrollPort.scrollTop = 8000;
  scrollPort.dispatch("scroll");
  assert.equal(vlist.getMountedElement("t-2"), row2, "focused row must remain pinned");
  assert.equal(vlist.getMountedElement("t-5"), row5, "selected row must remain pinned");
  assert.ok(vlist.getMountedElement("t-210"), "visible window around scrollTop must also mount");

  // Clear selection and step with ArrowDown from t-2 -> t-3 -> ArrowUp -> t-2.
  doc.selection = null;
  let prevented = false;
  scrollPort.dispatch("keydown", {
    key: "ArrowDown",
    preventDefault() {
      prevented = true;
    },
  });
  assert.equal(prevented, true);
  assert.equal(doc.activeElement?.dataset.toggle, "t-3");

  scrollPort.dispatch("keydown", {
    key: "ArrowUp",
    preventDefault() {},
  });
  assert.equal(doc.activeElement?.dataset.toggle, "t-2");

  vlist.dispose();
});

test("a preview read stops at its deadline or when its owner closes", async () => {
  // Timeout aborts stuck preview decode cleanly.
  let observedAbort = false;
  const timedTask = createBoundedPreviewTask(
    signal =>
      new Promise((_resolve, reject) => {
        signal.addEventListener("abort", () => {
          observedAbort = true;
          reject(signal.reason);
        });
      }),
    new AbortController().signal,
    25,
  );
  await assert.rejects(() => timedTask.promise, /timed out/i);
  assert.equal(observedAbort, true);

  // Parent abort cascades immediately.
  const parent = new AbortController();
  const childTask = createBoundedPreviewTask(
    signal =>
      new Promise((_resolve, reject) => {
        signal.addEventListener("abort", () => reject(signal.reason));
      }),
    parent.signal,
  );
  parent.abort(new Error("pane closed"));
  await assert.rejects(() => childTask.promise, /pane closed/);
});

test("late viewer imports cannot complete a timed out or retired preview", async () => {
  const owner = new AbortController();
  const slow = createBoundedPreviewTask(async signal => {
    await new Promise(resolve => signal.addEventListener("abort", resolve, {once:true}));
    return "late module";
  }, owner.signal, 5);
  await assert.rejects(slow.promise, {name:"TimeoutError"});

  let finish;
  const pending = createBoundedPreviewTask(() => new Promise(resolve => {finish = resolve;}), owner.signal);
  owner.abort(new Error("tab closed"));
  finish("late module");
  await assert.rejects(pending.promise, /tab closed/);
});

test("changing a row's rendered element releases the old node in either layout", () => {
  for (const threshold of [1, 8]) {
    const doc = makeFakeDoc();
    const scrollPort = doc.createElement("section");
    const host = doc.createElement("div");
    scrollPort.append(host);
    doc.root.append(scrollPort);
    const removed = [];
    const list = createVirtualList({
      doc, host, scrollPort, threshold, getKey: id => id, getGap: () => 0,
      estimateHeight: () => 32,
      renderItem: (_id, existing, mode) => existing?.tagName === mode ? existing : doc.createElement(mode),
      onUnmountItem: (key, element) => removed.push([key, element]),
    });
    list.update(["a", "b"], "DIV");
    const original = list.getMountedElement("a");
    list.update(["a", "b"], "BUTTON");
    assert.equal(original.parentNode, null);
    assert.equal(removed.find(([id]) => id === "a")?.[1], original);
    assert.deepEqual(host.children.map(row => row.tagName), ["BUTTON", "BUTTON"]);
    list.dispose();
  }
});

test("mode switch batch swap preserves shared elements and unmounts evicted keys", () => {
  for (const threshold of [2, 16]) {
    const doc = makeFakeDoc();
    const scrollPort = doc.createElement("section");
    const host = doc.createElement("div");
    scrollPort.append(host);
    doc.root.append(scrollPort);
    const unmounted = [];
    const byKey = new Map();
    const list = createVirtualList({
      doc,
      host,
      scrollPort,
      threshold,
      getKey: id => id,
      getGap: () => 0,
      estimateHeight: () => 30,
      renderItem: (id, existing) => {
        if (existing) return existing;
        let el = byKey.get(id);
        if (!el) {
          el = doc.createElement("article");
          el.dataset.key = id;
          byKey.set(id, el);
        }
        return el;
      },
      onUnmountItem: key => unmounted.push(key),
    });
    list.update(["u1", "a1", "u2", "a2"], "chat");
    const keptA1 = list.getMountedElement("a1");
    list.update(["sys0", "u1", "t1", "a1", "u2", "t2", "a2"], "trajectory");
    assert.equal(list.getMountedElement("a1"), keptA1);
    list.update(["u1", "a1", "u2", "a2"], "chat");
    assert.ok(unmounted.includes("t1") || !list.getMountedElement("t1"));
    assert.equal(list.getMountedElement("t1"), undefined);
    list.dispose();
  }
});
