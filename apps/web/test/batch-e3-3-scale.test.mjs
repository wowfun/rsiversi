import assert from "node:assert/strict";
import test from "node:test";
import { createStore } from "../src/kernel/store.ts";
import { createVirtualList } from "../src/primitives/virtual-list.ts";
import { formatHoverRelativeTime } from "../src/plugins/session-preview.ts";
import { createWorkspaceBrowser } from "../src/plugins/workspace-browser.ts";
import { CredentialScanner } from "../src/features/secret-mask/credential-scanner.ts";
import { createHistorySearch } from "../src/plugins/history-search.ts";
import { mountWorkbenchApp } from "../src/plugins/workbench-view.ts";
import { DesktopBridgeClient } from "../src/kernel/desktop-bridge.ts";
import { slotList } from "../src/plugins/slot-list.ts";
import { SlotRegistry } from "../src/kernel/slots.ts";
import { setLocale, t } from "../src/kernel/i18n.ts";
import { createSessionPanel } from "../src/features/conversation/session-panel.ts";
import {
  assembleConversationTurns,
  projectFoldedChatItems,
  stepSummary,
  turnOutcome,
} from "../src/features/conversation/process-folding.ts";
import { AttentionStore } from "../src/models/attention-store.ts";
import { WorkbenchController } from "../src/models/session-store.ts";
import { orderFlatWorkspaceSessions, sessionMove, workspaceLabels } from "../src/models/navigation.ts";

class FakeClassList {
  #el;
  constructor(el) {
    this.#el = el;
  }
  #parts() {
    return new Set(this.#el.className.split(/\s+/).filter(Boolean));
  }
  #write(set) {
    this.#el.className = [...set].join(" ");
  }
  add(...names) {
    const s = this.#parts();
    for (const n of names) s.add(n);
    this.#write(s);
  }
  remove(...names) {
    const s = this.#parts();
    for (const n of names) s.delete(n);
    this.#write(s);
  }
  toggle(name, force) {
    const s = this.#parts();
    const on = force === undefined ? !s.has(name) : Boolean(force);
    if (on) s.add(name);
    else s.delete(name);
    this.#write(s);
    return on;
  }
  contains(name) {
    return this.#parts().has(name);
  }
}

class FakeStyle {
  #props = new Map();
  setProperty(k, v) {
    this.#props.set(k, String(v));
  }
  getPropertyValue(k) {
    return this.#props.get(k) ?? "";
  }
  removeProperty(k) {
    this.#props.delete(k);
  }
  get height() {
    return this.#props.get("height") ?? "";
  }
  set height(v) {
    this.#props.set("height", String(v));
  }
  get transform() {
    return this.#props.get("transform") ?? "";
  }
  set transform(v) {
    this.#props.set("transform", String(v));
  }
  get display() {
    return this.#props.get("display") ?? "";
  }
  set display(v) {
    this.#props.set("display", String(v));
  }
}

class FakeNode {
  constructor(doc) {
    this.ownerDocument = doc;
    this.parentElement = null;
    this.parentNode = null;
    this.childNodes = [];
  }
  get isConnected() {
    let cur = this;
    while (cur) {
      if (cur === this.ownerDocument.body || cur === this.ownerDocument.documentElement) return true;
      cur = cur.parentNode;
    }
    return false;
  }
  get nextSibling() {
    if (!this.parentNode) return null;
    const idx = this.parentNode.childNodes.indexOf(this);
    return idx >= 0 && idx + 1 < this.parentNode.childNodes.length ? this.parentNode.childNodes[idx + 1] : null;
  }
  get previousSibling() {
    if (!this.parentNode) return null;
    const idx = this.parentNode.childNodes.indexOf(this);
    return idx > 0 ? this.parentNode.childNodes[idx - 1] : null;
  }
  remove() {
    if (!this.parentNode) return;
    const idx = this.parentNode.childNodes.indexOf(this);
    if (idx >= 0) this.parentNode.childNodes.splice(idx, 1);
    this.parentNode = null;
    this.parentElement = null;
  }
  after(...nodes) {
    if (!this.parentNode) return;
    const ref = this.nextSibling;
    for (const n of nodes) {
      if (n.nodeType === 11) {
        for (const child of [...n.childNodes]) this.parentNode.insertBefore(child, ref);
      } else {
        this.parentNode.insertBefore(typeof n === "string" ? new FakeText(n, this.ownerDocument) : n, ref);
      }
    }
  }
}

class FakeText extends FakeNode {
  constructor(data, doc) {
    super(doc);
    this.nodeType = 3;
    this.data = String(data);
  }
  get textContent() {
    return this.data;
  }
  set textContent(v) {
    this.data = String(v);
  }
  get length() {
    return this.data.length;
  }
  substringData(offset, count) {
    return this.data.slice(offset, offset + count);
  }
}

class FakeElement extends FakeNode {
  constructor(tag, doc) {
    super(doc);
    this.nodeType = 1;
    this.tagName = tag.toUpperCase();
    this.localName = tag.toLowerCase();
    this.className = "";
    this.classList = new FakeClassList(this);
    this.style = new FakeStyle();
    this.attrs = new Map();
    this.listeners = new Map();
    this.hidden = false;
    this.disabled = false;
    this.open = false;
    this.checked = false;
    this.value = "";
    this.id = "";
    this.title = "";
    this.type = "";
    this.scrollTop = 0;
    this.clientHeight = 500;
    this.clientWidth = 1000;
    this._scrollHeight = 500;
    this.onclick = null;
    this.onchange = null;
    this.dataset = new Proxy(
      {},
      {
        get: (_, prop) => {
          const attr = "data-" + String(prop).replace(/[A-Z]/g, m => "-" + m.toLowerCase());
          return this.attrs.get(attr);
        },
        set: (_, prop, val) => {
          const attr = "data-" + String(prop).replace(/[A-Z]/g, m => "-" + m.toLowerCase());
          this.attrs.set(attr, String(val));
          return true;
        },
        deleteProperty: (_, prop) => {
          const attr = "data-" + String(prop).replace(/[A-Z]/g, m => "-" + m.toLowerCase());
          this.attrs.delete(attr);
          return true;
        },
      },
    );
  }
  get scrollHeight() {
    const h = parseFloat(this.style.height);
    if (Number.isFinite(h) && h > this._scrollHeight) return h;
    let childMax = this._scrollHeight;
    for (const c of this.children) {
      const ch = parseFloat(c.style.height);
      if (Number.isFinite(ch) && ch > childMax) childMax = ch;
    }
    return childMax;
  }
  set scrollHeight(v) {
    this._scrollHeight = v;
  }
  get children() {
    const els = this.childNodes.filter(n => n.nodeType === 1);
    els.item = i => els[i] ?? null;
    return els;
  }
  get childElementCount() {
    return this.children.length;
  }
  get firstChild() {
    return this.childNodes[0] ?? null;
  }
  get lastChild() {
    return this.childNodes[this.childNodes.length - 1] ?? null;
  }
  get firstElementChild() {
    return this.children[0] ?? null;
  }
  get nextElementSibling() {
    let next = this.nextSibling;
    while (next && next.nodeType !== 1) next = next.nextSibling;
    return next;
  }
  get lastElementChild() {
    const els = this.children;
    return els[els.length - 1] ?? null;
  }
  get textContent() {
    return this.childNodes.map(n => n.textContent ?? "").join("");
  }
  set textContent(v) {
    for (const c of this.childNodes) {
      c.parentNode = null;
      c.parentElement = null;
    }
    this.childNodes = [];
    if (v !== null && v !== undefined && String(v) !== "") {
      this.appendChild(new FakeText(String(v), this.ownerDocument));
    }
  }
  hasChildNodes() {
    return this.childNodes.length > 0;
  }
  appendChild(node) {
    if (node.parentNode) node.remove();
    node.parentNode = this;
    node.parentElement = this;
    this.childNodes.push(node);
    return node;
  }
  insertBefore(node, ref) {
    if (!ref) return this.appendChild(node);
    if (node.parentNode) node.remove();
    const idx = this.childNodes.indexOf(ref);
    if (idx < 0) return this.appendChild(node);
    node.parentNode = this;
    node.parentElement = this;
    this.childNodes.splice(idx, 0, node);
    return node;
  }
  append(...nodes) {
    for (const n of nodes) {
      if (n.nodeType === 11) this.append(...n.childNodes);
      else this.appendChild(typeof n === "string" ? new FakeText(n, this.ownerDocument) : n);
    }
  }
  prepend(...nodes) {
    const first = this.childNodes[0] ?? null;
    for (const n of nodes) {
      this.insertBefore(typeof n === "string" ? new FakeText(n, this.ownerDocument) : n, first);
    }
  }
  replaceChildren(...nodes) {
    for (const c of this.childNodes) {
      c.parentNode = null;
      c.parentElement = null;
    }
    this.childNodes = [];
    this.append(...nodes);
  }
  setAttribute(name, val) {
    if (name === "id") this.id = String(val);
    else if (name === "class") this.className = String(val);
    this.attrs.set(name, String(val));
  }
  getAttribute(name) {
    if (name === "id") return this.id || null;
    return this.attrs.get(name) ?? null;
  }
  hasAttribute(name) {
    return this.getAttribute(name) !== null;
  }
  toggleAttribute(name, force = !this.hasAttribute(name)) {
    if (force) this.setAttribute(name, "");
    else this.removeAttribute(name);
    return force;
  }
  showPopover() {
    this._popoverOpen = true;
    this.dispatchEvent({ type: "beforetoggle", newState: "open" });
  }
  hidePopover() {
    if (!this._popoverOpen) return;
    this._popoverOpen = false;
    this.dispatchEvent({ type: "beforetoggle", newState: "closed" });
  }
  removeAttribute(name) {
    this.attrs.delete(name);
  }
  addEventListener(type, fn) {
    if (!this.listeners.has(type)) this.listeners.set(type, new Set());
    this.listeners.get(type).add(fn);
  }
  removeEventListener(type, fn) {
    this.listeners.get(type)?.delete(fn);
  }
  dispatchEvent(ev) {
    const event = {
      target: this,
      currentTarget: this,
      defaultPrevented: false,
      preventDefault() {
        this.defaultPrevented = true;
      },
      stopPropagation() {},
      ...ev,
    };
    const handlers = [...(this.listeners.get(event.type) ?? [])];
    for (const fn of handlers) fn.call(this, event);
    if (event.type === "click" && typeof this.onclick === "function") this.onclick(event);
    if (event.type === "change" && typeof this.onchange === "function") this.onchange(event);
    return !event.defaultPrevented;
  }
  click() {
    this.dispatchEvent({ type: "click" });
  }
  scrollIntoView() {}
  focus() {
    this.ownerDocument.activeElement = this;
  }
  showModal() {
    this.open = true;
  }
  close() {
    this.open = false;
    this.dispatchEvent({ type: "close" });
  }
  contains(node) {
    let cur = node;
    while (cur) {
      if (cur === this) return true;
      cur = cur.parentNode;
    }
    return false;
  }
  getBoundingClientRect() {
    return { top: 0, bottom: 40, left: 0, right: 200, width: 200, height: 40 };
  }
  matches(selector) {
    return selector
      .split(",")
      .map(s => s.trim())
      .some(sel => this.#matchesSingle(sel));
  }
  #matchesSingle(sel) {
    if (!sel) return false;
    let rest = sel;
    const tagMatch = rest.match(/^[a-zA-Z0-9_-]+/);
    if (tagMatch) {
      if (this.localName !== tagMatch[0].toLowerCase()) return false;
      rest = rest.slice(tagMatch[0].length);
    }
    while (rest.length > 0) {
      if (rest[0] === ".") {
        const m = rest.slice(1).match(/^[a-zA-Z0-9_-]+/);
        if (!m || !this.classList.contains(m[0])) return false;
        rest = rest.slice(1 + m[0].length);
      } else if (rest[0] === "#") {
        const m = rest.slice(1).match(/^[a-zA-Z0-9_-]+/);
        if (!m || this.id !== m[0]) return false;
        rest = rest.slice(1 + m[0].length);
      } else if (rest[0] === "[") {
        const end = rest.indexOf("]");
        if (end < 0) return false;
        const inner = rest.slice(1, end);
        const eq = inner.indexOf("=");
        if (eq < 0) {
          if (!this.attrs.has(inner)) return false;
        } else {
          const k = inner.slice(0, eq).trim();
          const v = inner.slice(eq + 1).trim().replace(/^["']|["']$/g, "");
          if (this.getAttribute(k) !== v) return false;
        }
        rest = rest.slice(end + 1);
      } else {
        return false;
      }
    }
    return true;
  }
  closest(selector) {
    let cur = this;
    while (cur) {
      if (cur.nodeType === 1 && cur.matches(selector)) return cur;
      cur = cur.parentElement;
    }
    return null;
  }
  querySelectorAll(selector) {
    const out = [];
    const visit = el => {
      for (const child of el.children) {
        if (child.matches(selector)) out.push(child);
        visit(child);
      }
    };
    visit(this);
    return out;
  }
  querySelector(selector) {
    return this.querySelectorAll(selector)[0] ?? null;
  }
}

function createFakeEnv() {
  const storageMap = new Map();
  let setItemCount = 0;
  let removeItemCount = 0;
  const localStorage = {
    getItem(k) {
      return storageMap.has(k) ? storageMap.get(k) : null;
    },
    setItem(k, v) {
      setItemCount++;
      storageMap.set(k, String(v));
    },
    removeItem(k) {
      removeItemCount++;
      storageMap.delete(k);
    },
    clear() {
      storageMap.clear();
    },
    get _writes() {
      return setItemCount;
    },
    get _removes() {
      return removeItemCount;
    },
  };
  const win = {
    ResizeObserver: class { observe() {} unobserve() {} disconnect() {} },
    localStorage,
    requestAnimationFrame: callback => setImmediate(() => callback(performance.now())),
    cancelAnimationFrame: globalThis.clearImmediate,
    setTimeout: globalThis.setTimeout,
    clearTimeout: globalThis.clearTimeout,
    innerWidth: 1440,
    innerHeight: 900,
    addEventListener() {},
    removeEventListener() {},
    matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
  };
  const doc = {
    defaultView: win,
    getSelection() { return null; },
    activeElement: null,
    createDocumentFragment() {
      const fragment = new FakeElement("#document-fragment", doc);
      fragment.nodeType = 11;
      return fragment;
    },
    createElement(tag) {
      return new FakeElement(tag, doc);
    },
    createElementNS(_ns, tag) {
      return new FakeElement(tag, doc);
    },
    createTextNode(data) {
      return new FakeText(data, doc);
    },
    addEventListener() {},
    removeEventListener() {},
  };
  doc.documentElement = new FakeElement("html", doc);
  doc.body = new FakeElement("body", doc);
  doc.documentElement.appendChild(doc.body);
  return { doc, win, localStorage };
}

function unread(id) {
  return new Map([[id,{status:"unread",reading:{manual:true, unseen:false, failed:false}}]]);
}

function flatDirectory(read) {
  const { doc } = createFakeEnv();
  const store = createStore({
    sessions: [
      { sessionId: "saved", title: "Existing", cwd: "/ws" },
      { sessionId: "recent", title: "Latest", cwd: "/ws", lastActivityMs: 50 },
    ],
    workspaces: [], activeSessionId: null, recentNext: { token: "page" }, recentError: null,
  });
  const controller = { attention:new AttentionStore(), store, refreshRecentSessions: direction => read(direction, store) };
  const browser = createWorkspaceBrowser(doc, controller, () => {}, () => {}, () => true, new SlotRegistry());
  doc.body.append(browser.root);
  store.subscribe(browser.render);
  return { browser, store };
}

test("list owners restore focus only when the focused entry goes away", () => {
  for (const client of [true,false]) {
    const {doc} = createFakeEnv();
    const slots = new SlotRegistry();
    const name = "sidebar.footer.action";
    const list = doc.createElement("div");
    const fallback = doc.createElement("button");
    doc.body.append(list, fallback);
    const focusOnRemoval = () => fallback.focus();
    const show = client && slotList(list, slots, name,
      (item, host) => slots.mountContribution(item, host, item.id, {}, "root"), {focusOnRemoval});
    const outlet = !client && slots.mountSlotOutlet(list, name, {focusOnRemoval});
    if (show) show(true);
    const register = (id, order) => slots.register({
      slot:name, pluginId:"addon", id, order,
      render(host) {
        const button = doc.createElement("button");
        button.textContent = id;
        host.append(button);
      },
    });
    const remove = register("action",1);
    const button = list.querySelector("button");
    button.focus();
    const removePeer = register("peer",0);
    assert.equal(doc.activeElement,button);
    removePeer();
    assert.equal(doc.activeElement,button);
    remove();
    assert.equal(doc.activeElement === fallback, true, client ? "client list" : "slot outlet");
    if (show) show(undefined);
    else {
      const original = doc.createElement("button");
      outlet.update({only:"action",fallback:original});
      original.focus();
      let hidden = list.hidden;
      let interrupted = false;
      Object.defineProperty(list, "hidden", {
        get() { return hidden; },
        set(value) { hidden = value; if (value && list.contains(doc.activeElement)) interrupted = true; },
      });
      const discard = register("unrelated",2);
      discard();
      assert.equal(interrupted,false);
      assert.equal(list.firstChild === original,true);
      outlet.dispose();
    }
  }
});

test("row contributions keep published session identity through drafts, updates and folding", () => {
  const {doc} = createFakeEnv();
  const sessions = ["a","b","c","d"].map(sessionId => ({
    sessionId, title:sessionId, workspaceId:"one", cwd:"/one",
  }));
  sessions[2].draftKind = "shared";
  sessions[3].draftKind = "local";
  const store = createStore({
    sessions, activeWorkspaceId:"one", activeSessionId:null,
    workspaces:[{id:"one",name:"one",path:"/one",location:{kind:"local"}}],
  });
  const slots = new SlotRegistry();
  const plugin = slots.forGeneration("marks@1", "marks");
  const current = new Map();
  for (const slot of ["sidebar.session.row.leading","sidebar.session.row.trailing","sidebar.workspaces.session.row.action"]) {
    plugin.register({slot, id:slot, order:0, render(host, ctx) {
      const key = slot.split(".").at(-1) + ctx.props.sessionId;
      current.set(key,ctx);
      host.textContent = key;
      return () => current.delete(key);
    }});
  }
  const attention = new AttentionStore();
  const browser = createWorkspaceBrowser(doc, {store,attention,hasRetainedWorkspaceDraft:()=>false}, () => {}, () => {}, () => true, slots);
  doc.body.append(browser.root);
  store.subscribe(browser.render);
  browser.render();
  const entries = () => [...current.keys()].sort();
  assert.deepEqual(entries(), ["actiona","actionb","leadinga","leadingb","trailinga","trailingb"]);
  const stable = current.get("trailingb");
  const stale = current.get("actionb");
  const [a,b,c,d] = sessions;
  attention.rows.setState(unread("b"));
  store.setState(s => ({...s, sessions:[{...b, title:"edited"},a,{...c,draftKind:undefined},d]}));
  assert.deepEqual(entries(), ["actiona","actionb","actionc","leadinga","leadingc","trailinga","trailingb","trailingc"]);
  assert.equal(current.get("trailingb"),stable);
  assert.equal(stale.isActionValid(),false);
  assert.deepEqual(current.get("actionb").props,{sessionId:"b",displayTitle:"edited"});
  const toggle = browser.root.querySelector('[data-action="toggle-workspace"]');
  toggle.onclick();
  assert.equal(current.size,0);
  assert.equal(stable.isActionValid(),false);
  toggle.onclick();
  assert.equal(current.size,8);
  const before = current.get("actionc");
  browser.setViewOptions({ groupBy: "flat" });
  assert.equal(before.isActionValid(),false);
  assert.equal(current.size,8);
  browser.dispose();
  assert.equal(current.size,0);
});

test("workspace browser hides non-current blanks and pins the active blank first outside the 5-row page size", () => {
  const {doc} = createFakeEnv();
  const saved = Array.from({length: 6}, (_, i) => ({
    sessionId: `s${i}`, title: `Saved ${i}`, workspaceId: "ws", cwd: "/ws", lastActivityMs: 600 - i * 10,
  }));
  const blanks = [
    { sessionId: "b_local", title: null, draftKind: "local", workspaceId: "ws", cwd: "/ws" },
    { sessionId: "b_shared", title: null, draftKind: "shared", workspaceId: "ws", cwd: "/ws" },
  ];
  const store = createStore({
    sessions: [...blanks, ...saved],
    activeWorkspaceId: "ws",
    activeSessionId: "s0",
    workspaces: [{ id: "ws", name: "Repo", path: "/ws", location: { kind: "local" } }],
  });
  const browser = createWorkspaceBrowser(
    doc,
    { store, attention: new AttentionStore(), hasRetainedWorkspaceDraft: () => false },
    () => {}, () => {}, () => true, new SlotRegistry(),
  );
  doc.body.append(browser.root);
  store.subscribe(browser.render);
  browser.render();

  const ids = () => [...browser.root.querySelectorAll(".rsi-session-item")].map(el => el.dataset.sessionId);
  assert.deepEqual(ids(), ["s0", "s1", "s2", "s3", "s4"], "non-current local and shared blanks are hidden");

  store.setState(s => ({ ...s, activeSessionId: "b_local", activeSummary: blanks[0] }));
  assert.deepEqual(ids(), ["b_local", "s0", "s1", "s2", "s3", "s4"],
    "active blank pins first without displacing the 5 initial saved rows; other blanks stay hidden");

  browser.setViewOptions({ groupBy: "flat" });
  assert.deepEqual(ids(), ["b_local", "s0", "s1", "s2", "s3", "s4", "s5"],
    "flat view shows only the active blank first and hides other blanks");

  store.setState(s => ({ ...s, activeSessionId: "s0", activeSummary: saved[0] }));
  assert.deepEqual(ids(), ["s0", "s1", "s2", "s3", "s4", "s5"],
    "switching away hides the blank in flat view too");
  browser.dispose();
});

test("row effects stop when a registration hides its own directory or retires during mount", () => {
  const {doc} = createFakeEnv();
  for (const mode of ["early", "late", "hide", "reopen", "notify", "cleanup", "replace"]) {
    const slots = new SlotRegistry();
    const store = createStore({
      sessions:["first","second"].map(sessionId => ({
        sessionId, title:sessionId, workspaceId:"one", cwd:"/one",
      })),
      activeWorkspaceId:"one", activeSessionId:null,
      workspaces:[{id:"one",name:"one",path:"/one",location:{kind:"local"}}],
    });
    const slot = "sidebar.session.row.trailing";
    let browser;
    const issued = [];
    const register = () => slots.forGeneration("ext@1", "ext").register({
      slot, id:"status", order:1,
      render(host, ctx) {
        issued.push(ctx);
        if (mode === "cleanup") return () => browser.hide();
        if (mode === "replace") {
          if (issued.length === 1) {
            browser.hide();
            browser.render();
          }
          return;
        }
        if (mode === "hide" || mode === "reopen") browser.hide();
        else slots.discardGeneration("ext@1");
      },
    });
    if (mode === "notify") slots.subscribe(slot, () => browser.hide());
    if (mode === "early") register();
    browser = createWorkspaceBrowser(doc, {store,attention:new AttentionStore(),hasRetainedWorkspaceDraft:()=>false}, () => {}, () => {}, () => true, slots);
    doc.body.append(browser.root);
    browser.render();
    if (mode === "reopen") browser.hide();
    if (mode !== "early") register();
    if (mode === "reopen") browser.render();
    if (mode === "replace") {
      assert.equal(issued.length, 3);
      assert.deepEqual(issued.map(ctx => ctx.isActionValid()), [false,true,true]);
    } else assert.equal(issued.length, mode === "cleanup" ? 2 : mode === "notify" ? 0 : 1, mode);
    slots.discardGeneration("ext@1");
    assert(issued.every(ctx => !ctx.isActionValid()), mode);
    assert.equal(browser.root.querySelectorAll('[data-slot="sidebar.session.row.trailing"]').length, 0, mode);
    browser.dispose();
  }
});

test("Session rows and previews agree on elapsed time across a wall-clock minute", context => {
  const {doc} = createFakeEnv();
  const now = 90 * 60_000 + 30_000;
  context.mock.timers.enable({apis:["Date"], now});
  setLocale("en");
  const times = [180_001, 179_999, 3_599_999, 3_600_000, -1];
  const sessions = times.map((elapsed, i) => ({
    sessionId:String(i), title:String(i), workspaceId:"one", cwd:"/one", lastActivityMs:now - elapsed,
  }));
  const store = createStore({sessions, activeWorkspaceId:"one", activeSessionId:null,
    workspaces:[{id:"one",name:"one",path:"/one",location:{kind:"local"}}]});
  const controller = {store, attention:new AttentionStore(), hasRetainedWorkspaceDraft:() => false};
  const browser = createWorkspaceBrowser(doc, controller, () => {}, () => {}, () => true, new SlotRegistry());
  context.after(() => { browser.dispose(); setLocale("en"); });
  browser.render();
  const label = ({sessionId}) => browser.root.querySelector(`[data-session-id="${sessionId}"]`).getAttribute("data-tail-time");
  assert.deepEqual(sessions.map(label), ["3min","2min","59min","1h","now"]);
  for (const item of sessions) {
    const age = label(item);
    assert.equal(formatHoverRelativeTime(item.lastActivityMs), age === "now" ? age : age + " ago");
  }
  context.mock.timers.tick(1);
  setLocale("zh-CN");
  browser.render();
  assert.deepEqual(sessions.map(label), ["3分钟","3分钟","1小时","1小时","刚刚"]);
  assert.equal(formatHoverRelativeTime(sessions[1].lastActivityMs), "3分钟前");
});

test("workspace groups keep pending actions, focus and row identity across selection and reordering", async () => {
  const {doc} = createFakeEnv();
  const sessions = ["a","b","c"].map(sessionId => ({
    sessionId, title:sessionId, pinned:false, workspaceId:"one", cwd:"/one",
  }));
  const store = createStore({
    sessions, activeWorkspaceId:"one", activeSessionId:null,
    workspaces:["one","two"].map(id => ({id,name:id,path:"/" + id,location:{kind:"local"}})),
  });
  const pending = Promise.withResolvers();
  const calls = [];
  const controller = {
    attention:new AttentionStore(), store, hasRetainedWorkspaceDraft:() => false,
    setSessionPin(id, pinned) { calls.push([id,pinned]); return pending.promise; },
  };
  const browser = createWorkspaceBrowser(doc, controller, () => {}, () => {}, () => true, new SlotRegistry());
  doc.body.append(browser.root);
  store.subscribe(browser.render);
  browser.render();
  const pin = () => browser.root.querySelector('[data-pin-session="a"]');
  const first = pin();
  first.focus();
  const request = first.onclick();
  store.setState(s => ({...s, activeSessionId:"b"}));
  const again = pin().onclick();
  pending.resolve();
  await Promise.all([request,again]);
  assert.deepEqual(calls, [["a",true]]);
  assert.equal(pin(), first);
  assert.equal(pin().getAttribute("aria-busy"), null);
  const title = browser.root.querySelector('[data-session-id="b"]');
  assert.equal(title.getAttribute("aria-current"), "page");
  const [a,b,c] = sessions;
  controller.attention.rows.setState(unread("b"));
  store.setState(s => ({...s, sessions:[c,{...b, title:"Updated"},{...a,pinned:true}],
    workspaces:s.workspaces.toReversed()}));
  assert.equal(pin(), first);
  assert.ok(pin().classList.contains("is-pinned"));
  assert.equal(doc.activeElement, first);
  const rows = [...browser.root.querySelectorAll(".rsi-session-item")];
  assert.deepEqual(rows.map(row => row.dataset.sessionId), ["c","b","a"]);
  assert.equal(rows[1], title);
  assert.equal(title.title, "Updated");
  assert.equal(title.querySelector(".rsi-badge-attention").getAttribute("aria-label"),t("nav.unread"));
  controller.attention.rows.setState(new Map());
  store.setState(s => ({...s, sessions:[b], workspaces:s.workspaces.slice(1)}));
  assert.equal(pin(), null);
  assert.equal(browser.root.querySelectorAll(".rsi-workspace-group").length,1);
  assert.equal(title.querySelector(".rsi-badge-attention"), null);
  browser.dispose();
});

test("workspace moves use registered siblings and skip unchanged drops", () => {
  const {doc} = createFakeEnv();
  const workspaces = ["a","a/child","b"].map(id => ({id,name:id,path:"/"+id,location:{kind:"local"}}));
  const store = createStore({workspaces, sessions:[{sessionId:"other",title:"Loose",cwd:"/other"}],
    activeSessionId:null, activeWorkspaceId:null});
  const moves = [];
  const browser = createWorkspaceBrowser(doc, {
    store, attention:new AttentionStore(), hasRetainedWorkspaceDraft:()=>false,
    moveWorkspace:async (id,before) => { moves.push([id,before]); },
  }, ()=>{},()=>{},()=>true,new SlotRegistry());
  doc.body.append(browser.root);
  browser.setViewOptions({groupBy:"workspace-tree"});
  browser.render();
  const row = id => browser.root.querySelector(`[data-action="select-workspace"][data-workspace-id="${id}"]`);
  const down = id => row(id).onkeydown({altKey:true,key:"ArrowDown",preventDefault(){}});
  const drop = (id, over, clientY) => {
    row(id).parentElement.ondragstart({dataTransfer:{setData(){}}});
    row(over).parentElement.ondrop({clientY,preventDefault(){}});
    row(id).parentElement.ondragend();
  };
  assert(browser.root.querySelector('[data-session-id="other"]'));
  down("a/child");
  down("b");
  drop("a","b",-1);
  drop("b","a",9999);
  drop("a/child","b",9999);
  assert.deepEqual(moves, []);
  down("a");
  drop("a","b",9999);
  assert.deepEqual(moves, [["a",null],["a",null]]);
  browser.setViewOptions({groupBy:"workspace"});
  down("a");
  assert.deepEqual(moves.at(-1),["a","b"]);
  store.setState(s => ({...s,workspaces:workspaces.slice(0,2)}));
  browser.render();
  down("a");
  assert.deepEqual(moves.at(-1),["a",null]);
  browser.dispose();
});

test("a grouped refresh drops removed rows without losing the paging action or a renamed workspace", () => {
  const {doc} = createFakeEnv();
  const sessions = Array.from({length:14}, (_,i) => ({
    sessionId:String(i), title:String(i), workspaceId:"one", cwd:"/one",
  }));
  const ws = {id:"one", name:"alpha", path:"/one", location:{kind:"local"}};
  const store = createStore({sessions, activeWorkspaceId:"one", activeSessionId:"13", workspaces:[ws]});
  const attention = new AttentionStore();
  attention.rows.setState(unread("10"));
  const browser = createWorkspaceBrowser(doc, {store, attention, hasRetainedWorkspaceDraft:() => false}, () => {}, () => {}, () => true, new SlotRegistry());
  doc.body.append(browser.root);
  store.subscribe(browser.render);
  browser.render();
  const more = () => browser.root.querySelector('[data-action="more-in-workspace"]');
  const ids = () => [...browser.root.querySelectorAll(".rsi-session-item")].map(el => Number(el.dataset.sessionId));
  const toggle = browser.root.querySelector('[data-action="toggle-workspace"]');
  const page = more();
  const tail = browser.root.querySelector('[data-session-id="13"]');
  assert.deepEqual(ids(),[0,1,2,3,4,10,13]);
  store.setState(s => ({...s, sessions:sessions.slice(1), workspaces:[{...ws,name:"beta"}]}));
  assert.deepEqual(ids(),[1,2,3,4,5,10,13]);
  assert.equal(page,more());
  assert.ok(toggle.getAttribute("aria-label").includes("beta"));
  assert.ok(page.title.includes("beta"));
  page.click();
  assert.deepEqual(ids(),[1,2,3,4,5,6,7,8,9,10,13]);
  assert.equal(doc.activeElement.dataset.sessionId, "6");
  page.click();
  assert.equal(more(),null);
  assert.equal(tail.isConnected,true);
  toggle.click();
  assert.deepEqual(ids(),[]);
  toggle.click();
  assert.deepEqual(ids(),[1,2,3,4,5,10,13]);
  browser.setViewOptions({ groupBy: "flat" });
  assert.equal(browser.root.querySelectorAll(".rsi-workspace-group").length,0);
  browser.setViewOptions({ groupBy: "workspace" });
  assert.equal(browser.root.querySelectorAll(".rsi-session-flat-tree").length,0);
  assert.deepEqual(ids(),[1,2,3,4,5,10,13]);
  browser.dispose();
});

test("a closed directory releases its rows and restores the open page from the latest list", () => {
  const {doc} = createFakeEnv();
  const sessions = Array.from({length:12}, (_, i) => ({
    sessionId:String(i), title:"Session " + i, workspaceId:"one", cwd:"/one", pinned:false,
  }));
  const store = createStore({
    sessions, activeWorkspaceId:"one", activeSessionId:null, canArchive:true,
    workspaces:[{id:"one", name:"one", path:"/one", location:{kind:"local"}}],
  });
  const controller = {store, attention:new AttentionStore(), hasRetainedWorkspaceDraft:() => false};
  const browser = createWorkspaceBrowser(doc, controller, () => {}, () => {}, () => true, new SlotRegistry());
  doc.body.append(browser.root);
  const rows = () => browser.root.querySelectorAll(".rsi-session-item");
  browser.render();
  browser.root.querySelector('[data-action="more-in-workspace"]').click();
  assert.equal(rows().length, 10);
  browser.hide();
  assert.equal(rows().length, 0);
  store.setState(s => ({...s, sessions:sessions.slice(1), canArchive:false}));
  browser.render();
  assert.equal(rows().length, 10);
  assert.equal(rows()[0].dataset.sessionId, "1");
  assert.equal(browser.root.querySelector('[data-action="archive-session"]'), null);

  for (const groupBy of ["workspace", "flat"]) {
    browser.setViewOptions({groupBy:"flat"});
    const previous = new Set(rows());
    browser.setViewOptions({groupBy});
    store.setState(s => ({...s, sessions:[], activeSessionId:null}));
    browser.render();
    assert.equal(rows().length, 0);
    store.setState(s => ({...s, sessions, activeSessionId:"1"}));
    browser.render();
    browser.setViewOptions({groupBy:"flat"});
    assert.equal(rows().length, sessions.length);
    assert.ok([...rows()].every(row => !previous.has(row)), "retired rows cannot survive an empty publication");
    assert.equal(browser.root.querySelector('[data-session-id="1"]').getAttribute("aria-selected"), "true");
  }
  browser.dispose();
});

test("flat paging waits for a page update when another read owns the directory", async () => {
  const calls = [];
  const { browser, store } = flatDirectory(async (direction, state) => {
    calls.push(direction);
    // The first read is skipped. End the listing on the next read so a retry loop cannot starve the test.
    if (calls.length === 2) state.setState(s => ({ ...s, recentNext: null }));
  });
  browser.setViewOptions({ groupBy: "flat" });
  browser.render();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(calls, ["next"]);
  store.setState(s => ({ ...s, recentNext: { token: "new page" } }));
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(calls, ["next", "next"]);
  browser.dispose();
});

test("flat paging recovers from an expired cursor with a first-page refresh and current labels", async () => {
  const calls = [];
  const { browser } = flatDirectory(async (direction, state) => {
    calls.push(direction);
    state.setState(s => ({ ...s, recentError: direction === "next" ? "Cursor expired" : null }));
  });
  const { root } = browser;
  root.scrollHeight = 2000;
  browser.setViewOptions({ groupBy: "flat" });
  browser.render();
  const page = () => root.querySelector('[data-action="page-sessions"]');
  assert.equal(page().textContent, t("nav.loadOlder"));
  await page().onclick();
  page().focus();
  assert.equal(page().textContent, t("tasks.refresh"));
  assert.equal(root.querySelector('[role="status"]').textContent, "Cursor expired");
  assert.equal(root.querySelector('[data-session-id="saved"]').textContent, "Existing");
  await page().onclick();
  assert.deepEqual(calls, ["next", "first"]);
  assert.equal(root.ownerDocument.activeElement.dataset.sessionId, "recent");
  assert.equal(page().textContent, t("nav.loadOlder"));
  assert.equal(root.querySelector('[role="status"]'), null);
  browser.dispose();
});

test("workspace-browser persists rsi.workspace.view lazily only when non-default and auto-pages 256-session batches continuously", async () => {
  const { doc, localStorage } = createFakeEnv();
  const makeBatch = (start, count) =>
    Array.from({ length: count }, (_, idx) => ({
      sessionId: `conv-${String(start + idx).padStart(5, "0")}`,
      title: `Session Corpus ${String(start + idx).padStart(5, "0")}`,
      cwd: "/tmp/ws",
      workspaceId: "ws-1",
      lastActivityMs: 1_700_000_000_000 + (3000 - (start + idx)) * 1000,
    }));

  const store = createStore({
    workspaces: [{ id: "ws-1", name: "ws", path: "/tmp/ws", location: { kind: "local" } }],
    sessions: makeBatch(1, 256),
    activeWorkspaceId: "ws-1",
    activeWorkspace: {location:{kind:"local"}, path:"/tmp/ws"},
    activeSessionId: null,
    activeSummary: undefined,
    recentNext: "cursor-256",
    recentError: null,
    canArchive: true,
  });

  const refreshCalls = [];
  const controller = {
    attention:new AttentionStore(), store,
    hasRetainedWorkspaceDraft: () => false,
    async selectSession() {},
    async refreshRecentSessions(direction, limit) {
      refreshCalls.push({ direction, limit });
      const snap = store.getSnapshot();
      const loaded = snap.sessions.length;
      if (loaded >= 768) {
        store.setState(s => ({ ...s, recentNext: null }));
        return;
      }
      const nextBatch = makeBatch(loaded + 1, 256);
      const total = loaded + nextBatch.length;
      store.setState(s => ({
        ...s,
        sessions: [...s.sessions, ...nextBatch],
        recentNext: total >= 768 ? null : `cursor-${total}`,
      }));
    },
  };

  const browser = createWorkspaceBrowser(doc, controller, () => {}, () => {}, () => true, new SlotRegistry());
  doc.body.appendChild(browser.root);
  browser.render();

  assert.equal(browser.getViewOptions().groupBy, "workspace");
  assert.deepEqual(browser.getViewOptions(), {
    groupBy: "workspace",
    orderBy: "updated",
    archivedFilter: "default",
  });
  assert.equal(localStorage._writes, 0, "default workspace mode must perform zero localStorage writes");
  assert.equal(localStorage.getItem("rsi.workspace.view"), null);

  // Switch to flat mode -> persists rsi.workspace.view JSON and renders virtualized list.
  browser.setViewOptions({ groupBy: "flat" });
  assert.deepEqual(JSON.parse(localStorage.getItem("rsi.workspace.view")), {
    groupBy: "flat",
    orderBy: "updated",
    archivedFilter: "default",
  });
  assert.equal(localStorage._writes, 1);

  // Scroll to bottom -> continuous auto-paging fetches remaining batches at limit=256.
  browser.root.scrollTop = browser.root.scrollHeight;
  browser.root.dispatchEvent({ type: "scroll" });
  for (let i = 0; i < 10; i++) {
    await new Promise(resolve => setTimeout(resolve, 5));
    if (store.getSnapshot().recentNext === null) break;
    browser.render();
    browser.root.scrollTop = browser.root.scrollHeight;
  }

  assert.equal(store.getSnapshot().sessions.length, 768);
  assert.equal(store.getSnapshot().recentNext, null);
  assert.ok(refreshCalls.length >= 2 && refreshCalls.every(c => c.direction === "next" && c.limit === 256));

  const mountedFlatRows = browser.root.querySelectorAll(".rsi-session-flat-row").length;
  assert.ok(mountedFlatRows > 0 && mountedFlatRows <= 48, `expected <= 48 mounted flat rows, got ${mountedFlatRows}`);

  // Remounting reads persisted rsi.workspace.view directly without extra writes.
  const browser2 = createWorkspaceBrowser(doc, controller, () => {}, () => {}, () => true, new SlotRegistry());
  assert.equal(browser2.getViewOptions().groupBy, "flat");
  assert.equal(localStorage._writes, 1);

  // Switching back to default ("workspace", "updated", "default") removes the key.
  browser2.setViewOptions({ groupBy: "workspace" });
  assert.equal(localStorage.getItem("rsi.workspace.view"), null);
  assert.equal(localStorage._removes, 1);

  browser.dispose();
  browser2.dispose();
});

test("archive filter changes while searching defer directory reads until visible, then follow its current revision", async () => {
  const { doc } = createFakeEnv();
  const revisions = [];
  const controller = {
    attention:new AttentionStore(),
    store:createStore({
      workspaces:[{id:"ws",name:"Workspace",path:"/ws",location:{kind:"local"}}], sessions:[],
      activeWorkspaceId:"ws", activeWorkspace:{path:"/ws",location:{kind:"local"}},
    }),
    hasRetainedWorkspaceDraft: () => false,
    directorySnapshot:{revision:"unread"},
    async searchConversations(query, after, signal, archived) {
      assert.equal(query,"");
      assert.equal(archived,true);
      const revision = this.directorySnapshot.revision;
      revisions.push(revision);
      return {metadata_revision:revision, entries:revision==="unread" ? [
        {session:"archived",workspace:"ws",path:"/ws",metadata:{archived:true,title:"Older title"}},
      ] : []};
    },
  };
  const browser = createWorkspaceBrowser(doc, controller, () => {}, () => {}, () => true, new SlotRegistry());
  doc.body.append(browser.root);
  const archived = () => browser.root.querySelector('[data-session-id="archived"]');
  try {
    browser.render();
    browser.hide();
    browser.setViewOptions({archivedFilter:"only"});
    assert.deepEqual(revisions,[]);
    browser.render();
    await new Promise(resolve => setImmediate(resolve));
    assert.ok(archived());
    browser.render();
    browser.hide();
    controller.directorySnapshot = {revision:"restored"};
    browser.setViewOptions({archivedFilter:"show"});
    assert.deepEqual(revisions,["unread"]);
    browser.render();
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(archived(),null);
    assert.deepEqual(revisions,["unread","restored"]);
  } finally {
    browser.dispose();
  }
});

test("flat manual order keeps other workspaces, pins and archive positions intact", () => {
  const order = new Map([
    ["a",{workspace:"one",rank:4,pinned:false}],
    ["b",{workspace:"two",rank:0,pinned:false}],
    ["c",{workspace:"one",rank:0,pinned:false}],
    ["d",{workspace:"one",rank:1,pinned:true}],
    ["offpage",{workspace:"one",rank:2,pinned:false}],
  ]);
  const [a,b,c,d] = [...order].map(([sessionId,{workspace,pinned}]) => ({sessionId,workspaceId:workspace,pinned}));
  const rows = [d,a,b,{sessionId:"archived",archived:true,workspaceId:"one"},c];
  orderFlatWorkspaceSessions(rows,order);
  assert.deepEqual(rows.map(r=>r.sessionId),["d","c","b","archived","a"]);
  assert.equal(sessionMove(order,a,c,true),"offpage");
  assert.equal(sessionMove(order,c,a,true),null);
  assert.equal(sessionMove(order,a,{sessionId:"offpage",workspaceId:"one"},true),undefined);
  for (const target of [b,d,{...c,archived:true}]) assert.throws(()=>sessionMove(order,a,target,false));
});

test("manual view reuses one authorized order until the directory changes, even at the same revision", async () => {
  const {doc} = createFakeEnv();
  const reads = [];
  const controller = {
    attention:new AttentionStore(),
    store:createStore({
      workspaces:[{id:"ws",name:"Workspace",path:"/ws",location:{kind:"local"}}],
      sessions:["a","b"].map((sessionId,i)=>({sessionId,title:sessionId,workspaceId:"ws",cwd:"/ws",lastActivityMs:10-i})),
      activeWorkspaceId:"ws", activeSessionId:null, connected:true,
    }),
    directorySnapshot:{revision:"7"},
    hasRetainedWorkspaceDraft:()=>false,
    mux:{hostEpoch:"host", call(path,req,signal) {
      const read = Promise.withResolvers();
      reads.push({...read,path,req,signal});
      return read.promise;
    }},
  };
  const browser=createWorkspaceBrowser(doc,controller,()=>{},()=>{},()=>true,new SlotRegistry());
  doc.body.append(browser.root);
  const ids=()=>browser.root.querySelectorAll(".rsi-session-item").map(row=>row.dataset.sessionId);
  const reply=async (read,ids,host_epoch="host")=>{
    read.resolve({
      scope:{kind:"all"},host_epoch,metadata_revision:"7",
      membership:ids ? {
        kind:"available",groups:[{workspace:"ws"}],
        members:ids.map((session,account_position)=>({session,group:0,pinned:false,archived:false,account_position})),
      }:{kind:"too_large"},
    });
    await new Promise(resolve=>setImmediate(resolve));
  };
  try {
    browser.render();
    assert.deepEqual(ids(),["a","b"]);
    assert.equal(reads.length,0);
    browser.setViewOptions({orderBy:"manual"});
    browser.render();
    assert.equal(reads.length,1);
    assert.match(reads[0].path,/\/navigation\/order_seed\/4\/read$/);
    assert.deepEqual(reads[0].req,{kind:"all"});
    controller.directorySnapshot={revision:"7"};
    browser.render();
    assert(reads[0].signal.aborted);
    await reply(reads[1],["b","a"]);
    await reply(reads[0],["a","b"]);
    assert.deepEqual(ids(),["b","a"]);
    browser.setViewOptions({groupBy:"workspace-tree"});
    assert.equal(reads.length,2);
    controller.directorySnapshot={revision:"7"};
    browser.render();
    await reply(reads[2],null);
    assert.deepEqual(ids(),["a","b"]);
    const status=()=>browser.root.querySelector('[role="status"]')?.textContent;
    assert.equal(status(),t("nav.orderTooLarge"));
    browser.render();
    assert.equal(reads.length,3);
    controller.directorySnapshot={revision:"7"};
    browser.render();
    await reply(reads[3],["b","a"],"other");
    assert.deepEqual(ids(),["a","b"]);
    assert.equal(status(),t("nav.orderUnavailable"));
    browser.setViewOptions({orderBy:"manual"});
    assert.equal(status(),undefined);
    browser.setViewOptions({orderBy:"updated"});
    assert.equal(reads.length,5);
    assert(reads[4].signal.aborted);
    await reply(reads[4],["b","a"]);
    assert.deepEqual(ids(),["a","b"]);
  } finally {
    browser.dispose();
  }
});

test("directory pages sparse archives separately and refreshes them after a failed continuation", async () => {
  const {doc} = createFakeEnv();
  const previous = globalThis.CSS;
  globalThis.CSS = {escape:String};
  const reads = [];
  const activePage = {active:1};
  const controller = {
    attention:new AttentionStore(),
    store:createStore({
      workspaces:[{id:"ws",name:"Workspace",path:"/ws",location:{kind:"local"}}],
      sessions:[{sessionId:"current",title:"Active",workspaceId:"ws",cwd:"/ws",lastActivityMs:5}],
      recentNext:activePage, activeWorkspaceId:"ws", activeWorkspace:{path:"/ws",location:{kind:"local"}},
    }),
    hasRetainedWorkspaceDraft: () => false,
    directorySnapshot:{revision:"one"},
    searchConversations(query, after, signal, archived) {
      const {promise,resolve,reject} = Promise.withResolvers();
      reads.push({query, after, signal, archived, resolve, reject});
      return promise;
    },
  };
  const browser = createWorkspaceBrowser(doc, controller, () => {}, () => {}, () => true, new SlotRegistry());
  const {root} = browser;
  doc.body.append(root);
  const archivePage = () => root.querySelector('[data-action="page-archives"]');
  const active = () => root.querySelector('[data-action="page-sessions"]');
  const empty = () => root.querySelector('[data-action="reset-archived-filter"]');
  const rows = () => root.querySelectorAll(".rsi-session-item").map(row => row.dataset.sessionId);
  const complete = async (read, sessions, next = null, revision = controller.directorySnapshot.revision) => {
    read.resolve({metadata_revision:revision,next,entries:sessions.map(session => ({
      session,workspace:"ws",path:"/ws",metadata:{archived:true,title:session},last_activity_ms:"10",
    }))});
    await new Promise(resolve => setImmediate(resolve));
  };
  try {
    browser.render();
    browser.setViewOptions({archivedFilter:"only"});
    assert.equal(active(),null);
    assert.equal(root.getAttribute("aria-busy"),"true");
    assert.equal(empty(),null);
    await complete(reads[0],[],{from:"sparse"});
    assert.equal(root.getAttribute("aria-busy"),null);
    assert.equal(empty(),null);
    assert.ok(archivePage());
    archivePage().focus();
    const next = archivePage().onclick();
    assert.deepEqual(reads[1].after,{from:"sparse"});
    assert.equal(archivePage().getAttribute("aria-busy"),"true");
    await archivePage().onclick();
    assert.equal(reads.length,2);
    await complete(reads[1],["older"],{from:"more"});
    await next;
    assert.deepEqual(rows(),["older"]);
    assert.equal(doc.activeElement.dataset.sessionId,"older");
    const failed = archivePage().onclick();
    reads[2].reject(new Error("Expired cursor"));
    await failed;
    assert.deepEqual(rows(),["older"]);
    assert.ok(root.querySelector('[role="status"]'));
    assert.equal(archivePage().textContent,t("nav.refreshArchived"));
    const refresh = archivePage().onclick();
    assert.equal(reads[3].after,null);
    await complete(reads[3],["fresh"],{from:"obsolete"});
    await refresh;
    assert.deepEqual(rows(),["fresh"]);
    assert.equal(root.querySelector('[role="status"]'),null);
    const old = archivePage().onclick();
    browser.setViewOptions({archivedFilter:"show"});
    assert(reads[4].signal.aborted);
    assert.equal(reads[5].after,null);
    await complete(reads[5],["archive"],{from:"current"});
    await complete(reads[4],["obsolete"]);
    await old;
    assert.deepEqual(rows(),["archive","current"]);
    assert.ok(active() && archivePage());
    // A grant change replaces the authorized page without a metadata write.
    controller.directorySnapshot = {revision:"one"};
    browser.render();
    assert.deepEqual(rows(),["current"]);
    assert.equal(reads[6].after,null);
    await complete(reads[6],[],null,"two");
    assert.equal(reads.length,7, "a finite reply ahead of the live page does not trigger another read");
    assert.equal(archivePage(),null);
    assert.deepEqual(rows(),["current"]);
    browser.setViewOptions({archivedFilter:"only"});
    await complete(reads[7],[]);
    assert.ok(empty());
    assert(reads.every(({query, archived}) => query === "" && archived === true));
  } finally {
    browser.dispose();
    globalThis.CSS = previous;
  }
});

function historyDirectory(archivedFilter = "default") {
  return {
    labels: (workspaces = []) => workspaceLabels(workspaces),
    getViewOptions: () => ({ archivedFilter }),
    setViewOptions(options) { archivedFilter = options.archivedFilter; },
  };
}

test("history and the directory share archive scope for title and message hits across frames", async () => {
  const {doc, win} = createFakeEnv();
  const previous = globalThis.window;
  globalThis.window = win;
  const filters = [], streams = [], restored = [];
  const directory = historyDirectory();
  const search = createHistorySearch(doc, {
    store: createStore({sessions:[{sessionId:"old",title:"Find formerly active",cwd:"/ws"}],canArchive:true}),
    async searchConversations(query, after, signal, archived) {
      filters.push(archived);
      return { entries: archived === false ? [] : [
        {session:"named",path:"/archived",metadata:{title:"Find saved",archived:true}},
      ], next:null, can_archive:true };
    },
    mux: { subscribe(_path, _input, handlers) {
      streams.push(handlers);
      return () => { handlers.stopped = true; };
    }},
    async archiveSession(id, action) { restored.push([id,action]); },
  }, () => {}, directory);
  doc.body.append(search.element);
  try {
    const form = search.element.querySelector("form");
    const selector = form.querySelector("select");
    const input = form.querySelector("input[role='searchbox']");
    input.value = "find";
    form.dispatchEvent({type:"submit"});
    const emit = async stream => {
      const match = id => ({
        scope:{conversation:{kind:id==="journal"?"external":"native",id}},
        hit:{preview:"Find "+id},highlights:[],label:"/ws",
      });
      stream.onItem({type:"matches",labels:{
        old:{title:"Find older",archived:true},live:{title:"Current",archived:false},
      },matches:["live","old","journal"].map(match)});
      stream.onItem({type:"matches",labels:{},matches:[match("old")]});
      await new Promise(resolve => setImmediate(resolve));
    };
    const ids = () => [...form.querySelectorAll("[data-session-id]")].map(b=>b.dataset.sessionId).sort();
    await emit(streams[0]);
    assert.deepEqual(ids(), ["live"]);
    assert(form.textContent.includes("Find journal"));
    assert.equal(selector?.value,"default");
    selector.value = "only";
    selector.dispatchEvent({type:"change"});
    assert.equal(input.value,"find");
    assert.equal(directory.getViewOptions().archivedFilter, "only");
    assert.equal(streams[0].stopped,true);
    await emit(streams[0]);
    await emit(streams[1]);
    assert.deepEqual(ids(), ["named","old"]);
    assert(!form.textContent.includes("Find journal"));
    assert.equal(form.querySelector("summary").textContent,"+1");
    assert.equal(form.querySelectorAll("[data-action='restore-archived']").length,2);
    selector.value = "show";
    selector.dispatchEvent({type:"change"});
    await emit(streams[2]);
    assert.deepEqual(ids(), ["live","named","old"]);
    assert.deepEqual(filters,[false,true,null]);
    const restore = form.querySelector("[data-session-id='old']").parentElement.querySelector("[data-action='restore-archived']");
    restore.focus();
    restore.click();
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(restored,[["old","restore"]]);
    assert.equal(streams.length,4);
    assert.equal(doc.activeElement,input);
  } finally {
    search.dispose();
    globalThis.window = previous;
  }
});

test("a new authorized directory retires prior search results without interrupting composition", () => {
  const {doc, win} = createFakeEnv();
  const previous = globalThis.window;
  globalThis.window = win;
  const streams = [];
  const controller = {
    directorySnapshot:{revision:"7"},
    store:createStore({sessions:[{sessionId:"remote",title:"Remote",cwd:"/ws"}]}),
    mux:{ subscribe(_path, _input, handlers) {
      streams.push(handlers);
      return () => { handlers.stopped = true; };
    }},
    async searchConversations() { return {entries:[],next:null}; },
  };
  const search = createHistorySearch(doc,controller,() => {},historyDirectory());
  doc.body.append(search.element);
  try {
    const form = search.element.querySelector("form");
    const input = form.querySelector("input");
    const row = () => form.querySelector("[data-session-id='remote']");
    assert.ok(row());
    input.value = "Remote";
    form.dispatchEvent({type:"submit"});
    search.syncDirectory();
    assert.equal(streams.length,1);
    assert.equal(streams[0].stopped,undefined);
    row().focus();
    controller.store.setState({sessions:[]});
    controller.directorySnapshot = {revision:"7"};
    search.syncDirectory();
    assert.ok(!row());
    assert.equal(doc.activeElement,input);
    assert.equal(input.value,"Remote");
    assert(streams[0].stopped);
    input.value = "拼";
    input.dispatchEvent({type:"input",isComposing:true});
    controller.directorySnapshot = {revision:"8"};
    search.syncDirectory();
    assert.equal(form.getAttribute("aria-busy"),null);
    assert.equal(streams.length,1);
  } finally {
    search.dispose();
    globalThis.window = previous;
  }
});

test("search identifies equal paths by execution target and follows a rename without another query", async () => {
  const {doc, win} = createFakeEnv();
  const previous = globalThis.window;
  globalThis.window = win;
  const local = {id:"local",name:"Local",path:"/same",location:{kind:"local"}};
  const remote = {...local,id:"ssh",name:"Remote",location:{kind:"ssh",target:"server"}};
  const sessions = [local,remote,local].map((workspace, i) => ({
    sessionId:"id"+i,title:"Note",cwd:"/same",workspaceCoordinates:workspace,
    workspaceId:i===2?local.id:undefined,
  }));
  const store = createStore({workspaces:[local,remote],sessions});
  let reads = 0, streams = 0;
  const controller = {
    store, directorySnapshot:{revision:"12"},
    async searchConversations() { reads++; return {entries:[],next:null}; },
    mux:{subscribe() { streams++; return () => {}; }},
  };
  const search = createHistorySearch(doc,controller,() => {},historyDirectory());
  doc.body.append(search.element);
  try {
    const rows = () => search.element.querySelectorAll(".rsi-search-result-row");
    const hints = () => [...rows()].map(row=>row.getAttribute("aria-description"));
    assert.deepEqual(hints(),["Local","Remote · server","Local"]);
    const form = search.element.querySelector("form");
    form.querySelector("input").value = "note";
    form.dispatchEvent({type:"submit"});
    await Promise.resolve();
    const current = rows()[0];
    current.focus();
    store.setState(s=>({...s,workspaces:[{...local,name:"Renamed"},remote]}));
    search.syncDirectory();
    assert.equal(doc.activeElement,current);
    assert.deepEqual(hints(),["Renamed","Remote · server","Renamed"]);
    store.setState(s=>({...s,workspaces:[remote]}));
    search.syncDirectory();
    assert.deepEqual(hints(),["same","Remote · server","same"]);
    store.setState(s=>({...s,workspaces:[]}));
    search.syncDirectory();
    assert.deepEqual(hints(),["same","same · SSH server","same"]);
    assert.deepEqual([...rows()].map(row=>row.title),["/same","server:/same","/same"]);
    assert.deepEqual([reads,streams],[1,1]);
  } finally {
    search.dispose();
    globalThis.window = previous;
  }
});

test("History matches displayed workspace names against the same registered and inferred Sessions as its hints", () => {
  const {doc, win} = createFakeEnv();
  const previous = globalThis.window;
  globalThis.window = win;
  const local = {id:"l",name:"Violet Nimbus",path:"/shared",location:{kind:"local"}};
  const remote = {id:"r",name:"星云",path:"/shared",location:{kind:"ssh",target:"node"}};
  const peer = {...remote,id:"p",name:"Quarry",location:{kind:"ssh",target:"peer"}};
  const sessions = [
    {sessionId:"a",workspaceCoordinates:local},
    {sessionId:"b",workspaceCoordinates:remote},
    {sessionId:"c",workspaceId:"l",workspaceCoordinates:remote},
    {sessionId:"d",workspaceId:"removed",workspaceCoordinates:local},
    {sessionId:"e",workspaceId:"removed",workspaceCoordinates:remote,draftKind:"local"},
    {sessionId:"f",workspaceCoordinates:peer},
  ].map(row => ({...row,cwd:"/shared",title:"Note"}));
  const store = createStore({sessions,workspaces:[local,remote,peer]});
  const search = createHistorySearch(doc,{store},() => {},historyDirectory());
  try {
    const field = search.element.querySelector("input");
    const matches = query => {
      field.value = query;
      field.dispatchEvent({type:"input",isComposing:true});
      return [...search.element.querySelectorAll(".rsi-search-result-row")].map(button => button.dataset.sessionId);
    };
    assert.deepEqual(matches("violet nimbus"),["a","c"]);
    assert.deepEqual(matches("星云"),["b"]);
    assert.deepEqual(matches("NODE"),["b"]);
    assert.deepEqual(matches("quarry"),["f"]);
    store.setState(s => ({...s,workspaces:[{...local,name:"Alpine"},remote,peer]}));
    search.syncDirectory();
    assert.deepEqual(matches("violet"),[]);
    assert.deepEqual(matches("ALPINE"),["a","c"]);
    assert.deepEqual(matches("/shared"),["a","b","c","d","f"]);
  } finally {
    search.dispose();
    globalThis.window = previous;
  }
});

test("private SSH drafts follow their exact workspace grant even without a Session publication", () => {
  const {doc, win} = createFakeEnv();
  const previous = globalThis.window;
  globalThis.window = win;
  const remote = {id:"one",name:"Workspace",location:{kind:"ssh",target:"target"},path:"/remote"};
  const local = {...remote,id:"two",location:{kind:"local"}};
  const sessions = [remote,local].map(({id,path,location})=>({
    sessionId:id,workspaceId:id,workspaceCoordinates:{location,path},title:null,
    draftKind:"local",cwd:path,isFork:true,
  }));
  const controller = {directorySnapshot:{revision:"12"}, store:createStore({sessions,workspaces:[remote,local]})};
  const search = createHistorySearch(doc,controller,() => {},historyDirectory());
  doc.body.append(search.element);
  try {
    const row = id => search.element.querySelector(`[data-session-id='${id}']`);
    const original = row("one");
    original.focus();
    controller.store.setState({sessions,workspaces:[{...remote,name:"Renamed"},local]});
    search.syncDirectory();
    assert.ok(row("one") === original && doc.activeElement === original);
    assert.equal(original.getAttribute("aria-description"),"Renamed · target");
    controller.store.setState({sessions,workspaces:[local]});
    search.syncDirectory();
    assert.ok(!row("one"),"unavailable SSH draft should leave the results");
    assert.ok(row("two"));
    controller.store.setState({sessions,workspaces:[remote,local]});
    search.syncDirectory();
    assert.ok(row("one"));
  } finally {
    search.dispose();
    globalThis.window = previous;
  }
});

test("history renders the current native label with its first excerpt without another lookup and keeps external records separate", async () => {
  const { doc, win } = createFakeEnv();
  const prevWindow = globalThis.window;
  globalThis.window = win;
  const lookups = [];
  let selected;
  const controller = {
    store: createStore({ sessions: [{ sessionId: "loaded", title: "Loaded title", cwd: "/ws" }] }),
    mux: {
      async call(path, body) {
        lookups.push([path, body]);
        throw new Error(path);
      },
      subscribe(path, body, handlers) {
        assert.ok(path.endsWith("/history/search-stream/2/stream"));
        handlers.onItem({
          type: "matches",
          labels: body.query === "retry" ? {} : { loaded: { title: "Fresh title", archived: false }, older: { title: "Saved title", archived: true } },
          matches: ["loaded", "older", "remote", "missing", "older", "remote"].map((id, i) => ({
            label: "Workspace",
            scope: { conversation: { kind: id === "remote" ? "external" : "native", id } },
            hit: { preview: "match " + i },
            highlights:[{start:0,end:5}],
          })),
        });
        handlers.onItem({type:"done",progress:{discovery_complete:true,pending_sources:0}});
        handlers.onEnd();
        return () => {};
      },
    },
    async searchConversations(){return {entries:[],next:null,can_archive:false};},
    async selectSession(item) { selected = item; },
  };
  const search = createHistorySearch(doc, controller, () => {}, historyDirectory("show"));
  try {
    const input = search.element.querySelector("input[role='searchbox']");
    input.value = "match";
    input.dispatchEvent({ type: "input" });
    search.element.querySelector("form").dispatchEvent({ type: "submit" });
    await new Promise(resolve => setImmediate(resolve));
    const rows = search.element.querySelector("[data-history='messages']").children;
    assert.deepEqual(lookups, []);
    assert.deepEqual(Array.from(rows, row => row.children[0].textContent),
      ["Fresh title", "Saved title", "remote", "missing", "remote"]);
    controller.store.setState(s => ({...s,activeSessionId:"missing"}));
    search.syncDirectory();
    assert.equal(rows[3].firstElementChild.getAttribute("aria-current"), "page");
    controller.store.setState(s => ({...s,activeSessionId:"remote"}));
    search.syncDirectory();
    assert.ok([...rows].every(row => !row.firstElementChild.hasAttribute("aria-current")));
    assert.equal(rows[1].querySelector("summary").textContent, "+1");
    const extra = rows[1].querySelector("details");
    assert.ok(!extra.querySelector("p"));
    extra.open = true;
    extra.dispatchEvent({type:"toggle"});
    assert.deepEqual(Array.from(rows[1].querySelectorAll("p"), child => child.textContent),
      ["match 1", "match 4"]);
    rows[1].dispatchEvent({type:"click",target:rows[1].querySelector("summary")});
    rows[1].dispatchEvent({type:"click",target:rows[1].children[0]});
    doc.getSelection = () => ({isCollapsed:false});
    rows[1].dispatchEvent({type:"click",target:rows[1].querySelector("p")});
    assert.equal(selected, undefined);
    doc.getSelection = () => null;
    rows[1].click();
    assert.equal(selected.sessionId, "older");
    assert.equal(selected.title, "Saved title");
    assert.equal(selected.archived, true);
    input.value = "retry";
    input.dispatchEvent({type:"input"});
    search.element.querySelector("form").dispatchEvent({type:"submit"});
    const fresh = search.element.querySelector("[data-history='messages']").children;
    assert.deepEqual(Array.from(fresh, row => row.children[0].textContent),
      ["Loaded title", "older", "remote", "missing", "remote"],
      "an unavailable label may fall back to the loaded directory but never to another query's metadata");
    input.value = "loaded";
    search.element.querySelector("form").dispatchEvent({type:"submit"});
    const recent = search.element.querySelector("[data-history='recent']");
    assert.ok(recent.querySelector("p"), "a matching local title received the native excerpt");
    controller.mux.call = async () => ({text:"Source original", has_more:false});
    const external = [...search.element.querySelectorAll("button")].find(el => el.textContent === "remote");
    const standalone = external.parentElement.parentElement;
    external.click();
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(standalone.textContent, "Source original");
    assert.equal(recent.childElementCount, 0);
  } finally {
    search.dispose();
    globalThis.window = prevWindow;
  }
});

test("external history retries the next page in place and Back cancels a pending read", async () => {
  const { doc, win } = createFakeEnv();
  const prevWindow = globalThis.window;
  globalThis.window = win;
  const reads = [], queries = [];
  const controller = {
    store:createStore({sessions:[]}),
    mux:{
      subscribe(path, {query}, handlers) {
        queries.push(query);
        handlers.onItem({type:"matches", labels:{}, matches:[{
          label:"Source", scope:{conversation:{kind:"external", id:"journal"}},
          hit:{preview:"entry"}, highlights:[],
        }]});
        handlers.onItem({type:"done", progress:{discovery_complete:true,pending_sources:0}});
        return () => {};
      },
      call(path, {offset}, signal) {
        return new Promise((resolve,reject) => reads.push({offset,signal,resolve,reject}));
      },
    },
    async searchConversations(){return {entries:[],next:null,can_archive:false};},
  };
  const search = createHistorySearch(doc, controller, () => {}, historyDirectory("default"));
  try {
    const input = search.element.querySelector("input");
    const messages = search.element.querySelector('[data-history="messages"]');
    const footer = search.element.querySelector("footer");
    const form = search.element.querySelector("form");
    input.value = "entry";
    form.dispatchEvent({type:"submit"});
    search.scroll.scrollTop = 120;
    messages.querySelector("button").click();
    const back = search.element.querySelector('[aria-label="Back to results"]');
    assert.equal(back?.localName, "button");
    assert.equal(doc.activeElement, back);
    assert.equal(search.scroll.scrollTop, 0);
    assert.equal(messages.textContent, "");
    reads[0].resolve({text:"猫", next_offset:3, has_more:true});
    await new Promise(resolve => setImmediate(resolve));
    const more = footer.querySelector("button");
    more.focus();
    more.click();
    more.click();
    assert.deepEqual(reads.map(r => r.offset), [0,3]);
    reads[1].reject(new Error("offline"));
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(messages.textContent, "猫");
    assert.equal(footer.textContent, "Retry");
    assert.equal(doc.activeElement, more);
    more.click();
    reads[2].resolve({text:"咪", next_offset:6, has_more:true});
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(messages.querySelector("article").textContent, "猫咪");
    assert.ok(messages.contains(doc.activeElement));
    more.click();
    assert.deepEqual(reads.map(r => r.offset), [0,3,3,6]);
    back.click();
    assert.equal(reads[3].signal.aborted, true);
    reads[3].resolve({text:"late", has_more:false});
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(queries, ["entry","entry"]);
    assert.equal(doc.activeElement, input);
    assert.equal(messages.querySelector("button").textContent, "journal");
    assert.equal(messages.querySelector("article"), null);
    assert.equal(form.hasAttribute("aria-busy"), false);
  } finally {
    search.dispose();
    globalThis.window = prevWindow;
  }
});

test("saved results preserve visible title work and apply just the changed metadata", async test => {
  const {doc, win} = createFakeEnv();
  const previous = globalThis.window;
  globalThis.window = win;
  const mask = test.mock.method(CredentialScanner.prototype, "maskLabel");
  const titles = Promise.withResolvers();
  const sessions = Array.from({length:32}, (_, i) => ({sessionId:"row"+i,title:"Find "+i,cwd:"/ws"}));
  let selected;
  const search = createHistorySearch(doc, {
    store:createStore({sessions}),
    searchConversations:() => titles.promise,
    mux:{subscribe() {return () => {};}},
    selectSession: item => { selected = item; },
  }, () => {}, historyDirectory());
  try {
    const form = search.element.querySelector("form");
    form.querySelector("input").value = "find";
    form.dispatchEvent({type:"submit"});
    const target = form.querySelector("[data-session-id='row1']");
    target.focus();
    const mark = target.querySelector("mark");
    mask.mock.resetCalls();
    titles.resolve({entries:sessions.map(({sessionId,title,cwd}, i) => ({
      session:sessionId, path:i === 1 ? "/new" : cwd,
      metadata:{title:i === 2 ? "Find changed" : title, archived:false},
    })),next:null});
    await titles.promise;
    assert.equal(mask.mock.callCount(),1);
    assert.ok(doc.activeElement === target && target.querySelector("mark") === mark);
    assert.equal(target.title,"/new");
    assert.equal(target.getAttribute("aria-description"),"new");
    assert.equal(form.querySelector("[data-session-id='row2']").textContent,"Find changed");
    target.click();
    assert.equal(selected.cwd,"/new");
    assert.equal(sessions[1].cwd,"/ws");
  } finally {
    search.dispose();
    globalThis.window = previous;
  }
});

test("saved titles and promoted matches keep archive actions and their masked labels current", async () => {
  const {doc, win} = createFakeEnv();
  const previous = globalThis.window;
  globalThis.window = win;
  const titles = Promise.withResolvers();
  let stream;
  const search = createHistorySearch(doc, {
    store:createStore({sessions:[{sessionId:"one",title:"Find old",archived:true,cwd:"/ws"}],canArchive:false}),
    searchConversations:() => titles.promise,
    mux:{subscribe(_path, _input, handlers) {stream = handlers; return () => {};}},
  }, () => {}, historyDirectory("show"));
  try {
    const form = search.element.querySelector("form");
    form.querySelector("input").value = "find";
    form.dispatchEvent({type:"submit"});
    const target = form.querySelector("[data-session-id='one']");
    const card = target.parentElement;
    assert.ok(card.querySelector(".rsi-history-archived"));
    const secret = "### Find new gh" + "p_" + "q".repeat(36);
    titles.resolve({entries:[{session:"one",path:"/ws",metadata:{title:secret,archived:true}}],next:null,can_archive:true});
    await titles.promise;
    const restore = card.querySelector("[data-action='restore-archived']");
    assert.ok(restore);
    assert.ok(!target.textContent.includes("q".repeat(9)));
    assert.ok(target.textContent.startsWith("Find new"));
    assert.equal(target.getAttribute("aria-label"), "### " + target.textContent);
    assert.equal(target.querySelector("mark").textContent,"Find");
    assert.ok(restore.getAttribute("aria-label").endsWith(target.textContent));
    restore.focus();
    stream.onItem({type:"matches",labels:{one:{title:"Find live",archived:false}},matches:[{
      scope:{conversation:{kind:"native",id:"one"}}, hit:{preview:"Find body"}, highlights:[], label:"/ws",
    }]});
    assert.ok(!card.querySelector(".rsi-history-archived"));
    assert.ok(doc.activeElement === target);
    assert.equal(target.textContent,"Find live");
    assert.equal(target.getAttribute("aria-label"),null);
  } finally {
    search.dispose();
    globalThis.window = previous;
  }
});

test("restore permission follows saved pages even when messages arrived first", async () => {
  const {doc, win} = createFakeEnv();
  const previous = globalThis.window;
  globalThis.window = win;
  const pages = [Promise.withResolvers(), Promise.withResolvers()];
  let stream;
  const search = createHistorySearch(doc, {
    store:createStore({sessions:[],canArchive:false}),
    searchConversations:(_query, after) => pages[after ? 1 : 0].promise,
    mux:{subscribe(_path, _input, handlers) {stream = handlers; return () => {};}},
  }, () => {}, historyDirectory("show"));
  try {
    const form = search.element.querySelector("form");
    form.querySelector("input").value = "find";
    form.dispatchEvent({type:"submit"});
    stream.onItem({type:"matches",labels:{one:{title:"Find old",archived:true}},matches:[{
      scope:{conversation:{kind:"native",id:"one"}},hit:{preview:"Find body"},highlights:[],label:"/ws",
    }]});
    const target = form.querySelector("[data-session-id='one']");
    const card = target.parentElement;
    const more = () => form.querySelector("[data-action='more-conversations']");
    assert.equal(card.querySelector(".rsi-history-archived").localName,"span");
    pages[0].resolve({entries:[],next:{token:"more"},can_archive:true});
    await pages[0].promise;
    const restore = card.querySelector("[data-action='restore-archived']");
    assert.ok(restore);
    more().focus();
    more().click();
    restore.focus();
    pages[1].resolve({entries:[{session:"another",path:"/ws",metadata:{title:"Find another"}}],next:null,can_archive:false});
    await pages[1].promise;
    assert.ok(doc.activeElement === target, "removing Restore returns to its own match, even after paging");
    assert.equal(card.querySelector(".rsi-history-archived").localName,"span");
    assert.equal(card.querySelector("p").textContent,"Find body");
  } finally {
    search.dispose();
    globalThis.window = previous;
  }
});

test("a message filtering out a title keeps a pending title page single and respects refocus", async () => {
  const {doc, win} = createFakeEnv();
  const previous = globalThis.window;
  globalThis.window = win;
  let stream, reads = 0;
  const pending = Promise.withResolvers();
  const search = createHistorySearch(doc, {
    store:createStore({sessions:Array.from({length:32}, (_,i) => ({sessionId:"s"+i,title:"Find "+i,cwd:"/ws"}))}),
    searchConversations:() => ++reads === 1 ? Promise.resolve({entries:[],next:{token:"next"},can_archive:false}) : pending.promise,
    mux:{subscribe(_path, _input, handlers) {stream = handlers; return () => {};}},
  }, () => {}, historyDirectory());
  try {
    const form = search.element.querySelector("form");
    const more = () => form.querySelector("[data-action='more-conversations']");
    form.querySelector("input").value = "find";
    form.dispatchEvent({type:"submit"});
    await new Promise(resolve => setImmediate(resolve));
    more().focus();
    more().click();
    stream.onItem({type:"matches",labels:{s0:{title:"Archived",archived:true}},matches:[{
      scope:{conversation:{kind:"native",id:"s0"}},hit:{preview:"Find body"},highlights:[],label:"/ws",
    }]});
    assert.ok(more().disabled);
    const current = form.querySelector("[data-session-id='s1']");
    current.focus();
    pending.resolve({entries:[{session:"s32",path:"/ws",metadata:{title:"Find 32"}}],next:null,can_archive:false});
    await pending.promise;
    assert.ok(doc.activeElement === current && form.contains(current));
    more().click();
    assert.ok(doc.activeElement === form.querySelector("[data-session-id='s32']"));
    assert.equal(reads,2);
  } finally {
    search.dispose();
    globalThis.window = previous;
  }
});

test("history promotes the same focused title button and never leaves a duplicate activation target", async () => {
  const {doc, win} = createFakeEnv();
  const previous = globalThis.window;
  globalThis.window = win;
  const titles = Promise.withResolvers();
  let body, selected;
  const store = createStore({activeSessionId:"one",sessions:[{sessionId:"one",title:"Find local",cwd:"/ws"}]});
  const search = createHistorySearch(doc, {
    store,
    searchConversations: () => titles.promise,
    mux: {subscribe(_path, _input, handlers) {body = handlers; return () => {};}},
    selectSession: item => { selected = item; },
  }, () => {}, historyDirectory("show"));
  try {
    const form = search.element.querySelector("form");
    search.element.querySelector("input[role='searchbox']").value = "find";
    form.dispatchEvent({type:"submit"});
    const target = form.querySelector("[data-session-id='one']");
    const originalRow = target.parentElement;
    assert.equal(target.getAttribute("aria-current"), "page");
    target.focus();
    titles.resolve({entries:[
      {session:"one",metadata:{title:"Find saved"},path:"/ws"},
      ...Array.from({length:32}, (_, i) => ({session:"id"+i,metadata:{title:"Find "+i},path:"/ws"})),
    ],next:null});
    await titles.promise;
    assert.ok(form.querySelector("[data-session-id='one']") === target);
    body.onItem({type:"matches", labels:{one:{title:"Find current",archived:true}}, matches:[{
      scope:{conversation:{kind:"native",id:"one"}}, hit:{preview:"Find text"}, highlights:[], label:"/ws",
    }]});
    body.onItem({type:"done",progress:{discovery_complete:true,pending_sources:0}});
    assert.equal(form.querySelectorAll("[data-session-id='one']").length, 1);
    assert.ok(form.querySelector("[data-history='messages']").contains(target));
    assert.ok(target.parentElement === originalRow);
    assert.ok(doc.activeElement === target);
    assert.equal(target.textContent, "Find current");
    assert.equal(target.getAttribute("aria-current"), "page");
    const other = form.querySelector("[data-session-id='id0']");
    store.setState(s => ({...s,activeSessionId:"id0"}));
    search.syncDirectory();
    assert.equal(target.getAttribute("aria-current"), null);
    assert.equal(other.getAttribute("aria-current"), "page");
    assert.ok(doc.activeElement === target);
    form.querySelector("[data-action='more-conversations']").click();
    const last = form.querySelector("[data-session-id='id31']");
    assert.ok(doc.activeElement === last);
    assert.ok(form.querySelector("[data-history='messages']").contains(target));
    store.setState(s => ({...s,activeSessionId:"one"}));
    search.syncDirectory();
    assert.equal(target.getAttribute("aria-current"), "page");
    assert.ok(doc.activeElement === last);
    assert.equal(form.querySelectorAll("[data-session-id='one']").length, 1);
    const back = form.querySelector("[data-history='recent']").lastElementChild;
    back.focus();
    back.click();
    assert.ok(doc.activeElement === form.querySelector("[data-session-id='id0']"),
      "Back skips the message already pinned to the end and focuses the first visible title");
    target.click();
    assert.deepEqual(selected, {sessionId:"one",title:"Find current",archived:true});
  } finally {
    search.dispose();
    globalThis.window = previous;
  }
});

test("search removes one leading Markdown marker while preserving literal matches", () => {
  const {doc, win} = createFakeEnv();
  const previous = globalThis.window;
  globalThis.window = win;
  const titles = ["### Find notes","> Find a quote","- Find tasks","+ Find more","* > Find","##Find","-","###  "];
  const sessions = titles.map((title,i) => ({sessionId:"row"+i, title, cwd:"/ws"}));
  const search = createHistorySearch(doc, {
    store:createStore({sessions}),
    searchConversations:async () => ({entries:[],next:null}),
    mux:{subscribe() {return () => {};}},
  }, () => {}, historyDirectory());
  try {
    const form = search.element.querySelector("form");
    const row = i => form.querySelector(`[data-session-id="row${i}"]`);
    const submit = value => {
      form.querySelector("input").value = value;
      form.dispatchEvent({type:"submit"});
    };
    submit("");
    assert.deepEqual(titles.map((_,i) => row(i).textContent), [
      "Find notes","Find a quote","Find tasks","Find more","> Find","##Find","-","###  ",
    ]);
    submit("#");
    assert.equal(row(0).textContent, titles[0]);
    assert.equal(row(0).querySelector("mark").textContent,"###");
  } finally {
    search.dispose();
    globalThis.window = previous;
  }
});

test("history uses the first distinct excerpt and keeps title repeats in the match count across pages", t => {
  const {doc, win} = createFakeEnv();
  const previous = globalThis.window;
  globalThis.window = win;
  let body;
  const search = createHistorySearch(doc, {
    store: createStore({sessions:[]}),
    searchConversations: async () => ({entries:[],next:null}),
    mux: { subscribe(_path, _input, handlers) { body = handlers; return () => {}; } },
  }, () => {}, historyDirectory());
  const title = "Find this";
  const hit = (preview, id = "one") => ({
    label: "Workspace", scope:{conversation:{kind:"native",id}},
    hit:{preview}, highlights:[{start:0,end:4}],
  });
  try {
    search.element.querySelector("input[role='searchbox']").value = "Find";
    search.element.querySelector("form").dispatchEvent({type:"submit"});
    const secret = "Find gh" + "p_" + "q".repeat(36);
    body.onItem({type:"matches", labels:{
      one:{title,archived:false}, two:{title:secret,archived:false},
    }, matches:[hit(title), hit(secret, "two")]});
    const [row, masked] = search.element.querySelector("[data-history='messages']").children;
    const button = row.querySelector("button");
    assert.equal(button.textContent, title);
    const visible = () => [...row.children].filter(el => el.tagName === "P" && !el.hidden).map(el => el.textContent);
    assert.deepEqual(visible(), []);
    assert.equal(row.querySelector("summary"), null);
    assert.ok(masked.querySelector("p").querySelector(".rsi-mask-toggle"));
    assert.equal(masked.querySelector("p").hidden, false);
    assert.ok(!masked.textContent.includes("q".repeat(9)));
    body.onItem({type:"matches", labels:{}, matches:[hit(title)]});
    assert.deepEqual(visible(), []);
    assert.equal(row.querySelector("summary").textContent, "+1");
    body.onItem({type:"done",progress:{discovery_complete:true,pending_sources:0},next:{after:"two"}});
    search.element.querySelector("footer").querySelector("button").click();
    button.focus();
    const extra = row.querySelector("details");
    const summary = extra.querySelector("summary");
    const counts = t.mock.setter(summary, "textContent");
    const names = t.mock.method(summary, "setAttribute");
    body.onItem({type:"matches", labels:{}, matches:[
      hit("Find this in the answer"), hit("Find the next one"), hit("Find a different conversation","two"),
    ]});
    assert.ok(doc.activeElement === button);
    assert.deepEqual(visible(), ["Find this in the answer"]);
    assert.equal(summary.textContent, "+3");
    assert.equal(counts.mock.callCount(), 1);
    assert.equal(names.mock.callCount(), 1);
    assert.equal(masked.querySelector("summary").textContent, "+1");
    const remaining = () => [...extra.querySelectorAll("p")].map(el => el.textContent);
    assert.match(summary.getAttribute("aria-label"), /3/);
    assert.deepEqual(remaining(), [title], "only the original hit has already been rendered");
    const reveal = t.mock.method(row, "scrollIntoView");
    extra.open = true;
    body.onItem({type:"matches", labels:{}, matches:[hit("Find after opening")]});
    extra.dispatchEvent({type:"toggle"});
    assert.deepEqual(remaining(), [title,title,"Find the next one","Find after opening"]);
    assert.equal(extra.querySelector("p").hidden, false);
    body.onItem({type:"matches", labels:{}, matches:[hit("Find while open")]});
    assert.equal(remaining().at(-1), "Find while open");
    assert.equal(reveal.mock.callCount(), 1, "arrivals leave the expanded reading position alone");
    extra.open = false;
    extra.dispatchEvent({type:"toggle"});
    body.onItem({type:"matches", labels:{}, matches:[hit(secret)]});
    assert.equal(summary.textContent, "+6");
    assert.equal(remaining().length, 5);
    extra.open = true;
    extra.dispatchEvent({type:"toggle"});
    assert.equal(remaining().length, 6);
    assert.ok(extra.querySelector(".rsi-mask-toggle"));
    assert.ok(!extra.textContent.includes("q".repeat(9)));
  } finally {
    search.dispose();
    globalThis.window = previous;
  }
});

test("history joins title hits and projects lowercase matches onto whole characters", () => {
  const {doc, win} = createFakeEnv();
  const previous = globalThis.window;
  globalThis.window = win;
  const title = "İİ 🦊 BaNaNaNa İ 🦊 BLUEblue";
  const search = createHistorySearch(doc, {
    store: createStore({sessions:[{sessionId:"one",title,cwd:"/repo"}]}),
  }, () => {}, historyDirectory());
  try {
    const input = search.element.querySelector("input[role='searchbox']");
    const highlights = query => {
      input.value = query;
      input.dispatchEvent({type:"input"});
      const row = search.element.querySelector("[data-session-id='one']");
      assert.equal(row.textContent, title);
      return Array.from(row.querySelectorAll("mark"), mark => mark.textContent);
    };
    assert.deepEqual(highlights("i"), ["İİ","İ"]);
    assert.deepEqual(highlights("i i"), ["İİ","İ"]);
    assert.deepEqual(highlights("İ"), ["İİ","İ"]);
    assert.deepEqual(highlights("🦊"), ["🦊","🦊"]);
    assert.deepEqual(highlights("ana"), ["aNaNaNa"]);
    assert.deepEqual(highlights("blue"), ["BLUEblue"]);
    assert.deepEqual(highlights("bnn"), []);
  } finally {
    search.dispose();
    globalThis.window = previous;
  }
});

test("history keeps the strongest phrase in view and scans secrets before shortening a preview", () => {
  const {doc, win} = createFakeEnv();
  const previous = globalThis.window;
  globalThis.window = win;
  const context = "🔥" + "字".repeat(15);
  const preview = "blue x sky " + "旁".repeat(25) + context + "blue - sky in view";
  const secret = "gh" + "p_" + "q".repeat(36);
  const matches = [preview, secret + " blue sky"].map((text, i) => ({
    label: "/repo",
    scope: {conversation: {kind:"native", id:String(i)}},
    hit: {preview:text},
    highlights: Array.from(text.matchAll(/blue|sky/g), ({index, 0:word}) => ({start:index,end:index+word.length})),
  }));
  const search = createHistorySearch(doc, {
    store: createStore({sessions: []}),
    searchConversations: async () => ({entries:[],next:null}),
    mux: { subscribe(_path, input, handlers) {
      assert.equal(input.query, '"blu" lue sky SKY');
      handlers.onItem({type:"matches", matches, labels:{
        0:{title:"Blue sky over BLUEblue",archived:false}, 1:{title:"İ 🦊 Blue SKY",archived:false},
      }});
      handlers.onItem({type:"done",progress:{discovery_complete:true,pending_sources:0}});
      return () => {};
    }},
  }, () => {}, historyDirectory());
  try {
    search.element.querySelector("input[role='searchbox']").value = '"blu" lue sky SKY';
    search.element.querySelector("form").dispatchEvent({type:"submit"});
    const [plain, masked] = search.element.querySelector("[data-history='messages']").children;
    const marks = el => Array.from(el.querySelectorAll("mark"), m => m.textContent);
    const excerpt = plain.querySelector("p");
    assert.equal(excerpt.textContent, "…" + context + "blue - sky in view");
    assert.deepEqual(marks(excerpt), ["blue","sky"]);
    assert.deepEqual(marks(plain.querySelector("button")), ["Blue","sky","BLUEblue"]);
    assert.equal(masked.querySelector("button").textContent, "İ 🦊 Blue SKY");
    assert.deepEqual(marks(masked.querySelector("button")), ["Blue","SKY"]);
    const redacted = masked.querySelector("p");
    assert.ok(redacted.querySelector(".rsi-mask-toggle"));
    assert.ok(!redacted.textContent.includes("q".repeat(9)));
    assert.deepEqual(marks(redacted), ["blue","sky"]);
  } finally {
    search.dispose();
    globalThis.window = previous;
  }
});

test("history waits for the saved titles and message scan before announcing no matches", async () => {
  const {doc, win} = createFakeEnv();
  const previous = globalThis.window;
  globalThis.window = win;
  let titles, body;
  const search = createHistorySearch(doc, {
    store: createStore({sessions: []}),
    searchConversations() {
      titles = Promise.withResolvers();
      return titles.promise;
    },
    mux: { subscribe(_path, _input, handlers) { body = handlers; return () => {}; } },
  }, () => {}, historyDirectory());
  try {
    const input = search.element.querySelector("input[role='searchbox']");
    const form = search.element.querySelector("form");
    const recent = form.querySelector("[data-history='recent']");
    const loading = form.querySelector(".rsi-history-title-skeleton");
    const status = form.querySelector("p");
    function submit(query) {
      input.value = query;
      form.dispatchEvent({type:"submit"});
    }
    async function finishTitles(entries = []) {
      titles.resolve({entries, next:null, can_archive:false});
      await titles.promise;
    }
    function finishBody(complete = true) {
      body.onItem({type:"done",progress:{discovery_complete:complete,pending_sources:Number(!complete)}});
    }
    submit("saved");
    finishBody();
    assert.equal(form.getAttribute("aria-busy"), "true");
    assert.equal(status.textContent, "");
    assert.equal(loading.hidden, false);
    await finishTitles([{session:"saved", path:"/ws", metadata:{title:"Saved one"}}]);
    assert.equal(form.hasAttribute("aria-busy"), false);
    assert.equal(recent.querySelector("button").textContent, "Saved one");
    assert.equal(status.textContent, "");
    assert.equal(loading.hidden, true);
    submit("empty");
    await finishTitles();
    assert.equal(form.getAttribute("aria-busy"), "true");
    assert.equal(status.textContent, "");
    assert.equal(loading.hidden, false);
    finishBody();
    assert.equal(form.hasAttribute("aria-busy"), false);
    assert.equal(status.textContent, t("history.none"));
    assert.equal(loading.hidden, true);
    submit("still indexing");
    body.onItem({type:"matches",labels:{one:{title:"Still indexing",archived:false}},matches:[{
      scope:{conversation:{kind:"native",id:"one"}},hit:{preview:"Still indexing"},highlights:[],label:"/ws",
    }]});
    finishBody(false);
    await finishTitles([{session:"one",path:"/ws",metadata:{title:"Still indexing"}}]);
    const one = "[data-session-id='one']";
    assert.equal(form.querySelectorAll(one).length, 1);
    assert.equal(recent.querySelector(one), null);
    assert.equal(status.textContent, t("history.partial"));
    form.querySelector("[data-action='index-history']").click();
    assert.equal(form.getAttribute("aria-busy"), "true");
    assert.equal(recent.querySelector(one).textContent, "Still indexing");
    finishBody();
    assert.equal(form.hasAttribute("aria-busy"), false);
    assert.equal(status.textContent, "");
    submit("stale");
    await finishTitles([{session:"one",path:"/ws",metadata:{title:"Stale title match"}}]);
    body.onItem({type:"matches",labels:{one:{title:"Stream label",archived:false}},matches:[{
      scope:{conversation:{kind:"native",id:"one"}},hit:{preview:"Stale text"},highlights:[],label:"/ws",
    }]});
    body.onItem({type:"done",progress:{discovery_complete:true,pending_sources:0},next:{after:"64"}});
    assert.equal(recent.querySelector(one).textContent, "Stream label");
    form.querySelector("footer").querySelector("button").click();
    body.onItem({type:"stale",reason:"Results changed"});
    assert.equal(status.textContent, "Results changed");
    assert.equal(recent.querySelector(one)?.textContent, "Stale title match");
    assert.equal(form.querySelector("[data-history='messages']").childElementCount, 0);
    submit("offline");
    body.onError(new Error("Host unavailable"));
    await finishTitles();
    assert.equal(status.textContent, "Host unavailable");
  } finally {
    search.dispose();
    globalThis.window = previous;
  }
});

test("history shows local matches before searching the Host and commits unmatched field edits once", () => {
  const {doc, win} = createFakeEnv();
  const previous = globalThis.window;
  globalThis.window = win;
  let timer;
  win.setTimeout = (callback, ms) => { assert.equal(ms, 150); timer = callback; return 1; };
  win.clearTimeout = () => { timer = undefined; };
  const calls = [];
  const controller = {
    store: createStore({ sessions: [{sessionId:"s1", title:"Local title", cwd:"/repo"}] }),
    selectSession(item) { calls.push(["select", item.sessionId]); },
    mux: { subscribe(_path, {query}) { calls.push(["body",query]); return () => {}; } },
    searchConversations(query) { calls.push(["title",query]); return new Promise(() => {}); },
  };
  const search = createHistorySearch(doc, controller, () => {}, historyDirectory());
  try {
    const input = search.element.querySelector("input[role='searchbox']");
    const submit = () => search.element.querySelector("form").dispatchEvent({type:"submit"});
    const fill = (text, more={}) => {
      input.value = text;
      input.dispatchEvent({type:"input",isTrusted:true,inputType:"insertText",data:text,...more});
    };
    fill("q");
    fill("🔥");
    fill("abc", {data:"bc"});
    fill("synthetic", {isTrusted:false});
    assert.deepEqual(calls, []);
    timer();
    assert.deepEqual(calls.splice(0), [["title","synthetic"],["body","synthetic"]]);
    fill("候选", {isComposing:true});
    submit();
    assert.equal(timer, undefined);
    input.dispatchEvent({type:"compositionend"});
    fill("候选", {inputType:"insertCompositionText"});
    assert.deepEqual(calls, []);
    timer();
    assert.deepEqual(calls.splice(0), [["title","候选"],["body","候选"]]);
    for (const inputType of ["insertFromPaste", "insertFromDrop", "insertText"]) {
      const text = inputType.toLowerCase();
      fill(text, {inputType});
      assert.equal(timer, undefined);
      assert.equal(calls.length, 2);
      fill(text);
      fill(" "+text+" ", {isTrusted:false});
      submit();
      assert.deepEqual(calls.splice(0), [["title",text],["body",text]]);
    }
    fill("Local title");
    const local = search.element.querySelector("[data-history='recent']").querySelector("button");
    assert.equal(local.textContent, "Local title");
    assert.ok(timer, "selecting a loaded title can skip both Host requests");
    local.click();
    assert.equal(timer, undefined);
    assert.deepEqual(calls.splice(0), [["select","s1"]]);
    fill("Local", {inputType:"insertFromPaste"});
    assert.ok(timer);
    submit();
    submit();
    assert.equal(timer, undefined);
    assert.deepEqual(calls.splice(0), [["title","local"],["body","Local"]]);
    fill("", {inputType:"insertFromPaste"});
    submit();
    assert.deepEqual(calls, []);
    assert.equal(timer, undefined);
  } finally {
    search.dispose();
    globalThis.window = previous;
  }
});

test("live history starts alongside title search and resumes result or discovery cursors", async () => {
  const { doc, win } = createFakeEnv();
  const prevWindow = globalThis.window;
  const prevHTMLElement = globalThis.HTMLElement;
  globalThis.window = win;
  globalThis.HTMLElement = FakeElement;

  const titleSearchCalls = [];
  const muxCalls = [];
  const store = createStore({
    sessions: [
      { sessionId: "s-1", title: "Session One", cwd: "/tmp/ws" },
    ],
  });

  const controller = {
    store,
    mux: {
      subscribe(path, body, handlers) {
        assert.ok(path.endsWith("/history/search-stream/2/stream"));
        const request={path,body,cancelled:false};
        muxCalls.push(request);
        const n=muxCalls.filter(c=>c.body.query==="BODY_ONLY_TOKEN_42").length;
        const partial = n < 3;
        queueMicrotask(()=>{
          if (request.cancelled) return;
          if (n) handlers.onItem({type:"matches",labels:{},matches:[{
            label:"Session One",scope:{workspace:"ws-1",conversation:{kind:"native",id:"s-1"}},
            hit:{preview:"🔥BODY_ONLY_TOKEN_42 matched in message"},highlights:[{start:2,end:20}],
          }]});
          handlers.onItem({type:"done",progress:{
            discovery_complete:!partial,pending_sources:Number(partial),metadata_unavailable:false,capacity_limited:false,
            continuation:partial?"index-"+n:null,
          },next:n===1?{after:"hit-1"}:null});
          handlers.onEnd();
        });
        return ()=>{request.cancelled=true;};
      },
    },
    async searchConversations(query) {
      titleSearchCalls.push(query);
      return { entries: [], next: null, can_archive: false };
    },
    async selectSession() {},
    async archiveSession() {},
  };

  try {
    const search = createHistorySearch(doc, controller, () => search.dispose(), historyDirectory());
    const dialog = search.element;
    doc.body.append(dialog);
    const form = dialog.querySelector("form");
    const input = dialog.querySelector("input[role='searchbox']");
    assert.ok(form && input);

    let runTitleSearch;
    win.setTimeout = read => { runTitleSearch = read; return 1; };
    win.clearTimeout = () => { runTitleSearch = undefined; };
    input.value = "Session One";
    input.dispatchEvent({ type: "input", isComposing: false });
    const recent = dialog.querySelector("[data-history='recent']");
    const local = recent.querySelector("button");
    const scroll = recent.parentElement;
    scroll.scrollTop = 73;
    local.focus();
    runTitleSearch();
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(scroll.scrollTop, 73, "debounced body search preserves the local reading position");
    assert.deepEqual(titleSearchCalls, ["session one"]);
    assert.ok(recent.querySelector("button") === local && doc.activeElement === local,
      "an empty title scan must preserve the focused local result");

    input.value = "BODY_ONLY_TOKEN_42";
    input.dispatchEvent({ type: "input", isComposing: false });
    assert.equal(scroll.scrollTop, 0, "a new query starts at the top");
    assert.ok(runTitleSearch);
    form.dispatchEvent({ type: "submit" });
    assert.equal(runTitleSearch, undefined, "Enter must flush the debounce immediately");
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(muxCalls.length,2);
    assert.equal(muxCalls[0].cancelled,true);
    assert.deepEqual(titleSearchCalls,["session one","body_only_token_42"]);
    const rows = dialog.querySelector("[data-history='messages']");
    assert.equal(rows.children.length, 1);
    assert.equal(rows.querySelector("mark").textContent,"BODY_ONLY_TOKEN_42");
    scroll.scrollTop = 40;
    dialog.querySelector("footer").children[0].click();
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(scroll.scrollTop, 40, "the next page keeps the current reading position");
    assert.equal(rows.children.length, 1);
    const more = rows.children[0].querySelector("details");
    assert.equal(more.querySelector("summary").textContent, "+1");
    assert.equal(rows.children[0].children.length, 3, "one session action, first excerpt and other matches");
    dialog.querySelector("[data-action='index-history']").click();
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(scroll.scrollTop, 0, "indexing again starts a new result set");
    assert.equal(rows.children.length, 1);
    assert.equal(dialog.querySelector("[data-action='index-history']"), null);
    assert.equal(rows.children[0].children.length, 2, "new discovery replaces all old excerpts");
    input.value = "another query";
    form.dispatchEvent({ type: "submit" });
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(muxCalls.map(({body}) => [body.after,body.continuation]), [
      [null,null], [null,null], [{after:"hit-1"},null], [null,"index-2"], [null,null],
    ]);
    input.value = "cancelled";
    form.dispatchEvent({ type: "submit" });
    const last = muxCalls.at(-1);
    assert.equal(last.cancelled, false);
    search.dispose();
    assert.equal(last.cancelled, true);
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(rows.children.length, 0);
  } finally {
    globalThis.window = prevWindow;
    globalThis.HTMLElement = prevHTMLElement;
  }
});

test("process folding switches Compact <-> Standard <-> Verbose in-place without rebuilding .rsi-entry-body", async () => {
  const { doc, win } = createFakeEnv();
  const prevWindow = globalThis.window;
  const prevDocument = globalThis.document;
  const prevHTMLElement = globalThis.HTMLElement;
  const prevHTMLButtonElement = globalThis.HTMLButtonElement;
  const prevHTMLDetailsElement = globalThis.HTMLDetailsElement;
  const prevHTMLDialogElement = globalThis.HTMLDialogElement;
  const prevElement = globalThis.Element;
  const prevText = globalThis.Text;
  const prevCSS = globalThis.CSS;
  const prevMatchMedia = globalThis.matchMedia;
  const prevNodeFilter = globalThis.NodeFilter;
  globalThis.window = win;
  globalThis.document = doc;
  globalThis.HTMLElement = FakeElement;
  globalThis.HTMLButtonElement = FakeElement;
  globalThis.HTMLDetailsElement = FakeElement;
  globalThis.HTMLDialogElement = FakeElement;
  globalThis.Element = FakeElement;
  globalThis.Text = FakeText;
  globalThis.CSS = { escape: s => String(s), supports: () => false };
  globalThis.matchMedia = win.matchMedia;
  globalThis.NodeFilter = { SHOW_TEXT: 4 };
  doc.createTreeWalker = () => ({ nextNode: () => null });

  const mux = {
    hostEpoch: "epoch-1",
    onStatusChange: () => () => {},
    close() {},
    async call() {
      return {};
    },
    subscribe() {
      return () => {};
    },
  };
  const controller = new WorkbenchController(mux, {scope_id:"test",revision:0,
    value:{web:{submit_key:"enter",busy_submit:"queue"}}});
  const slots = new SlotRegistry();
  const hostEl = doc.createElement("div");
  doc.body.appendChild(hostEl);

  const entries = [
    { id: "user-1", role: "user", turnId: "t1", factSeq: 1, text: "Turn 1 prompt" },
    {
      id: "assistant-1",
      role: "assistant",
      turnId: "t1",
      effectId: "e1",
      factSeq: 2,
      reasoning: "Step-by-step reasoning for turn 1",
      text: "Final answer for **turn 1**",
    },
  ];
  controller.store.setState(s => ({
    ...s,
    activeSessionId: "conv-fold",
    historyLoaded: true,
    viewMode: "chat",
    entries,
  }));

  let view;
  try {
    view = mountWorkbenchApp(hostEl, {
      controller,
      slots,
      bridge: new DesktopBridgeClient(),
    });

    const getArticle = () => hostEl.querySelector("article[data-entry-id='assistant-1']");
    const getBody = () => getArticle()?.querySelector(".rsi-entry-body") ?? null;
    const getDetails = () => getArticle()?.querySelector("details.rsi-reasoning") ?? null;
    const getFold = () => hostEl.querySelector(".rsi-turn-fold");

    // Start in Standard mode (folded by default on completed turn): fold preview shown, body mounted.
    controller.preferences.setDisplay("transcript_view", "standard");
    const initialBody = getBody();
    assert.ok(initialBody, "assistant entry body must be mounted");
    assert.ok(getFold()?.querySelector(".rsi-turn-fold-preview"), "standard mode shows reasoning preview on fold row");
    assert(!getDetails(), "folded standard mode hides inline reasoning details");

    getFold().querySelector("button.rsi-turn-fold-toggle").click();
    assert.strictEqual(getBody(), initialBody, "manual expansion preserves the answer");
    const step = hostEl.querySelector(".rsi-step-fold").querySelector("button");
    assert.equal(step.getAttribute("aria-expanded"), "false");
    step.click();
    assert.equal(step.getAttribute("aria-expanded"), "true");
    assert.strictEqual(getBody(), initialBody);
    const reasoning = getDetails();
    assert.ok(reasoning);
    assert.equal(reasoning.open, false);

    controller.preferences.setDisplay("transcript_view", "verbose");
    assert.strictEqual(getBody(), initialBody);
    assert.equal(getFold(), null, "Verbose removes the turn group");
    assert.strictEqual(getDetails(), reasoning);
    assert.equal(reasoning.open, false, "changing work details leaves reasoning closed");
    assert.equal(reasoning.querySelector(".rsi-reasoning-body"), null);

    reasoning.open = true;
    reasoning.dispatchEvent({ type: "toggle" });
    const markdown = reasoning.querySelector(".rsi-reasoning-body");
    assert.ok(markdown);
    controller.preferences.setDisplay("transcript_view", "standard");
    assert.strictEqual(getBody(), initialBody);
    assert.strictEqual(getDetails(), reasoning);
    assert.equal(reasoning.open, true, "the reader's choice survives a mode change");
    assert.strictEqual(reasoning.querySelector(".rsi-reasoning-body"), markdown);

    // The open group still offers its reasoning, without a preview on the fold row.
    controller.preferences.setDisplay("transcript_view", "compact");
    assert.strictEqual(getBody(), initialBody, "Standard -> Compact must preserve .rsi-entry-body DOM node");
    assert.strictEqual(getDetails(), reasoning);
    assert.equal(reasoning.open, true);
    assert(!getFold()?.querySelector(".rsi-turn-fold-preview"));
    getFold().querySelector("button").click();
    assert(!getDetails(), "closing the Compact group hides the reasoning body");

    // A newly mounted disclosure starts closed even in Verbose.
    controller.preferences.setDisplay("transcript_view", "verbose");
    assert.strictEqual(getBody(), initialBody, "Compact -> Verbose must preserve .rsi-entry-body DOM node");
    assert.ok(getDetails());
    assert.notStrictEqual(getDetails(), reasoning);
    assert.equal(getDetails().open, false);
    assert.equal(getDetails().querySelector(".rsi-reasoning-body"), null);
  } finally {
    view?.dispose();
    controller.preferences.setDisplay("transcript_view", "standard");
    controller.dispose();
    globalThis.window = prevWindow;
    globalThis.document = prevDocument;
    globalThis.HTMLElement = prevHTMLElement;
    globalThis.HTMLButtonElement = prevHTMLButtonElement;
    globalThis.HTMLDetailsElement = prevHTMLDetailsElement;
    globalThis.HTMLDialogElement = prevHTMLDialogElement;
    globalThis.Element = prevElement;
    globalThis.Text = prevText;
    globalThis.CSS = prevCSS;
    globalThis.matchMedia = prevMatchMedia;
    globalThis.NodeFilter = prevNodeFilter;
  }
});

test("SessionPanel.setFoldMode updates buttons in-place preserving element identity and focus", () => {
  const { doc } = createFakeEnv();
  const selected = [];
  const panelCtrl = createSessionPanel({
    doc, slots:new SlotRegistry(),
    storage: null,
    resolveFolderReveal: async () => undefined,
    onSelectFoldMode: mode => selected.push(mode),
  });
  doc.body.append(panelCtrl.toggleButton, panelCtrl.panel);
  panelCtrl.resize(1440, 760);
  panelCtrl.update(
    {
      sessionId: "session-1",
      viewMode: "chat",
      cwd: "/repo",
      location: { kind: "local" },
      workspacePluginCount: 0,
      activeSessionRunning: false,
      foldMode: "standard",
      telemetry: null,
    },
  );
  panelCtrl.panel.querySelector('[data-action="session-details"]').click();
  const compactBtn = panelCtrl.panel.querySelector('.rsi-fold-mode-btn[data-fold-mode="compact"]');
  const standardBtn = panelCtrl.panel.querySelector('.rsi-fold-mode-btn[data-fold-mode="standard"]');
  const detailedBtn = panelCtrl.panel.querySelector('.rsi-fold-mode-btn[data-fold-mode="detailed"]');
  const verboseBtn = panelCtrl.panel.querySelector('.rsi-fold-mode-btn[data-fold-mode="verbose"]');
  assert.ok(compactBtn && standardBtn && detailedBtn && verboseBtn);
  assert.equal(standardBtn.getAttribute("aria-pressed"), "true");
  panelCtrl.setFoldMode("detailed");
  assert.equal(detailedBtn.getAttribute("aria-pressed"), "true");
  assert.equal(standardBtn.getAttribute("aria-pressed"), "false");

  panelCtrl.setFoldMode("verbose");
  assert.strictEqual(panelCtrl.panel.querySelector('.rsi-fold-mode-btn[data-fold-mode="verbose"]'), verboseBtn);
  assert.equal(verboseBtn.getAttribute("aria-pressed"), "true");
  assert.equal(verboseBtn.classList.contains("is-active"), true);
  assert.equal(standardBtn.getAttribute("aria-pressed"), "false");
  assert.equal(standardBtn.classList.contains("is-active"), false);

  panelCtrl.setFoldMode("compact");
  assert.strictEqual(panelCtrl.panel.querySelector('.rsi-fold-mode-btn[data-fold-mode="compact"]'), compactBtn);
  assert.equal(compactBtn.getAttribute("aria-pressed"), "true");
  assert.equal(verboseBtn.getAttribute("aria-pressed"), "false");
  panelCtrl.dispose();
});

test("Chat localizes visible rows without projecting the whole transcript again", () => {
  const turns = assembleConversationTurns([
    { id: "u1", role: "user", turnId: "t1", factSeq: 1, text: "Prompt 1" },
    { id: "a1", role: "assistant", turnId: "t1", factSeq: 2, reasoning: "Think 1", text: "Answer 1" },
  ]);
  const policy = { viewMode: "standard", collapseTiming: "completion", foldedReplies: "all" };
  const emptyManual = new Map();
  setLocale("en");
  try {
    const first = projectFoldedChatItems(turns, policy, emptyManual);
    const second = projectFoldedChatItems(turns, policy, emptyManual);
    assert.strictEqual(first, second, "identical turns + policy + empty manual must reuse frozen projection");
    assert.equal(Object.isFrozen(first), true);

    const fold = first.find(item => item.kind === "turn-fold");
    assert.equal(stepSummary(fold), "Completed · 1 step");
    setLocale("zh-CN");
    const zhProjection = projectFoldedChatItems(turns, policy, emptyManual);
    assert.equal(zhProjection, first);
    assert.equal(stepSummary(fold), "已完成 · 1 步");
    assert.equal(turnOutcome({admitted_ms:0,end:{status:"completed",at_ms:10}}), "已完成，用时 1 秒");
    assert.equal(turnOutcome({end:{status:"failed",code:"tool.not_admitted"}}), "当前会话无法使用模型请求的工具。请检查可用工具后重试。");

    const manual = new Map([[turns[0].turnKey, true]]);
    const manualProj = projectFoldedChatItems(turns, policy, manual);
    assert.notStrictEqual(manualProj, zhProjection, "non-empty manualDisclosures must bypass memoized default");
    assert.equal(manualProj.find(item => item.kind === "turn-fold")?.expanded, true);
  } finally {
    setLocale("en");
  }
});

test("flat Session controls follow reused rows while an earlier pin is pending", async () => {
  const { doc } = createFakeEnv();
  const sessions = Array.from({ length: 120 }, (_, i) => ({
    sessionId: "s" + i, title: "Title " + i, cwd: "/ws", lastActivityMs: 120 - i,
    pinned: false,
  }));
  const store = createStore({workspaces:[], sessions, activeSessionId:"s0", canArchive:true});
  const first = Promise.withResolvers();
  const second = Promise.withResolvers();
  const pins = [];
  const archives = [];
  const controller = {
    attention:new AttentionStore(), store,
    setSessionPin(id, pin) {
      pins.push([id, pin]);
      return pins.length === 1 ? first.promise : second.promise;
    },
  };
  const browser = createWorkspaceBrowser(doc, controller, () => {}, item => archives.push(item.sessionId), () => true, new SlotRegistry());
  doc.body.append(browser.root);
  browser.setViewOptions({ groupBy: "flat" });
  browser.render();
  const row = browser.root.querySelector('[data-session-id="s0"]');
  controller.attention.rows.setState(unread("s0"));
  assert.ok(row.querySelector(".rsi-badge-attention"));
  const wrapper = row.parentElement;
  const pin = () => wrapper.querySelector('[data-action="pin-session"]');
  assert.ok(pin());
  const pending = pin().onclick();
  assert.equal(pin().getAttribute("aria-busy"), "true");
  browser.root.scrollTop = 60 * 34;
  browser.root.dispatchEvent({type:"scroll"});
  const id = row.dataset.sessionId;
  assert.notEqual(id, "s0");
  assert.equal(pin().dataset.pinSession, id);
  assert.equal(pin().getAttribute("aria-busy"), null);
  assert(pin().getAttribute("aria-label").includes(row.textContent));
  assert.equal(row.querySelector(".rsi-badge-attention"), null);
  assert.equal(row.getAttribute("aria-selected"), "false");
  const next = pin().onclick();
  first.resolve();
  await pending;
  assert.equal(pin().getAttribute("aria-busy"), "true");
  second.resolve();
  await next;
  assert.deepEqual(pins, [["s0",true],[id,true]]);
  wrapper.querySelector('[data-action="archive-session"]').click();
  assert.deepEqual(archives, [id]);
  row.focus();
  browser.root.dispatchEvent({type:"keydown", key:"ArrowDown"});
  assert.equal(doc.activeElement.dataset.sessionId, "s" + (Number(id.slice(1)) + 1));
  browser.dispose();
});

test("workspace-browser flat scroll reconciles synchronously without rAF delay and recycles <=96 pooled row elements across 3,000 sessions", () => {
  const { doc } = createFakeEnv();
  const pointer = Object.assign(new EventTarget(), {matches:false});
  doc.defaultView.matchMedia = () => pointer;
  const prevRaf = globalThis.requestAnimationFrame;
  let rafCalls = 0;
  // Stub rAF so any deferred scroll reconciliation would never run synchronously.
  globalThis.requestAnimationFrame = () => {
    rafCalls += 1;
    return rafCalls;
  };
  let divCreations = 0;
  const origCreateElement = doc.createElement;
  doc.createElement = tag => {
    const el = origCreateElement.call(doc, tag);
    if (tag === "div") divCreations += 1;
    return el;
  };

  try {
    const sessions = Array.from({ length: 3000 }, (_, i) => {
      const n = 3000 - i;
      return {
        sessionId: `conv-${String(n).padStart(5, "0")}`,
        title: `Session Corpus ${String(n).padStart(5, "0")}`,
        cwd: "/tmp/ws",
        workspaceId: "ws-1",
        lastActivityMs: 1_700_000_000_000 + n * 1000,
      };
    });
    const store = createStore({
      workspaces: [{ id: "ws-1", name: "ws", path: "/tmp/ws", location: { kind: "local" } }],
      sessions,
      activeWorkspaceId: "ws-1",
      activeWorkspace: {location:{kind:"local"}, path:"/tmp/ws"},
      activeSessionId: "conv-03000",
      activeSummary: undefined,
      recentNext: null,
      recentError: null,
      canArchive: true,
    });
    const selected = [];
    const controller = {
      attention:new AttentionStore(), store,
      async selectSession(item) {
        selected.push(item.sessionId);
      },
      async refreshRecentSessions() {},
    };
    const slots = new SlotRegistry();
    const slot = "sidebar.session.row.trailing";
    const subscribe = slots.subscribe.bind(slots);
    const contributionsFor = slots.contributionsFor.bind(slots);
    let active = 0, added = 0, reads = 0;
    slots.subscribe = (name, listener) => {
      const stop = subscribe(name, listener);
      if (name !== slot) return stop;
      added++;
      active++;
      return () => { stop(); active--; };
    };
    slots.contributionsFor = name => {
      if (name === slot) reads++;
      return contributionsFor(name);
    };
    const browser = createWorkspaceBrowser(doc, controller, () => {}, () => {}, () => true, slots);
    browser.root.clientHeight = 800;
    doc.body.appendChild(browser.root);
    browser.setViewOptions({ groupBy: "flat" });
    browser.render();

    const tree = browser.root.querySelector(".rsi-session-flat-tree");
    tree.getBoundingClientRect = () => ({top:-browser.root.scrollTop, width:220});
    const maxTop = Math.max(1, 3000 * 34 - browser.root.clientHeight);
    for (let step = 1; step <= 24; step++) {
      browser.root.scrollTop = Math.round((maxTop * step) / 24);
      browser.root.dispatchEvent({ type: "scroll" });
    }
    assert.equal(rafCalls, 0, "onScroll must reconcile synchronously without waiting on requestAnimationFrame");
    const oldest = browser.root.querySelector('[data-row-key="session:conv-00001"]');
    assert.ok(oldest, "oldest session row must be mounted synchronously at bottom");
    assert.ok(
      divCreations <= 96,
      `expected pooled flat row recycling to create <=96 div elements across 24 steps of 3,000 sessions, got ${divCreations}`,
    );

    assert.equal(oldest.childElementCount, 1, "no extension hosts on an ordinary Session button");
    let mounted = 0;
    const live = new Set();
    const stop = slots.forGeneration("tags@1", "tags").register({
      slot:"sidebar.session.row.trailing", id:"status", order:0,
      render(host, ctx) {
        assert.equal(ctx.sessionId, null);
        const {sessionId} = ctx.props;
        live.add(ctx);
        mounted++;
        host.textContent = sessionId;
        return () => live.delete(ctx);
      },
    });
    function checkMarks() {
      const rows = browser.root.querySelectorAll(".rsi-session-item");
      assert.ok(rows.length > 0);
      assert.equal(live.size, rows.length);
      for (const row of rows) assert.equal(row.lastElementChild.textContent, row.dataset.sessionId);
    }
    checkMarks();
    const prior = [...live];
    browser.render();
    assert.equal(mounted, prior.length);
    oldest.onclick?.();
    assert.deepEqual(selected, ["conv-00001"], "pooled row click handler must dispatch to the rebound current item");

    pointer.matches = true;
    pointer.dispatchEvent(new Event("change"));
    browser.root.scrollTop = 2_500 * 44;
    browser.root.dispatchEvent({type:"scroll"});
    checkMarks();
    assert(prior.every(ctx => !ctx.isActionValid()));
    assert(mounted > prior.length);
    assert.deepEqual({active,added,reads},{active:1,added:1,reads:2});
    stop();
    assert.equal(live.size, 0);
    assert.ok(browser.root.querySelector('[data-session-id="conv-00500"]'));
    browser.root.scrollTop = 3_000 * 44 - browser.root.clientHeight;
    browser.root.dispatchEvent({type:"scroll"});
    assert.ok(browser.root.querySelector('[data-session-id="conv-00001"]'));
    browser.dispose();
    assert.equal(active,0);
  } finally {
    globalThis.requestAnimationFrame = prevRaf;
  }
});

test("createVirtualList measures host.firstElementChild when host uses display:contents (0x0 rect) at nonzero scrollTop", () => {
  const { doc } = createFakeEnv();
  const scrollPort = doc.createElement("div");
  const host = doc.createElement("div");
  scrollPort.clientHeight = 800;
  scrollPort.getBoundingClientRect = () => ({ top: 50, bottom: 850, left: 0, right: 800, width: 800, height: 800 });
  // Simulate CSS `display: contents` where host itself has a 0x0 bounding rect.
  host.getBoundingClientRect = () => ({ top: 0, bottom: 0, left: 0, right: 0, width: 0, height: 0 });
  scrollPort.appendChild(host);
  doc.body.appendChild(scrollPort);

  const items = Array.from({ length: 400 }, (_, i) => ({ id: `item-${i}` }));
  const vl = createVirtualList({
    doc,
    scrollPort,
    host,
    threshold: 160,
    estimateHeight: () => 50,
    getKey: item => item.id,
    renderItem: item => {
      const el = doc.createElement("div");
      el.dataset.key = item.id;
      el.getBoundingClientRect = () => ({
        top: 50 + 24 - scrollPort.scrollTop,
        bottom: 50 + 24 + 50 - scrollPort.scrollTop,
        left: 0,
        right: 760,
        width: 760,
        height: 50,
      });
      return el;
    },
  });

  // Update while already scrolled down; make spacers report real box geometry matching offsets[0] === 0.
  scrollPort.scrollTop = 12_000;
  const origCreateElement = doc.createElement;
  doc.createElement = tag => {
    const el = origCreateElement.call(doc, tag);
    el.getBoundingClientRect = () => ({
      top: 50 + 24 - scrollPort.scrollTop,
      bottom: 50 + 24 + 100 - scrollPort.scrollTop,
      left: 0,
      right: 760,
      width: 760,
      height: 100,
    });
    return el;
  };
  try {
    vl.update(items, "chat");
    const total = vl.getTotalHeight();
    scrollPort.scrollHeight = total + 24;
    scrollPort.scrollTop = scrollPort.scrollHeight;
    scrollPort.dispatchEvent({ type: "scroll" });

    assert.ok(
      vl.getMountedElement("item-399"),
      "tail item must mount at bottom instead of pinning to index 0 via 0x0 display:contents host rect",
    );
  } finally {
    doc.createElement = origCreateElement;
    vl.dispose();
  }
});

test("settled status uses the recorded interval and omits unobserved time", () => {
  setLocale("en");
  const result = (at_ms, admitted_ms) => turnOutcome({admitted_ms, end:{status:"completed",at_ms}});
  assert.equal(result(3201, 3200), "Completed in 1s");
  assert.equal(result(120999, 0), "Completed in 2m0s");
  assert.equal(result(3662256, 1000), "Completed in 1h1m1s");
  assert.equal(result(5), "Completed");
  assert.equal(result(1, 2), "Completed");
  assert.equal(turnOutcome({admitted_ms:0}), undefined);
  assert.equal(turnOutcome({end:{status:"failed",code:"tool.not_admitted"}}), "The requested tool is unavailable in this session. Check the available tools and try again.");
  assert.equal(turnOutcome({end:{status:"partial_failed",code:"provider.authentication"}}), "The provider rejected your credentials. Check the API key and base URL in Settings\u00a0→\u00a0Models.");
  assert.equal(turnOutcome({end:{status:"failed",code:"extension.offline"}}), "Something went wrong while processing the request. Try again and report the issue if it persists.");
  for (const [status,label] of Object.entries({
    cancelled:"Stopped", interrupted:"Interrupted", failed:"Failed", partial_failed:"Partially failed",
    blocked:"Blocked", max_tokens:"Output limit reached",
  })) {
    assert.equal(turnOutcome({admitted_ms:0, end:{status}}),label);
  }
});

test("workspace browser aligns workspace header actions, menu, and blank rows", async () => {
  setLocale("zh-CN");
  const { doc } = createFakeEnv();
  const ws = { id: "ws-1", name: "pretty-aui", location: { kind: "local" }, path: "/repo/pretty-aui" };
  const store = createStore({
    workspaces: [ws],
    sessions: [
      { sessionId: "blank-1", workspaceId: "ws-1", cwd: ws.path, title: null, draftKind: "local", pinned: false, archived: false },
      { sessionId: "saved-1", workspaceId: "ws-1", cwd: ws.path, title: "介绍项目组件", pinned: false, archived: false },
    ],
    activeWorkspaceId: "ws-1",
    activeWorkspace: ws,
    activeSessionId: "blank-1",
    activeSummary: { title: null, draftKind: "local", archived: false },
    draft: { retained: false },
    canArchive: true,
    recentNext: null,
    recentError: null,
  });
  const calls = [];
  const controller = {
    store,
    attention: new AttentionStore(),
    hasRetainedWorkspaceDraft: () => false,
    startNewSession: id => calls.push(["new", id]),
  };
  const browser = createWorkspaceBrowser(
    doc,
    controller,
    () => {},
    () => {},
    () => true,
    new SlotRegistry(),
    {},
    id => calls.push(["rename-session", id]),
    {
      editWorkspace: w => calls.push(["edit-ws", w.id]),
      deleteWorkspace: (w, title) => calls.push(["delete-ws", w.id, title]),
      archiveWorkspace: (id, name) => calls.push(["archive-ws", id, name]),
      resolveFolderReveal: async () => undefined,
    },
  );
  doc.body.appendChild(browser.root);
  browser.render();

  // Workspace row has NO workspace-draft pencil button; has `...` menu + new-chat button
  assert.equal(browser.root.querySelector('[data-action="workspace-draft"]'), null);
  const moreBtn = browser.root.querySelector('[data-action="workspace-actions"]');
  const newBtn = browser.root.querySelector('[data-action="new-workspace-session"]');
  assert.ok(moreBtn, "workspace row exposes `...` actions menu button");
  assert.ok(newBtn, "workspace row exposes new-session button");
  assert.equal(newBtn.querySelector('[data-icon="new-chat"]') !== null, true);
  assert.equal(browser.root.querySelector('[data-icon="triangle-right"]') !== null, true);
  assert.equal(browser.root.querySelector('[data-icon="folder-open"]') !== null, true);

  // Clicking workspace name toggles expand/collapse instead of navigating away
  const toggleBtn = browser.root.querySelector('[data-action="toggle-workspace"]');
  const nameBtn = browser.root.querySelector('[data-action="select-workspace"]');
  assert.equal(toggleBtn.getAttribute("aria-expanded"), "true");
  nameBtn.onclick();
  assert.equal(toggleBtn.getAttribute("aria-expanded"), "false");
  nameBtn.onclick();
  assert.equal(toggleBtn.getAttribute("aria-expanded"), "true");

  // Active blank session row renders as `新会话` without pin or archive buttons
  const blankRow = browser.root.querySelector('[data-session-id="blank-1"]');
  assert.equal(blankRow.textContent, "新会话");
  assert.equal(blankRow.parentElement.querySelector('[data-action="pin-session"]'), null);
  assert.equal(blankRow.parentElement.querySelector('[data-action="archive-session"]'), null);

  // Saved session row still renders pin and archive actions
  const savedRow = browser.root.querySelector('[data-session-id="saved-1"]');
  assert.ok(savedRow.parentElement.querySelector('[data-action="pin-session"]'));
  assert.ok(savedRow.parentElement.querySelector('[data-action="archive-session"]'));

  // Clicking `...` opens context menu with Rename, Reveal (disabled), Archive all, separator, Delete (danger)
  moreBtn.onclick({ stopPropagation() {} });
  const menu = doc.body.querySelector(".rsi-context-menu");
  assert.ok(menu);
  const items = menu.querySelectorAll('[role="menuitem"]');
  assert.deepEqual(
    items.map(el => [el.dataset.menuAction, el.textContent, el.disabled === true]),
    [
      ["edit", "编辑工作区…", false],
      ["reveal", "在文件夹显示", true],
      ["archive-all", "归档所有会话", false],
      ["delete", "删除工作区", false],
    ],
  );
  assert.ok(menu.querySelector("hr.rsi-context-menu-sep"), "separator precedes Delete workspace");
  assert.equal(items[3].classList.contains("is-danger"), true);

  browser.dispose();
  setLocale("en");
});

test("workspace-browser flat scroll rebinds session-menu and action controls synchronously and reuses pooled outlets across mode toggles", () => {
  setLocale("en");
  const { doc } = createFakeEnv();
  const sessions = Array.from({ length: 120 }, (_, idx) => ({
    sessionId: `conv-${String(idx + 1).padStart(4, "0")}`,
    title: `Session ${String(idx + 1).padStart(4, "0")}`,
    cwd: "/tmp/ws",
    workspaceId: "ws-1",
    pinned: false,
    lastActivityMs: 1_700_000_000_000 + (120 - idx) * 1000,
  }));
  const store = createStore({
    workspaces: [{ id: "ws-1", name: "ws", path: "/tmp/ws", location: { kind: "local" } }],
    sessions,
    activeWorkspaceId: "ws-1",
    activeWorkspace: { location: { kind: "local" }, path: "/tmp/ws" },
    activeSessionId: null,
    activeSummary: undefined,
    recentNext: null,
    recentError: null,
    canArchive: true,
  });
  const controller = {
    attention: new AttentionStore(),
    store,
    hasRetainedWorkspaceDraft: () => false,
    async selectSession() {},
    async setSessionPin() {},
  };
  const slots = new SlotRegistry();
  let menuMounts = 0;
  slots.forGeneration("test@1", "test").registerFactory("contextMenu.button", {
    render(host, ctx) {
      menuMounts += 1;
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.dataset.factory = "contextMenu.button";
      btn.setAttribute("aria-expanded", "false");
      btn.setAttribute("aria-label", ctx.props.label);
      host.replaceChildren(btn);
    },
  });
  const browser = createWorkspaceBrowser(doc, controller, () => {}, () => {}, () => true, slots);
  browser.root.clientHeight = 340;
  doc.body.appendChild(browser.root);
  browser.setViewOptions({ groupBy: "flat" });
  browser.render();

  const initialMounts = menuMounts;
  assert.ok(initialMounts > 0);
  const initialFirst = browser.root.querySelector(".rsi-session-flat-row");
  assert.equal(initialFirst.querySelector('[data-action="pin-session"]').getAttribute("data-pin-session"), "conv-0001");
  assert.equal(initialFirst.querySelector('[data-action="archive-session"]').getAttribute("data-archive-session"), "conv-0001");
  assert.equal(
    initialFirst.querySelector('button[data-factory="contextMenu.button"]').getAttribute("aria-label"),
    "Actions for Session 0001",
  );

  // Scroll down far enough to recycle all mounted rows synchronously with zero new session-menu mounts.
  browser.root.scrollTop = 34 * 60;
  browser.root.dispatchEvent({ type: "scroll" });

  assert.equal(menuMounts, initialMounts, "rebound flat rows must reuse cached contextMenu.button without remounting");
  const firstScrolled = browser.root.querySelector(".rsi-session-flat-row");
  assert.equal(firstScrolled.querySelector(".rsi-session-item").getAttribute("data-session-id"), "conv-0061");
  assert.equal(firstScrolled.querySelector('[data-action="pin-session"]').getAttribute("data-pin-session"), "conv-0061");
  assert.equal(firstScrolled.querySelector('[data-action="archive-session"]').getAttribute("data-archive-session"), "conv-0061");
  assert.equal(
    firstScrolled.querySelector('button[data-factory="contextMenu.button"]').getAttribute("aria-label"),
    "Actions for Session 0061",
  );

  // Toggling flat -> workspace -> flat reuses pooled session-menu outlets with zero extra mounts.
  browser.setViewOptions({ groupBy: "workspace" });
  const afterWorkspaceMounts = menuMounts;
  browser.root.scrollTop = 0;
  browser.setViewOptions({ groupBy: "flat" });
  assert.equal(menuMounts, afterWorkspaceMounts, "pooled flat rows must reuse session-menu outlets across flat toggles");
  const reopenedFirst = browser.root.querySelector(".rsi-session-flat-row");
  assert.equal(reopenedFirst.querySelector('[data-action="pin-session"]').getAttribute("data-pin-session"), "conv-0001");
  assert.equal(
    reopenedFirst.querySelector('button[data-factory="contextMenu.button"]').getAttribute("aria-label"),
    "Actions for Session 0001",
  );

  // Scrolling to a mid-row offset (growing mounted window by 1 row from flatRowPool) never reuses an already-mounted element.
  browser.root.scrollTop = 17;
  browser.root.dispatchEvent({ type: "scroll" });
  const midRows = browser.root.querySelectorAll(".rsi-session-flat-row");
  assert.equal(new Set(midRows).size, midRows.length);
  const midIds = midRows.map(r => r.querySelector(".rsi-session-item").getAttribute("data-session-id"));
  assert.deepEqual(
    midIds,
    Array.from({ length: midRows.length }, (_, idx) => `conv-${String(idx + 1).padStart(4, "0")}`),
  );

  browser.dispose();
});
