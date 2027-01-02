import { sectionOrder } from "../src/features/conversation/section-order.ts";
import { toolIntentMeta } from "../src/models/tool-preview.ts";
import { createToolDisclosure } from "../src/features/conversation/tool-output.ts";
import { installWorkbenchComposition } from "../src/plugins/core-factories.ts";
import { SlotRegistry } from "../src/kernel/slots.ts";
import assert from "node:assert/strict";
import test from "node:test";
import { Marked } from "marked";
import markedCjkFriendly from "marked-cjk-friendly";
import { setLocale } from "../src/kernel/i18n.ts";
import {
  CONTENT_MIN,
  READING_WIDTH_STORAGE_KEY,
  computeMaxReadingWidth,
  createReadingWidthController,
  parseStoredReadingWidth,
  resolveReadingWidth,
} from "../src/features/conversation/reading-width.ts";
import {
  SESSION_PANEL_PINNED_KEY,
  createSessionPanel,
} from "../src/features/conversation/session-panel.ts";
import { formatTokenCount } from "../src/features/conversation/usage-labels.ts";
import { createUsageControls } from "../src/features/conversation/usage-controls.ts";
import {
  assembleConversationTurns,
  compactSnippet,
  entryDisplayText,
  reasoningPreview,
  projectFoldedChatItems,
  stepLabel,
} from "../src/features/conversation/process-folding.ts";
import { createUserText } from "../src/features/secret-mask/user-message.ts";
import { createTurnOutlineRail } from "../src/features/conversation/turn-outline.ts";
import {createImageLightbox} from "../src/features/conversation/image-lightbox.ts";
import {
  createRichComposer,
  detectComposerTrigger,
} from "../src/features/composer/rich-composer.ts";
import {formatMention, inlineMentions, mentionDeletion, mentionPath} from "../src/features/composer/mentions.ts";
import {DraftHistory} from "../src/features/composer/draft-history.ts";
import {
  createQuotePreviewController,
  splitLeadingBlockquotes,
} from "../src/features/composer/quote-preview.ts";
import {
  createModelMenu,
  createSearchableModelPicker,
  filterModelCandidates,
} from "../src/features/composer/model-selection.ts";
import { createStore } from "../src/kernel/store.ts";
import { createTeamMode } from "../src/features/composer/team-mode.ts";
import { createPermissionConfirmationHost } from "../src/features/composer/confirmation.ts";
import { createPermissionPresets } from "../src/features/composer/permission-presets.ts";
import { ModelLiveDecoder } from "../src/models/model-live.ts";
import { loadMarkdownGrammar, needsSettledMarkdown, renderSafeMarkdown, sanitizeImageSrc, streamMarkdown } from "../src/plugins/markdown.ts";
import { workspaceLabels } from "../src/models/navigation.ts";
import { createWorkspaceBrowser } from "../src/plugins/workspace-browser.ts";
import {
  WorkbenchController,
  serializePromptWithQuotes,
  sortSessionsForFlatList,
} from "../src/models/session-store.ts";

await loadMarkdownGrammar();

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
}

class FakeTextNode {
  constructor(data, doc) {
    this.nodeType = 3;
    this.data = String(data);
    this.ownerDocument = doc;
    this.parentNode = null;
  }
  get parentElement() {
    return this.parentNode;
  }
  get textContent() {
    return this.data;
  }
  set textContent(v) {
    this.data = String(v);
  }
  replaceWith(node) {
    this.parentNode.insertBefore(node, this);
    this.remove();
  }
  appendData(text) {
    this.data += text;
  }
  replaceData(offset, count, text) {
    this.data = this.data.slice(0, offset) + text + this.data.slice(offset + count);
  }
  remove() {
    if (!this.parentNode) return;
    const idx = this.parentNode.childNodes.indexOf(this);
    if (idx >= 0) this.parentNode.childNodes.splice(idx, 1);
    this.parentNode = null;
  }
}

class FakeElement {
  constructor(tag, doc) {
    this.tagName = tag.toUpperCase();
    this.nodeType = 1;
    this.ownerDocument = doc;
    this.parentNode = null;
    this.childNodes = [];
    this.className = "";
    this.classList = new FakeClassList(this);
    this.style = new FakeStyle();
    this.attrs = new Map();
    this.dataset = {};
    this.listeners = new Map();
    this.hidden = false;
    this.disabled = false;
    this.tabIndex = -1;
    this.id = "";
    this.type = "";
    this.title = "";
    this.value = "";
    this.placeholder = "";
    this.src = "";
    this.alt = "";
    this.name = "";
    this.open = false;
    this.returnValue = "";
    this.selectionStart = 0;
    this.selectionEnd = 0;
    this.scrollTop = 0;
    this.clientWidth = 1200;
    this.clientHeight = 600;
    this._rect = null;
  }
  get parentElement() {
    return this.parentNode;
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
  get firstElementChild() {
    return this.children[0] ?? null;
  }
  get lastChild() {
    return this.childNodes[this.childNodes.length - 1] ?? null;
  }
  get lastElementChild() {
    const els = this.children;
    return els[els.length - 1] ?? null;
  }
  get nextSibling() {
    if (!this.parentNode) return null;
    const idx = this.parentNode.childNodes.indexOf(this);
    return idx >= 0 ? (this.parentNode.childNodes[idx + 1] ?? null) : null;
  }
  get previousSibling() {
    if (!this.parentNode) return null;
    const idx = this.parentNode.childNodes.indexOf(this);
    return idx > 0 ? (this.parentNode.childNodes[idx - 1] ?? null) : null;
  }
  get isConnected() {
    let cur = this;
    while (cur) {
      if (cur === this.ownerDocument.body) return true;
      cur = cur.parentNode;
    }
    return false;
  }
  get textContent() {
    return this.childNodes.map(n => n.textContent).join("");
  }
  set textContent(v) {
    this.replaceChildren(v === "" ? [] : [new FakeTextNode(v, this.ownerDocument)]);
  }
  get scrollHeight() {
    let sum = 0;
    for (const child of this.children) {
      if (child.hidden) continue;
      const h = Number.parseFloat(child.style.height || child.style.getPropertyValue("height")) || 34;
      sum += h;
    }
    return sum;
  }
  get hostname() { return new URL(this.href).hostname; }
  get href() { return this.getAttribute("href") ?? ""; }
  set href(value) { this.setAttribute("href", value); }
  setAttribute(k, v) {
    this.attrs.set(k, String(v));
    if (k === "id") this.id = String(v);
    if (k === "class") this.className = String(v);
    if (k === "open") this.open = true;
  }
  getAttribute(k) {
    if (k === "id" && this.id) return this.id;
    if (k === "class" && this.className) return this.className;
    if (k === "src" && this.src) return this.src;
    if (k === "alt") return this.alt;
    return this.attrs.get(k) ?? null;
  }
  removeAttribute(k) {
    this.attrs.delete(k);
    if (k === "open") this.open = false;
    if (k === "src") this.src = "";
  }
  hasAttribute(k) {
    return this.attrs.has(k) || (k === "open" && this.open);
  }
  contains(node) {
    let cur = node;
    while (cur) {
      if (cur === this) return true;
      cur = cur.parentNode;
    }
    return false;
  }
  after(...nodes) {
    const next = this.nextSibling;
    for (const node of nodes) this.parentNode.insertBefore(node, next);
  }
  append(...nodes) {
    for (const item of nodes) {
      if (Array.isArray(item)) {
        for (const sub of item) this.insertBefore(sub, null);
      } else {
        this.insertBefore(item, null);
      }
    }
  }
  appendChild(node) {
    return this.insertBefore(node, null);
  }
  prepend(...nodes) {
    const first = this.childNodes[0] ?? null;
    for (const n of nodes) this.insertBefore(n, first);
  }
  insertBefore(node, ref) {
    const child = typeof node === "string" ? new FakeTextNode(node, this.ownerDocument) : node;
    if (child.parentNode) child.remove();
    child.parentNode = this;
    if (!ref) {
      this.childNodes.push(child);
    } else {
      const idx = this.childNodes.indexOf(ref);
      if (idx < 0) this.childNodes.push(child);
      else this.childNodes.splice(idx, 0, child);
    }
    return child;
  }
  replaceChildren(...nodes) {
    for (const c of this.childNodes) c.parentNode = null;
    this.childNodes = [];
    this.append(...nodes);
  }
  replaceWith(node) {
    if (!this.parentNode) return;
    this.parentNode.insertBefore(node, this);
    this.remove();
  }
  remove() {
    if (!this.parentNode) return;
    const idx = this.parentNode.childNodes.indexOf(this);
    if (idx >= 0) this.parentNode.childNodes.splice(idx, 1);
    this.parentNode = null;
  }
  focus() {
    this.ownerDocument.activeElement = this;
  }
  scrollBy(opts) {
    this.scrollTop += opts?.top ?? 0;
  }
  scrollIntoView() {}
  getBoundingClientRect() {
    return this._rect ?? { left: 0, top: 0, width: this.clientWidth, height: this.clientHeight, right: this.clientWidth, bottom: this.clientHeight };
  }
  setRangeText(replacement, start, end) {
    this.value = this.value.slice(0, start) + replacement + this.value.slice(end);
    this.selectionStart = this.selectionEnd = start + replacement.length;
  }
  showModal() {
    this.open = true;
    this.attrs.set("open", "");
  }
  close(ret = "") {
    if (!this.open) return;
    this.returnValue = ret;
    this.open = false;
    this.attrs.delete("open");
    this.dispatchEvent({ type: "close", target: this });
  }
  showPopover() {
    this.onbeforetoggle?.({newState:"open"});
    this._popoverOpen = true;
    this.hidden = false;
  }
  hidePopover() {
    this.onbeforetoggle?.({newState:"closed"});
    this._popoverOpen = false;
    this.hidden = true;
  }
  matches(selector) {
    if (selector === ":popover-open") return Boolean(this._popoverOpen);
    if (selector.startsWith(".")) return this.classList.contains(selector.slice(1));
    if (selector.startsWith("[") && selector.endsWith("]")) {
      const inner = selector.slice(1, -1);
      const eq = inner.indexOf("=");
      if (eq < 0) return this.hasAttribute(inner) || this.#dataMatch(inner, undefined);
      const k = inner.slice(0, eq);
      const v = inner.slice(eq + 1).replace(/^["']|["']$/g, "");
      return this.getAttribute(k) === v || this.#dataMatch(k, v);
    }
    return this.tagName === selector.toUpperCase();
  }
  #dataMatch(attr, val) {
    if (!attr.startsWith("data-")) return false;
    const camel = attr.slice(5).replace(/-([a-z])/g, (_, c) => c.toUpperCase());
    if (!(camel in this.dataset)) return false;
    return val === undefined ? true : String(this.dataset[camel]) === val;
  }
  closest(selector) {
    const parts = selector.split(",").map(s => s.trim());
    let cur = this;
    while (cur && cur.nodeType === 1) {
      if (parts.some(p => cur.matches(p))) return cur;
      cur = cur.parentNode;
    }
    return null;
  }
  querySelectorAll(selector) {
    const out = [];
    const walk = el => {
      for (const c of el.children) {
        if (c.matches(selector)) out.push(c);
        walk(c);
      }
    };
    walk(this);
    return out;
  }
  querySelector(selector) {
    return this.querySelectorAll(selector)[0] ?? null;
  }
  createTHead() {
    const el = this.ownerDocument.createElement("thead");
    this.append(el);
    return el;
  }
  createTBody() {
    const el = this.ownerDocument.createElement("tbody");
    this.append(el);
    return el;
  }
  insertRow() {
    const row = this.ownerDocument.createElement("tr");
    this.append(row);
    return row;
  }
  setPointerCapture(id) { this.captured = id; }
  hasPointerCapture(id) { return this.captured === id; }
  releasePointerCapture(id) { this.captured = undefined; }
  addEventListener(type, fn) {
    let list = this.listeners.get(type);
    if (!list) {
      list = [];
      this.listeners.set(type, list);
    }
    list.push(fn);
  }
  removeEventListener(type, fn) {
    const list = this.listeners.get(type);
    if (!list) return;
    const idx = list.indexOf(fn);
    if (idx >= 0) list.splice(idx, 1);
  }
  dispatchEvent(ev) {
    const event = {
      preventDefault() { this.defaultPrevented = true; },
      stopPropagation() { this.stopped = true; },
      defaultPrevented: false,
      stopped: false,
      target: this,
      ...ev,
    };
    for (const fn of [...(this.listeners.get(event.type) ?? [])]) {
      fn.call(this, event);
    }
    return event;
  }
  click() {
    const ev = this.dispatchEvent({ type: "click", target: this });
    if (!ev.defaultPrevented && typeof this.onclick === "function") {
      this.onclick(ev);
    }
  }
}

function createFakeDoc() {
  const winListeners = new Map();
  const win = {
    ResizeObserver: class { observe() {} disconnect() {} },
    requestAnimationFrame(callback) { this.frame = callback; return 1; },
    cancelAnimationFrame() { delete this.frame; },
    addEventListener(type, fn) {
      let list = winListeners.get(type);
      if (!list) {
        list = [];
        winListeners.set(type, list);
      }
      list.push(fn);
    },
    removeEventListener(type, fn) {
      const list = winListeners.get(type);
      if (!list) return;
      const idx = list.indexOf(fn);
      if (idx >= 0) list.splice(idx, 1);
    },
    dispatchEvent(ev) {
      const event = {
        preventDefault() { this.defaultPrevented = true; },
        stopPropagation() { this.stopped = true; },
        ...ev,
      };
      for (const fn of [...(winListeners.get(event.type) ?? [])]) fn(event);
      return event;
    },
    getSelection: () => null,
  };
  const docListeners = new Map();
  const doc = {
    defaultView: win,
    getSelection() { return null; },
    activeElement: null,
    createElement(tag) {
      return new FakeElement(tag, doc);
    },
    createElementNS(_ns, tag) {
      return new FakeElement(tag, doc);
    },
    createTextNode(text) {
      return new FakeTextNode(text, doc);
    },
    addEventListener(type, fn) {
      let list = docListeners.get(type);
      if (!list) {
        list = [];
        docListeners.set(type, list);
      }
      list.push(fn);
    },
    removeEventListener(type, fn) {
      const list = docListeners.get(type);
      if (!list) return;
      const idx = list.indexOf(fn);
      if (idx >= 0) list.splice(idx, 1);
    },
    dispatchEvent(ev) {
      const event = {
        preventDefault() { this.defaultPrevented = true; },
        stopPropagation() { this.stopped = true; },
        ...ev,
      };
      for (const fn of [...(docListeners.get(event.type) ?? [])]) fn(event);
      return event;
    },
  };
  doc.body = new FakeElement("body", doc);
  return { doc, win };
}

function createMockStorage(initial = {}) {
  const map = new Map(Object.entries(initial));
  const writes = [];
  return {
    writes,
    getItem(k) {
      return map.has(k) ? map.get(k) : null;
    },
    setItem(k, v) {
      writes.push(["set", k, String(v)]);
      map.set(k, String(v));
    },
    removeItem(k) {
      writes.push(["remove", k]);
      map.delete(k);
    },
  };
}

// =========================================================================
// 1. Reading-Width Handles — All 6 Mandatory Tests
// =========================================================================

test("the first visible measurement applies a pending preference without measuring a partial mount", () => {
  const { doc, win } = createFakeDoc();
  const stage = doc.createElement("div");
  Object.defineProperty(stage, "clientWidth", {get() { assert.fail("synchronous column layout"); }});
  const widths = [];
  const rw = createReadingWidthController({
    doc, stage, scrollPort: stage, storage: null,
    onWidthChange: (...sizes) => widths.push(sizes),
  });
  rw.setActive(true);
  rw.resize(0, 0);
  win.dispatchEvent({type:"storage", key:READING_WIDTH_STORAGE_KEY, newValue:"976"});
  assert.deepEqual(widths, []);
  assert.equal(rw.getColumnWidth(), 0);
  rw.resize(1400, 1392);
  rw.resize(1400, 1392);
  assert.deepEqual(widths, [[1392, 976]]);
  assert.equal(rw.rightHandle.getAttribute("aria-valuenow"), "976");
  assert.equal(stage.style.getPropertyValue("--rsi-user-width"), "976px");
  rw.dispose();
});

test("reading-width #1: dual-side drag uses 2x symmetric when centered and 1x when panel docked", () => {
  const { doc } = createFakeDoc();
  const stage = doc.createElement("div");
  const scrollPort = doc.createElement("div");
  doc.body.append(stage);
  const storage = createMockStorage();

  const rw = createReadingWidthController({ doc, stage, scrollPort, storage });
  rw.resize(1400, 1400);
  rw.setActive(true);
  // Default width at 1400px: clamp(680, 1400 * 0.64 = 896, 880) = 880
  assert.equal(rw.getResolvedWidth(), 880);
  assert.equal(storage.writes.length, 0);

  // Centered right-handle outward drag by +50px => +100px (2x) => 980px
  rw.rightHandle.dispatchEvent({ type: "pointerdown", button: 0, pointerId: 1, clientX: 500, clientY: 200 });
  rw.rightHandle.dispatchEvent({ type: "pointermove", pointerId: 1, clientX: 550, clientY: 200 });
  rw.rightHandle.dispatchEvent({ type: "pointerup", pointerId: 1, clientX: 550, clientY: 200 });
  assert.equal(rw.getSavedPreference(), 980);
  assert.equal(rw.getResolvedWidth(), 980);
  assert.equal(storage.getItem(READING_WIDTH_STORAGE_KEY), "980");

  // Centered left-handle outward drag by -40px => +80px (2x) => 1060px
  rw.leftHandle.dispatchEvent({ type: "pointerdown", button: 0, pointerId: 2, clientX: 300, clientY: 200 });
  rw.leftHandle.dispatchEvent({ type: "pointermove", pointerId: 2, clientX: 260, clientY: 200 });
  rw.leftHandle.dispatchEvent({ type: "pointerup", pointerId: 2, clientX: 260, clientY: 200 });
  assert.equal(rw.getSavedPreference(), 1060);

  // Docked panel (endInset > 0) switches to 1x locked-edge drag: +40px => 1100px
  rw.setEndInset(348);
  rw.rightHandle.dispatchEvent({ type: "pointerdown", button: 0, pointerId: 3, clientX: 600, clientY: 200 });
  rw.rightHandle.dispatchEvent({ type: "pointermove", pointerId: 3, clientX: 640, clientY: 200 });
  rw.rightHandle.dispatchEvent({ type: "pointerup", pointerId: 3, clientX: 640, clientY: 200 });
  assert.equal(rw.getSavedPreference(), 1100);
  assert.equal(stage.style.getPropertyValue("--rsi-chat-end-inset"), "348px");
  rw.dispose();
});

test("reading-width #2: keyboard resize, reset, ARIA separator attributes, and en/zh-CN labels", () => {
  setLocale("en");
  const { doc } = createFakeDoc();
  const stage = doc.createElement("div");
  const scrollPort = doc.createElement("div");
  const storage = createMockStorage();
  const rw = createReadingWidthController({ doc, stage, scrollPort, storage });
  rw.resize(1400, 1400);
  rw.setActive(true);

  assert.equal(rw.rightHandle.getAttribute("role"), "separator");
  assert.equal(rw.rightHandle.getAttribute("aria-orientation"), "vertical");
  assert.equal(rw.rightHandle.getAttribute("aria-valuemin"), String(CONTENT_MIN));
  assert.equal(rw.rightHandle.getAttribute("aria-valuemax"), String(computeMaxReadingWidth(1400)));
  assert.equal(rw.rightHandle.getAttribute("aria-valuenow"), "880");
  assert.match(rw.leftHandle.getAttribute("aria-label"), /left margin/i);

  // ArrowRight (+16), Shift+ArrowRight (+64), Home (640), End (max), Backspace (reset)
  rw.rightHandle.dispatchEvent({ type: "keydown", key: "ArrowRight" });
  assert.equal(rw.getSavedPreference(), 896);
  rw.rightHandle.dispatchEvent({ type: "keydown", key: "ArrowRight", shiftKey: true });
  assert.equal(rw.getSavedPreference(), 960);
  rw.rightHandle.dispatchEvent({ type: "keydown", key: "Home" });
  assert.equal(rw.getSavedPreference(), CONTENT_MIN);
  rw.rightHandle.dispatchEvent({ type: "keydown", key: "End" });
  assert.equal(rw.getSavedPreference(), computeMaxReadingWidth(1400));
  const atLimit = storage.writes.length;
  rw.rightHandle.dispatchEvent({ type: "keydown", key: "End" });
  assert.equal(storage.writes.length, atLimit);
  rw.rightHandle.dispatchEvent({ type: "keydown", key: "Backspace" });
  assert.equal(rw.getSavedPreference(), null);
  assert.equal(storage.getItem(READING_WIDTH_STORAGE_KEY), null);

  // dblclick also resets
  rw.leftHandle.dispatchEvent({ type: "keydown", key: "ArrowLeft" }); // outward on left = +16 => 896
  assert.equal(rw.getSavedPreference(), 896);
  rw.leftHandle.dispatchEvent({ type: "dblclick" });
  assert.equal(rw.getSavedPreference(), null);

  setLocale("zh-CN");
  rw.refreshLabels();
  assert.match(rw.rightHandle.getAttribute("aria-label"), /右侧/);
  setLocale("en");
  rw.dispose();
});

test("reading-width #3: Escape cancel mid-drag restores pre-drag width with zero storage writes", () => {
  const { doc, win } = createFakeDoc();
  const stage = doc.createElement("div");
  const scrollPort = doc.createElement("div");
  const storage = createMockStorage({ [READING_WIDTH_STORAGE_KEY]: "900" });
  const rw = createReadingWidthController({ doc, stage, scrollPort, storage });
  rw.resize(1400, 1400);
  rw.setActive(true);
  assert.equal(rw.getResolvedWidth(), 900);

  rw.rightHandle.dispatchEvent({ type: "pointerdown", button: 0, pointerId: 1, clientX: 500, clientY: 100 });
  rw.rightHandle.dispatchEvent({ type: "pointermove", pointerId: 1, clientX: 580, clientY: 100 });
  win.dispatchEvent({ type: "keydown", key: "Escape" });
  assert.equal(win.frame, undefined);
  assert.equal(rw.rightHandle.hasPointerCapture(1), false);
  assert.equal(rw.getResolvedWidth(), 900);
  assert.equal(rw.getSavedPreference(), 900);
  assert.equal(storage.writes.length, 0);
  rw.dispose();
});

test("reading handles coalesce input and use local pointer coordinates without layout reads", () => {
  const {doc} = createFakeDoc();
  const stage = doc.createElement("div");
  let reads = 0;
  const rect = () => { reads++; return {top:20, height:500, width:1400}; };
  stage.getBoundingClientRect = rect;
  const rw = createReadingWidthController({doc, stage, scrollPort:stage, storage:null});
  const handle = rw.rightHandle;
  handle.getBoundingClientRect = rect;
  rw.resize(1400, 1400);
  rw.setActive(true);
  const frames = [];
  doc.defaultView.requestAnimationFrame = cb => frames.push(cb);
  const send = (type, clientX) => handle.dispatchEvent({type, pointerId:1, button:0, offsetY:120, clientY:140, clientX});
  send("pointermove", 45);
  assert.equal(frames.length, 0);
  assert(!handle.style.getPropertyValue("--rsi-width-handle-y"));
  send("pointerdown", 50);
  for (let x = 51; x <= 65; x++) send("pointermove", x);
  assert.equal(frames.length, 1);
  assert(!handle.style.getPropertyValue("--rsi-width-handle-y"));
  frames[0]();
  assert.equal(handle.style.getPropertyValue("--rsi-width-handle-y"), "120px");
  assert.equal(rw.getResolvedWidth(), 910);
  send("pointerup", 66);
  assert(!handle.style.getPropertyValue("--rsi-width-handle-y"));
  assert.equal(rw.getResolvedWidth(), 912);
  assert.equal(reads, 0);
  rw.dispose();
});

test("a released drag includes the last unpainted movement", () => {
  const {doc} = createFakeDoc();
  const stage = doc.createElement("div");
  const storage = createMockStorage();
  const rw = createReadingWidthController({doc, stage, scrollPort:stage, storage});
  rw.resize(1400, 1400);
  rw.setActive(true);
  rw.rightHandle.dispatchEvent({type:"pointerdown", button:0, pointerId:1, clientX:500, clientY:0});
  rw.rightHandle.dispatchEvent({type:"pointerup", pointerId:1, clientX:515});
  assert.equal(rw.getSavedPreference(), 910);
  assert.equal(storage.writes.length, 1);
  rw.dispose();
});

test("changing dock mode applies the new scale only to subsequent movement", () => {
  const {doc} = createFakeDoc();
  const stage = doc.createElement("div");
  const rw = createReadingWidthController({doc, stage, scrollPort:stage, storage:null});
  rw.resize(1400, 1400);
  rw.setActive(true);
  rw.setEndInset(348);
  const send = (type, clientX) => rw.leftHandle.dispatchEvent({type, pointerId:3, button:0, clientX, clientY:40});
  send("pointerdown", 160);
  send("pointermove", 130);
  doc.defaultView.frame();
  assert.equal(rw.getResolvedWidth(), 910);
  rw.setEndInset(0);
  send("pointermove", 120);
  send("pointerup", 120);
  assert.equal(rw.getSavedPreference(), 930);
  rw.dispose();
});

test("reading-width #4: click without movement produces zero storage writes", () => {
  const { doc } = createFakeDoc();
  const stage = doc.createElement("div");
  const scrollPort = doc.createElement("div");
  const storage = createMockStorage();
  const rw = createReadingWidthController({ doc, stage, scrollPort, storage });
  rw.resize(1400, 1400);
  rw.setActive(true);

  rw.rightHandle.dispatchEvent({ type: "pointerdown", button: 0, pointerId: 1, clientX: 500, clientY: 100 });
  rw.rightHandle.dispatchEvent({ type: "pointerup", pointerId: 1, clientX: 500, clientY: 100 });

  assert.equal(rw.getSavedPreference(), null);
  assert.equal(storage.writes.length, 0);
  rw.dispose();
});

test("reading-width #5: narrow-then-widen clamps visually without mutating saved preference or writing storage", () => {
  const { doc } = createFakeDoc();
  const stage = doc.createElement("div");
  const scrollPort = doc.createElement("div");
  const storage = createMockStorage({ [READING_WIDTH_STORAGE_KEY]: "1100" });
  const widths = [];
  const rw = createReadingWidthController({ doc, stage, scrollPort, storage,
    onWidthChange: (available, reading) => widths.push([available, reading]),
  });
  rw.resize(1400, 1400);
  rw.setActive(true);
  assert.equal(rw.getResolvedWidth(), 1100);

  // Narrow viewport to 860px -> max = 860 - 176 = 684px
  rw.resize(860, 853);
  assert.deepEqual(widths.at(-1), [853, 684]);
  assert.equal(rw.getResolvedWidth(), 684);
  assert.equal(rw.getSavedPreference(), 1100);
  assert.equal(storage.writes.length, 0);

  // Widen back to 1400px -> restores 1100px
  rw.resize(1400, 1393);
  assert.equal(rw.getResolvedWidth(), 1100);
  rw.resize(1400, 1398);
  assert.deepEqual(widths.at(-1), [1398, 1100]);
  assert.equal(storage.writes.length, 0);
  rw.dispose();
});

test("reading-width #6: reopen persistence, blank/trajectory exclusion, and wheel vs Ctrl+wheel", () => {
  const { doc } = createFakeDoc();
  const stage = doc.createElement("div");
  const scrollPort = doc.createElement("div");
  scrollPort.clientHeight = 500;
  const storage = createMockStorage({ [READING_WIDTH_STORAGE_KEY]: "1020" });

  assert.equal(parseStoredReadingWidth("1020"), 1020);
  assert.equal(parseStoredReadingWidth("100"), null);
  assert.equal(parseStoredReadingWidth("99999"), null);
  assert.equal(resolveReadingWidth(1400, 1020), 1020);
  assert.equal(computeMaxReadingWidth(5120), 4096);
  assert.equal(computeMaxReadingWidth(800), resolveReadingWidth(800, null));

  const widths = [];
  const rw = createReadingWidthController({ doc, stage, scrollPort, storage,
    onWidthChange: (available, reading) => widths.push([available, reading]),
  });
  // Inactive (blank Hero / Trajectory): handles hidden & no inline override
  assert.equal(rw.leftHandle.hidden, true);
  assert.equal(rw.rightHandle.hidden, true);
  assert.equal(stage.style.getPropertyValue("--rsi-user-width"), "");

  // Active (Chat session): restored from storage
  rw.setActive(true);
  rw.resize(1400, 1400);
  assert.equal(rw.leftHandle.hidden, false);
  assert.equal(stage.style.getPropertyValue("--rsi-user-width"), "1020px");

  rw.setActive(false);
  assert.equal(stage.style.getPropertyValue("--rsi-user-width"), "");
  assert.deepEqual(widths.at(-1), [1400, 880]);
  rw.resize(1040, 1033);
  doc.defaultView.dispatchEvent({type:"storage", key:READING_WIDTH_STORAGE_KEY, newValue:"640"});
  assert.deepEqual(widths, [[1400,1020], [1400,880], [1033,680]]);
  rw.setActive(true);
  assert.deepEqual(widths.at(-1), [1033,640]);
  assert.equal(stage.style.getPropertyValue("--rsi-user-width"), "640px");
  assert.equal(storage.writes.length, 0);

  // Regular vertical wheel scrolls transcript
  const normalWheel = rw.rightHandle.dispatchEvent({ type: "wheel", deltaY: 120, deltaMode: 0, ctrlKey: false });
  assert.equal(normalWheel.defaultPrevented, true);
  assert.equal(scrollPort.scrollTop, 120);

  // Ctrl+wheel (browser zoom) is NOT intercepted
  const zoomWheel = rw.rightHandle.dispatchEvent({ type: "wheel", deltaY: -120, deltaMode: 0, ctrlKey: true });
  assert.equal(zoomWheel.defaultPrevented, false);
  assert.equal(scrollPort.scrollTop, 120);
  rw.dispose();
});

// =========================================================================
// 2. SessionPanel & Context Usage Meter
// =========================================================================

test("SessionPanel: the visible native panel owns Environment controls for this Session", () => {
  const {doc} = createFakeDoc();
  const slots = new SlotRegistry();
  const reads = [], edits = [], buttons = [];
  const create = doc.createElement;
  doc.createElement = tag => {
    const element = create(tag);
    if (tag === "button") buttons.push(element);
    return element;
  };
  const aside = "conversation.chat.aside";
  slots.setActiveSession("one");
  const panelSlots = {[aside]:slots.declareSlot(aside)};
  const withdraw = slots.register({id:"custom", pluginId:"custom", slot:aside, order:0,
    render(host) { host.textContent = "Custom panel"; }});
  const panel = createSessionPanel({
    doc, slots, panelSlots,
    storage:{getItem(key) { reads.push(key); return null; }},
    editWorkspace: workspace => edits.push(workspace.name),
  });
  doc.body.append(panel.toggleButton, panel.panel);
  const select = name => panel.update({
    sessionId:name, viewMode:"chat", cwd:"/" + name, location:{kind:"local"},
    workspace:{name,path:"/" + name,location:{kind:"local"},extraPaths:[]},
    workspacePluginCount:0, activeSessionRunning:false, foldMode:"standard", telemetry:null,
  });
  const edit = () => panel.panel.querySelector('[data-action="edit-workspace"]');
  const created = () => buttons.filter(button => button.dataset.action === "edit-workspace").length;
  panel.resize(1400, 760);
  panel.resize(900, 760);
  select("one");
  assert.deepEqual(reads, []);
  assert.equal(created(), 0);
  panel.resize(1400, 760);
  assert.deepEqual(reads, [SESSION_PANEL_PINNED_KEY]);
  assert.equal(panel.panel.textContent, "Custom panel");
  assert.equal(created(), 0);
  withdraw();
  const first = edit();
  assert.equal(created(), 1);
  panel.resize(900, 760);
  panel.toggleButton.click();
  assert.equal(first, edit());
  panel.releaseSession();
  slots.setActiveSession("two");
  select("two");
  panel.resize(1400, 760);
  assert.deepEqual(reads, [SESSION_PANEL_PINNED_KEY]);
  assert.notEqual(first, edit());
  first.click();
  assert.deepEqual(edits, []);
  edit().click();
  assert.deepEqual(edits, ["two"]);
  panel.dispose();
});

test("SessionPanel: late directory actions stay with their original local folder list", async () => {
  const { doc } = createFakeDoc();
  const offers = [];
  const panel = createSessionPanel({
    doc, slots:new SlotRegistry(), storage:null,
    resolveFolderReveal: () => new Promise(resolve => offers.push(resolve)),
  });
  panel.resize(1400, 760);
  const show = (sessionId, cwd) => {
    panel.update({
      sessionId, viewMode:"chat", cwd, location:{kind:"local"}, activeSessionRunning:false,
      foldMode:"standard", workspacePluginCount:0, telemetry:null,
    });
    panel.panel.querySelector('[data-action="session-details"]').click();
  };
  show("first", "/old");
  show("next", "/new");
  assert.equal(offers.length, 2);
  offers[0](() => assert.fail("stale folder launch"));
  await Promise.resolve();
  const reveal = () => panel.panel.querySelector('[data-action="reveal-path"]');
  assert.equal(reveal(), null);
  offers[1](undefined);
  await Promise.resolve();
  assert.equal(reveal(), null);
  panel.dispose();
});

test("SessionPanel: details cancel pending MCP reads across sessions and dismissals", async () => {
  setLocale("en");
  const { doc } = createFakeDoc();
  const requests = [];
  const panel = createSessionPanel({
    doc, slots:new SlotRegistry(), storage:null,
    resolveFolderReveal: async () => undefined,
    readMcpSummary: signal => new Promise(resolve => requests.push({signal, resolve})),
  });
  panel.resize(1400, 760);
  const select = sessionId => panel.update({
    sessionId, viewMode:"chat", cwd:"/repo", location:{kind:"local"}, activeSessionRunning:false,
    foldMode:"standard", workspacePluginCount:0, telemetry:null,
  });
  const toggle = () => panel.panel.querySelector('[data-action="session-details"]').click();
  select("first");
  toggle();
  select("next");
  assert.equal(requests[0].signal.aborted, true);
  assert.equal(panel.panel.querySelector("[data-mcp-summary]"), null);
  toggle();
  requests[1].resolve(null);
  await Promise.resolve();
  requests[0].resolve({total:1, ready:1, tools:3});
  await Promise.resolve();
  assert.equal(panel.panel.querySelector("[data-mcp-summary]").textContent, "MCP status unavailable");
  panel.refreshTools();
  toggle();
  assert.equal(requests[2].signal.aborted, true);
  requests[2].resolve({total:0, ready:0, tools:0});
  await Promise.resolve();
  assert.equal(panel.panel.querySelector("[data-mcp-summary]"), null);
  panel.dispose();
});

test("short token totals round half units up without trailing decimals", () => {
  assert.equal(formatTokenCount(850), "850");
  assert.equal(formatTokenCount(1_150), "1.2K");
  assert.equal(formatTokenCount(1_950), "2K");
  assert.equal(formatTokenCount(12_400), "12.4K");
  assert.equal(formatTokenCount(100_500), "101K");
  assert.equal(formatTokenCount(1_150_000), "1.2M");
  assert.equal(formatTokenCount(1_500_000), "1.5M");
});

test("Context meter follows only its session and updates independently of token totals", () => {
  setLocale("en");
  const { doc } = createFakeDoc();
  const statistics = createUsageControls(doc, new SlotRegistry());
  doc.body.append(statistics.dock, statistics.popup);
  const metrics = {sessionId:"sess_1", context:{used:64_000,window:128_000}};
  statistics.update("sess_1", metrics, "detailed");
  const meter = statistics.dock.querySelector("[data-context-meter]");
  assert.equal(meter.textContent, "50%");
  const ring = meter.firstChild;
  statistics.update("sess_1", {...metrics, tokens:{input_tokens:1,output_tokens:2}}, "detailed");
  assert.equal(meter.firstChild, ring);
  const usage = statistics.dock.querySelector("[data-composer-stat=usage]");
  assert.equal(usage.textContent, "3 tok");
  statistics.update("sess_1", {...metrics, attempts:3, timing:{turns:1},
    tokens:{input_tokens:1,output_tokens:2,cache_read_tokens:0}}, "detailed");
  assert.equal(usage.textContent,"3 tok · Cache hit 0%");
  assert.equal(statistics.dock.querySelector("[data-composer-stat=activity]").textContent,"1 turn 3 attempts");
  const compact = {...metrics,tokens:{input_tokens:10, output_tokens:4, cache_read_tokens:2}};
  statistics.update("sess_1", compact, "compact");
  const tokens = usage.querySelector("svg");
  assert.equal(tokens?.getAttribute("data-icon"),"tokens");
  assert.equal(usage.querySelector("button"),null);
  const hitText = usage.firstElementChild.lastElementChild.firstChild;
  assert.equal(hitText.textContent,"Cache hit 20%");
  statistics.update("sess_1",{...compact,context:{used:300,window:8192}},"compact");
  assert.equal(usage.querySelector("svg"),tokens);
  assert.equal(usage.firstElementChild.lastElementChild.firstChild,hitText);
  statistics.update("sess_1",{...compact,tokens:{...compact.tokens,cache_read_tokens:5}},"compact");
  assert.equal(usage.querySelector("svg"),tokens);
  assert.equal(usage.textContent,"Cache hit 50%");
  for (const [used, reading] of [[0,"0%"], [1,"<1%"], [127_999,">99%"], [128_000,"100%"]]) {
    statistics.update("sess_1", {...metrics, context:{used,window:128_000}}, "compact");
    assert.equal(meter.textContent, reading);
    assert.equal(meter.getAttribute("aria-label"), reading + " of context used");
  }
  statistics.update("sess_1", {sessionId:"sess_1", tokens:compact.tokens}, "compact");
  assert.ok(!statistics.dock.querySelector("[data-context-meter]"), "a lost reading retires its control");
  statistics.update("sess_2", metrics, "compact");
  assert.ok(statistics.dock.querySelector("[data-composer-stat=context]").hidden);
  statistics.dispose();
});

test("SessionPanel: docked vs overlay mode, environment/context/tools/fold controls, zero-write boot", async () => {
  setLocale("en");

  const { doc } = createFakeDoc();
  const storage = createMockStorage();
  const insets = [];
  const foldModes = [];
  let openedCount = 0;
  const mcpReads = [];

  const panel = createSessionPanel({
    doc, slots:new SlotRegistry(),
    storage,
    onSelectFoldMode: m => foldModes.push(m),
    onEndInsetChange: px => insets.push(px),
    onVisibilityChange: visible => { if (visible) openedCount++; },
    readMcpSummary: async signal => {
      mcpReads.push(signal);
      return mcpReads.length === 1 ? {total:0, ready:0, tools:0} : {total:2, ready:2, tools:7};
    },
  });
  doc.body.append(panel.toggleButton, panel.panel);
  assert.equal(storage.writes.length, 0);

  const viewData = {
    sessionId: "sess_1",
    viewMode: "chat",
    cwd: "/workspace/rsiversi",
    location: { kind: "ssh", target: "devbox" },
    workspacePluginCount: 2,
    activeSessionRunning: true,
    foldMode: "standard",
    telemetry: {
      sessionId: "sess_1",
      context: {used:64_000, window:128_000},
      tokens: {input_tokens: 50_000, output_tokens: 14_000},
    },
    details: {
      runningTurns: 1,
      subagents: {byParent: new Map([["sess_1", [{sessionId: "child", taskName: "Review", status: "running"}]]]), activeCount: 1},
    },
  };
  panel.setSandbox("read-only");
  panel.update({...viewData, telemetry: null, details: undefined});
  panel.resize(0, 760);
  assert.equal(panel.getLayoutMode(), "closed");
  assert.equal(openedCount, 0);
  panel.resize(1400, 760);
  let relabels = 0;
  const label = panel.toggleButton.setAttribute.bind(panel.toggleButton);
  panel.toggleButton.setAttribute = (name, value) => {
    if (name === "aria-label") relabels++;
    label(name, value);
  };
  panel.resize(1500, 760);
  assert.equal(openedCount, 1);
  assert.equal(panel.panel.querySelector('[data-mcp-summary="true"]'), null);
  panel.update(viewData);
  assert.equal(relabels, 0);
  const details = panel.panel.querySelector('[data-action="session-details"]');
  assert.ok(details);
  assert.equal(details.getAttribute('aria-expanded'), 'false');
  assert.match(details.textContent, /rsiversi/);
  assert.match(details.textContent, /SSH devbox/);
  panel.update({...viewData,cwd:undefined,location:undefined,details:undefined});
  assert.ok(panel.panel.querySelector('[data-action="session-details"]') === details);
  assert.equal(details.textContent,"Details");
  assert.doesNotMatch(details.title,/devbox|rsiversi/);
  assert.equal(panel.panel.querySelector('[data-panel-section="context"]'), null);
  panel.refreshTools();
  assert.equal(mcpReads.length, 0);
  details.click();
  await Promise.resolve();
  assert.equal(mcpReads.length, 1);
  assert.equal(panel.panel.querySelector('[data-session-sandbox]').dataset.sessionSandbox, 'read-only');
  assert.equal(details.getAttribute('aria-expanded'), 'true');
  assert.equal(panel.panel.querySelector('[data-mcp-summary="true"]').textContent, "No MCP servers configured");
  assert.equal(panel.panel.querySelector('[data-session-target]'),null);
  panel.update(viewData);
  assert.match(details.textContent,/SSH devbox/);
  assert.equal(details.getAttribute('aria-expanded'), 'true');
  assert.equal(panel.getLayoutMode(), "docked");
  assert.equal(openedCount, 1);
  assert.equal(storage.writes.length, 0);
  panel.toggleButton.click();
  assert.equal(panel.getLayoutMode(), "closed");
  assert.equal(storage.getItem(SESSION_PANEL_PINNED_KEY), "0");
  panel.toggleButton.click();
  assert.equal(panel.getLayoutMode(), "docked");
  assert.equal(storage.getItem(SESSION_PANEL_PINNED_KEY), null);
  assert.equal(insets.at(-1), 348);
  assert.equal(panel.panel.querySelector('[data-panel-section="context"]'), null);
  assert.equal(mcpReads.length, 1);
  details.click();
  await Promise.resolve();
  assert.equal(mcpReads.length, 2);
  assert.equal(details.getAttribute('aria-expanded'), 'true');
  assert.match(panel.panel.textContent, /SSH devbox/);
  const lastPrompt = panel.panel.querySelector('[data-panel-section="context"]');
  assert.doesNotMatch(lastPrompt.textContent, /Input|Output/);
  assert.match(lastPrompt.textContent, /64,000 \/ 128,000 \(50%\)/);
  const totals = () => panel.panel.querySelector('[data-panel-section="usage"]');
  assert.match(totals().textContent, /Session token usage.*50,000.*14,000/);
  assert.match(panel.panel.textContent, /2\/2 MCP servers ready \(7 tools\)/);

  const mode = panel.panel.querySelector('[data-session-sandbox]');
  assert.equal(panel.toggleButton.getAttribute("aria-controls"), panel.panel.id);
  details.focus();
  panel.resize(1350, 740);
  panel.update({...viewData});
  assert.ok(doc.activeElement === details && details.isConnected, "resizing a docked panel preserves keyboard focus");
  panel.setSandbox("workspace-write");
  assert.equal(mode.dataset.sessionSandbox, "workspace-write");
  panel.setSandbox("read-only");
  assert.equal(mode.dataset.sessionSandbox, "read-only");
  assert.equal(panel.panel.querySelector('[data-action="session-details"]'), details);
  panel.update({...viewData, telemetry:{...viewData.telemetry, tokens:{input_tokens:1, output_tokens:2}}});
  assert.ok(lastPrompt.isConnected);
  assert.match(totals().textContent, /Input1Output2/);
  panel.update({...viewData, telemetry:{sessionId:"sess_1", tokens:{input_tokens:23, output_tokens:0}}});
  assert.match(totals().textContent, /Input23Output0/);

  for (const [used, reading] of [[0,"0%"], [1,"<1%"], [127_999,">99%"], [128_000,"100%"]]) {
    panel.update({...viewData, telemetry:{sessionId:"sess_1", context:{used,window:128_000}}});
    assert.ok(panel.panel.querySelector('[data-panel-section="context"]').textContent.includes("(" + reading + ")"));
  }

  // Click Verbose fold switcher
  const verboseBtn = panel.panel.querySelector('[data-fold-mode="verbose"]');
  assert.ok(verboseBtn);
  verboseBtn.click();
  assert.deepEqual(foldModes, ["verbose"]);
  verboseBtn.focus();
  panel.update({...viewData, foldMode:"verbose", telemetry:{ ...viewData.telemetry, context:{used:32_000,window:128_000} }});
  assert.ok(verboseBtn.isConnected && doc.activeElement === verboseBtn);
  assert.equal(verboseBtn.getAttribute("aria-pressed"), "true");
  assert.equal(panel.panel.querySelector("[data-context-percent]").dataset.contextPercent, "25");
  assert.equal(mcpReads.length, 2);

  const writesBeforeOverlay = storage.writes.length;
  panel.resize(1000, 760);
  assert.ok(doc.activeElement === panel.toggleButton, "narrowing returns focus from panel controls");
  panel.update(viewData);
  assert.equal(panel.getLayoutMode(), "closed");
  panel.toggleButton.click();
  assert.equal(panel.getLayoutMode(), "overlay");
  panel.update({ ...viewData, sessionId: "second" });
  assert.equal(panel.getLayoutMode(), "closed");
  panel.update(viewData);
  assert.equal(panel.getLayoutMode(), "closed");
  panel.toggleButton.click();
  assert.equal(insets.at(-1), 0);
  doc.dispatchEvent({ type: "pointerdown", target: details });
  assert.equal(panel.getLayoutMode(), "overlay");
  doc.dispatchEvent({ type: "pointerdown", target: doc.body });
  assert.equal(panel.getLayoutMode(), "closed");
  panel.toggleButton.click();
  panel.update({ ...viewData, viewMode: "trajectory" });
  panel.update(viewData);
  assert.equal(panel.getLayoutMode(), "closed");
  panel.toggleButton.click();
  panel.resize(1400, 760);
  panel.update(viewData);
  assert.equal(panel.getLayoutMode(), "docked");
  panel.resize(1000, 760);
  panel.update(viewData);
  assert.equal(panel.getLayoutMode(), "closed");
  assert.equal(storage.writes.length, writesBeforeOverlay);
  panel.dispose();
});

// =========================================================================
// 3. Process Folding (200 turns) & Virtualized Turn-Outline Rail
// =========================================================================

test("Session activity keeps keyed rows and releases expanded outlets on close and session switch", () => {
  setLocale("en");
  const {doc} = createFakeDoc();
  const slots = new SlotRegistry();
  slots.setActiveSession("parent");
  const handles = {};
  const rendered = [];
  const disposed = [];
  const dismissals = [];
  for (const kind of ["status", "actions", "details", "content"]) {
    const slot = `conversation.session.panel.activity.item.${kind}`;
    handles[slot] = slots.declareSlot(slot);
    slots.register({ id: kind, slot, key: "subagents", order: 1, pluginId: "activity", render(host, ctx) {
      rendered.push([kind, ctx.props.itemId, ctx.props.status]);
      if (kind === "actions") dismissals.push(ctx.props.dismissOverlay);
      host.textContent = kind;
      return () => disposed.push(kind);
    } });
  }
  const opened = [];
  const panel = createSessionPanel({doc, slots, storage: null, panelSlots: handles,
    onSelectSubagent: agent => opened.push(agent.sessionId), onSelectFoldMode() {}});
  doc.body.append(panel.panel);
  const view = {sessionId: "parent", viewMode: "chat", cwd: "/", location: {kind: "local"},
    workspacePluginCount: 0, activeSessionRunning: false, foldMode: "standard",
    details: {subagents: {byParent: new Map([["parent", [{sessionId: "child", taskName: "Review", status: "running"}]]]), activeCount: 1}}};
  panel.resize(1600, 700);
  panel.update(view);
  const row = panel.panel.querySelector("li");
  const button = row.querySelector("button");
  const detail = row.querySelector("details");
  assert.equal(button.textContent, "Review");
  assert.deepEqual(rendered, [["status", "child", "running"], ["actions", "child", "running"]]);
  button.click();
  assert.deepEqual(opened, ["child"]);
  detail.open = true;
  detail.dispatchEvent({type: "toggle"});
  assert.deepEqual(rendered.slice(2), [["details", "child", undefined], ["content", "child", undefined]]);
  panel.resize(1550, 700);
  panel.update(view);
  assert.equal(panel.panel.querySelector("li"), row);
  assert.equal(detail.open, true);
  assert.deepEqual(disposed, []);
  detail.open = false;
  detail.dispatchEvent({type: "toggle"});
  assert.deepEqual(disposed, ["details", "content"]);
  panel.update({...view, details: {subagents: {byParent: new Map([["parent", [
    {sessionId: "child", taskName: "Review", status: "waiting"},
  ]]]), activeCount: 1}}});
  assert.deepEqual(rendered.slice(4), [["status", "child", "waiting"], ["actions", "child", "waiting"]]);
  assert.equal(panel.panel.querySelector("li"), row);
  panel.update({...view, sessionId: "other", details: undefined});
  assert.equal(panel.panel.querySelector("li"), null);
  button.click();
  assert.deepEqual(opened, ["child"]);
  assert.deepEqual(disposed, ["details", "content", "status", "actions", "status", "actions"]);
  panel.resize(390, 844);
  panel.update(view);
  panel.toggleButton.click();
  assert.equal(panel.getLayoutMode(), "overlay");
  for (const dismiss of dismissals.slice(0, 2)) {
    dismiss();
    assert.equal(panel.getLayoutMode(), "overlay");
  }
  dismissals.at(-1)();
  assert.equal(panel.getLayoutMode(), "closed");
  panel.dispose();
  Object.values(handles).forEach(handle => handle.dispose());
});

test("shared tasks read one expanded revision, abort on retirement and ignore late replies", async () => {
  setLocale("en");
  const {doc} = createFakeDoc();
  const reads = [];
  const panel = createSessionPanel({doc, slots:new SlotRegistry(), storage:null, onSelectSubagent() {}, onSelectFoldMode() {},
    readTeamTasks(target, tasks, signal) {
      assert.equal(tasks.length,1);
      return new Promise((resolve, reject) => reads.push({target, task:tasks[0], signal, resolve, reject}));
    }});
  const data = {sessionId:"parent",viewMode:"chat",foldMode:"standard",activeSessionRunning:false,
    location:{kind:"local"},cwd:"/",workspacePluginCount:0};
  const first = {id:4,revision:2,subject:"Publish",status:"pending",blocked:true};
  const other = {id:7,revision:1,subject:"Verify",status:"pending"};
  const update = (...tasks) => panel.setTeam("parent",{total:tasks.length,completed:0,tasks,enabled:true});
  panel.resize(1600, 700);
  panel.update(data);
  update(first,other);
  const section = panel.panel.querySelector('[data-panel-section="shared-tasks"]');
  const button = (i = 0) => section.querySelectorAll("li")[i].querySelector("button");
  assert.equal(reads.length, 0);
  assert.match(section.textContent, /Blocked/);
  const open = button();
  open.focus();
  open.click();
  assert.equal(reads[0].target, "parent");
  assert.equal(reads[0].task.id, 4);
  assert.equal(reads[0].task.revision, 2);
  assert.equal(open.getAttribute("aria-expanded"), "true");
  update({...first,blocked:false}, {...other});
  assert.doesNotMatch(section.textContent, /Blocked/);
  assert.equal(reads.length, 1);
  assert.equal(button(), open);
  assert.equal(doc.activeElement, open);
  button(1).click();
  assert(reads[0].signal.aborted);
  reads[0].resolve(["Late result"]);
  reads[1].resolve(["Current result"]);
  await new Promise(setImmediate);
  assert.match(section.textContent, /Current result/);
  assert.doesNotMatch(section.textContent, /Late result/);
  update({...other}, first);
  assert.match(section.textContent, /Current result/);
  assert.equal(button().getAttribute("aria-expanded"), "true");
  const edited = {...other, revision:2};
  const inspected = button();
  update(edited,first);
  assert.doesNotMatch(section.textContent, /Current result/);
  assert.equal(button(), inspected);
  assert.equal(inspected.getAttribute("aria-expanded"), "true");
  assert.equal(reads.length, 3);
  assert.deepEqual(reads[2].task, edited);
  reads[2].reject(new Error("backend details"));
  await new Promise(setImmediate);
  assert.doesNotMatch(section.textContent, /backend details/);
  const retry = section.querySelector('[data-team-retry]');
  retry.focus();
  retry.click();
  assert.equal(doc.activeElement, inspected);
  reads[3].resolve([null]);
  await new Promise(setImmediate);
  assert.match(section.textContent, /no longer available/);
  button().click();
  button().click();
  panel.toggleButton.click();
  assert(reads[4].signal.aborted);
  panel.toggleButton.click();
  assert.equal(reads.length, 5);
  button().click();
  panel.setTeam("parent", undefined);
  assert(reads[5].signal.aborted);
  update(edited,first);
  button().click();
  panel.update({...data,sessionId:"other"});
  assert(reads[6].signal.aborted);
  panel.update(data);
  button().click();
  const collapse = section.querySelector('[data-section-collapse="shared-tasks"]');
  collapse.click();
  assert(reads[7].signal.aborted);
  update({...first,revision:3,subject:"New release"});
  assert.equal(section.querySelectorAll("li").length,0);
  collapse.click();
  assert.match(button().textContent,/New release/);
  button().click();
  panel.dispose();
  assert(reads[8].signal.aborted);
});

test("shared tasks show owner names, disclose a partial view and reset on a Session change", () => {
  setLocale("en");
  const {doc} = createFakeDoc();
  const panel = createSessionPanel({doc, slots:new SlotRegistry(), storage:null, onSelectSubagent() {}, onSelectFoldMode() {}});
  const agents = {activeCount:1, byParent:new Map([
    ["parent", [{sessionId:"agent",taskName:"Reviewer",status:"running"}]],
  ])};
  const data = {sessionId:"parent", viewMode:"chat", foldMode:"standard", activeSessionRunning:false,
    location:{kind:"local"}, cwd:"/", workspacePluginCount:0, details:{subagents:agents}};
  const tasks = Array.from({length:16}, (_,i) => ({id:i+1,revision:1,subject:"Inspect " + i,
    status:i ? "pending" : "in_progress",owner:i ? undefined : "agent"}));
  panel.resize(1600, 700);
  panel.update(data);
  panel.setTeam("parent",{total:33,completed:10,tasks,enabled:true});
  const section = panel.panel.querySelector('[data-panel-section="shared-tasks"]');
  assert.match(section.textContent, /10 of 33 complete/);
  assert.match(section.textContent, /17 more/);
  assert.match(section.querySelector("li").textContent, /In progress · Reviewer/);
  assert.equal(section.querySelectorAll("li").length, 4);
  section.querySelector("[data-team-fold]").click();
  assert.equal(section.querySelectorAll("li").length, 16);
  panel.update({...data,sessionId:"child",details:undefined});
  assert.equal(panel.panel.querySelector('[data-panel-section="shared-tasks"]'),null);
  panel.setTeam("child",{total:16,completed:0,tasks,enabled:true});
  assert.equal(section.querySelectorAll("li").length, 4);
  panel.setTeam("child",undefined);
  assert.equal(panel.panel.querySelector('[data-panel-section="shared-tasks"]'),null);
  panel.dispose();
});

test("collapsed groups release the ten-row budget and owner links follow the roster without another read", async () => {
  setLocale("en");
  const {doc} = createFakeDoc();
  let reads = 0;
  const inspected = [];
  const panel = createSessionPanel({doc, slots:new SlotRegistry(), storage:null, onSelectSubagent() {}, onSelectFoldMode() {},
    onInspectSubagent: agent => inspected.push(agent.taskName),
    readTeamTasks: async () => { reads++; return ["Review the notes"]; }});
  doc.body.append(panel.panel);
  panel.resize(1600,700);
  const refresh = name => panel.update({sessionId:"parent", viewMode:"chat", foldMode:"standard", activeSessionRunning:false,
    location:{kind:"local"}, cwd:"/", workspacePluginCount:0, details:{subagents:{activeCount:1,
      byParent:new Map([["parent", [{sessionId:"agent", taskName:name, status:"running"}]]])}}});
  refresh("Reviewer");
  const tasks = Array.from({length:10}, (_,i) => ({id:i+1,revision:1,subject:"Inspect " + i,status:"pending",owner:"agent"}));
  panel.setTeam("parent",{total:10,completed:0,tasks,enabled:true});
  const group = panel.panel.querySelector('[data-section-collapse="activity"]');
  const section = panel.panel.querySelector('[data-panel-section="shared-tasks"]');
  assert.equal(section.querySelectorAll("li").length,4);
  group.click();
  assert.equal(section.querySelectorAll("li").length,10);
  section.querySelector("li").querySelector("button").click();
  await new Promise(setImmediate);
  const owner = section.querySelector(".rsi-team-owner-link");
  assert.equal(owner.textContent,"Reviewer");
  owner.focus();
  refresh("Author");
  assert.equal(doc.activeElement,owner);
  assert.equal(owner.textContent,"Author");
  assert.equal(reads,1);
  owner.click();
  assert.deepEqual(inspected,["Author"]);
  assert.equal(panel.panel.hidden,false);
  group.click();
  assert.equal(section.querySelectorAll("li").length,4);
  panel.resize(390,700);
  panel.toggleButton.click();
  section.querySelector("li").querySelector("button").click();
  section.querySelector(".rsi-team-owner-link").click();
  assert.deepEqual(inspected,["Author","Author"]);
  assert.equal(panel.panel.hidden,true, "opening the owner dismisses an overlay");
  panel.dispose();
});

test("long subagent lists mount active rows and retire folded actions independently", () => {
  setLocale("en");
  const {doc} = createFakeDoc();
  const slots = new SlotRegistry();
  slots.setActiveSession("parent");
  const slot = "conversation.session.panel.activity.item.actions";
  const handles = {[slot]:slots.declareSlot(slot)};
  const actions = new Map();
  slots.register({id:"inspect", slot, key:"subagents", order:1, pluginId:"activity", render(host,ctx) {
    actions.set(ctx.props.itemId,ctx);
    return () => actions.delete(ctx.props.itemId);
  }});
  const composition = installWorkbenchComposition(slots);
  const panel = createSessionPanel({doc,slots,storage:null,panelSlots:handles,onSelectFoldMode() {}});
  doc.body.append(panel.panel);
  panel.resize(1600,700);
  const siblings = prefix => Array.from({length:128}, (_,i) => ({
    sessionId:prefix+i, taskName:prefix+i, status:i === 127 ? "waiting" : "idle",
  }));
  const root = siblings("row");
  const byParent = new Map([["parent",root],["row0",siblings("child")]]);
  const view = {sessionId:"parent",viewMode:"chat",foldMode:"standard",activeSessionRunning:false,
    location:{kind:"local"},cwd:"/",workspacePluginCount:0};
  const refresh = () => panel.update({...view,details:{subagents:{byParent,activeCount:2}}});
  refresh();
  assert.equal(actions.size,2);
  assert.deepEqual([...actions.keys()],["row127","row0"]);
  const details = panel.panel.querySelectorAll("li")[1].querySelector("details");
  details.open = true;
  details.dispatchEvent({type:"toggle"});
  const fold = panel.panel.querySelector(".rsi-activity-fold");
  const nested = details.querySelector(".rsi-activity-fold");
  assert.equal(fold.textContent,"Show all 128 subagents");
  const label = fold.firstChild;
  const status = panel.panel.querySelector(".rsi-subagent-status-glyph");
  const glyph = status.firstChild;
  refresh();
  assert.equal(fold.firstChild,label);
  assert.ok(status.firstChild === glyph,"an unchanged activity state retains its status icon");
  assert.equal(actions.size,3);
  fold.click();
  assert.equal(actions.size,129);
  assert.equal(nested.getAttribute("aria-expanded"),"false");
  const obsolete = actions.get("row1");
  nested.click();
  refresh();
  assert.equal(actions.size,256);
  assert.equal(details.querySelectorAll("li").length,128);
  fold.click();
  assert.equal(actions.size,130);
  assert.equal(details.querySelectorAll("li").length,128);
  assert.equal(obsolete.isActionValid(),false);
  nested.click();
  assert.equal(actions.size,3);
  panel.panel.querySelector("li").querySelector("button").focus();
  byParent.set("parent",root.map((item,i) => ({...item,status:i < 7 ? "running" : "idle"})));
  refresh();
  assert.ok(doc.activeElement === fold,"hiding the focused row must focus the fold control");
  assert.deepEqual([...actions.keys()].filter(id => id.startsWith("row")).sort(),["row0","row1","row2","row3"]);
  fold.focus();
  byParent.set("parent",root.slice(0,10));
  refresh();
  assert.equal(panel.panel.querySelectorAll("li").length,11);
  assert.ok(doc.activeElement === panel.panel.querySelector("li").querySelector("button"),"focus leaves a retired fold control");
  assert.equal(fold.isConnected,false);
  const collapse = panel.panel.querySelector('[data-section-collapse="activity"]');
  collapse.click();
  assert.equal(actions.size,0);
  refresh();
  assert.equal(actions.size,0);
  collapse.click();
  assert.equal(actions.size,10);
  panel.dispose();
  composition.dispose();
  assert.equal(actions.size,0);
});

test("a collapsed subagent branch retains inactive parents and mounts only visible descendants", () => {
  setLocale("en");
  const {doc} = createFakeDoc();
  const opened = [];
  const panel = createSessionPanel({doc, slots:new SlotRegistry(), storage: null, onSelectSubagent: agent => opened.push(agent.sessionId), onSelectFoldMode() {}});
  const subagents = {activeCount: 1, byParent: new Map([
    ["review", [{sessionId: "proof", taskName: "Check evidence", status: "waiting"}]],
    ["parent", [{sessionId: "review", taskName: "Review", status: "idle"}]],
  ])};
  const view = {sessionId: "parent", viewMode: "chat", foldMode: "standard", activeSessionRunning: false,
    location: {kind: "local"}, cwd: "/", workspacePluginCount: 0, details: {subagents}};
  panel.resize(1600, 700);
  panel.update(view);
  const row = panel.panel.querySelector("li");
  assert.equal(panel.panel.querySelectorAll("li").length, 1);
  assert.match(row.textContent, /Inactive/);
  assert.match(row.querySelector("summary").textContent, /Subagents \(1\)/);
  const detail = row.querySelector("details");
  detail.open = true;
  detail.dispatchEvent({type: "toggle"});
  const grandchild = detail.querySelector("li");
  assert.match(grandchild.textContent, /Check evidence.*Waiting/);
  grandchild.querySelector("button").click();
  assert.deepEqual(opened, ["proof"]);
  panel.resize(1590, 700);
  panel.update({...view, details: {...view.details, subagents: {...subagents}}});
  assert.equal(detail.querySelector("li"), grandchild);
  setLocale("zh-CN");
  panel.update(view);
  assert.match(grandchild.textContent, /Check evidence.*等待中/);
  assert.match(row.querySelector("summary").getAttribute("aria-label"), /Review.*子智能体（1）/);
  setLocale("en");
  panel.update(view);
  assert.match(grandchild.textContent, /Check evidence.*Waiting/);
  detail.open = false;
  detail.dispatchEvent({type: "toggle"});
  assert.equal(detail.querySelector("li"), null);
  grandchild.querySelector("button").click();
  assert.deepEqual(opened, ["proof"]);
  panel.dispose();
});

test("folds share the unformatted reasoning line and Compact needs no preview", () => {
  const line = "**Find** the   files " + "in the workspace ".repeat(80);
  const turns = assembleConversationTurns([
    {id:"u", role:"user", turnId:"t", text:"Check"},
    {id:"empty", role:"assistant", turnId:"t", reasoning:"** ".repeat(300), text:""},
    {id:"a", role:"assistant", turnId:"t", reasoning:line + "\n\nMore", text:"Done"},
  ]);
  for (const viewMode of ["standard","compact"]) {
    const policy = {viewMode, collapseTiming:"completion", foldedReplies:"all"};
    const work = projectFoldedChatItems(turns,policy,new Map());
    const step = projectFoldedChatItems(turns,policy,new Map([[turns[0].turnKey,true]]));
    const expected = viewMode === "standard" ? line : "";
    assert.equal(work.find(row=>row.kind==="turn-fold").reasoningLine,expected);
    assert.equal(step.find(row=>row.kind==="step-fold").reasoningLine,expected);
  }
});

test("reasoning previews ignore blank work and wait for completed paragraph headings", () => {
  const text = "  **Read files**\r\nitem\n \t\r\nNext section";
  assert.equal(reasoningPreview("heading", true), "");
  assert.equal(reasoningPreview("** ".repeat(300)), "");
  assert.equal(reasoningPreview("***"), "*");
  assert.equal(reasoningPreview("heading", false), "heading");
  assert.equal(reasoningPreview(text, true), "Read files");
  assert.equal(reasoningPreview(text + "\r\nmore text\nlast\n", true), "Next section");
  assert.equal(reasoningPreview(text + "\r\nmore", false), "Read files");
  assert.equal(reasoningPreview("\r\n  \t\n", true), "");
  assert.equal(reasoningPreview("a".repeat(300) + "\n", true).length, 140);
  for (const text of ["**".repeat(200) + "start", "a".repeat(138) + "🦊".repeat(300),
    "**word** ".repeat(4000), "   **phrase** ".repeat(1600), "x".repeat(279) + "****"]) {
    assert.equal(reasoningPreview(text), compactSnippet(text.trimStart().replaceAll("**", ""), 140));
  }
  const [turn] = assembleConversationTurns([{id:"reply",role:"assistant",text:"Done",reasoning:" \r\n "}]);
  assert.equal(turn.stepCount, 0);
});

test("new context keeps the first process record and its expanded step in place", () => {
  const context = (source, factSeq) => ({ id:source, factSeq, turnId:"a", role:"system",
    notice:{kind:"context",source}, text:"" });
  const previous = [{id:"ask",role:"user",turnId:"a",factSeq:1,text:"Check"}, context("skill_catalog",2)];
  const policy = {viewMode:"standard",collapseTiming:"completion",foldedReplies:"all"};
  const open = new Map([["step:skill_catalog",true]]);
  const keys = turns => projectFoldedChatItems(turns,policy,open,{lastTurnRunning:true}).map(row=>row.key);
  const first = ["ask","step:skill_catalog","skill_catalog"];
  assert.deepEqual(keys(assembleConversationTurns(previous)), first);
  const next = [...previous,context("runtime_context",3),context("agent_instructions",4)];
  const expected = [...first,"runtime_context","agent_instructions"];
  assert.deepEqual(keys(assembleConversationTurns(next,previous)),expected);
  assert.deepEqual(keys(assembleConversationTurns(next.slice())),expected);
});

test("context and prompt receipts preserve the group's actual tool activity", () => {
  const activity = (...calls) => {
    const entries = [{role:"user"},{role:"system",notice:{kind:"context",source:"runtime_context"}},
      {role:"system",notice:{kind:"system_prompt"}}, ...calls.map(toolName => ({role:"tool",toolName}))]
      .map((row,i) => ({...row,id:String(i),turnId:"check",text:""}));
    const turns = assembleConversationTurns(entries);
    const rows = projectFoldedChatItems(turns,{viewMode:"standard",collapseTiming:"completion",foldedReplies:"all"},
      new Map(),{lastTurnRunning:true});
    return stepLabel(rows.find(row => row.kind === "step-fold"));
  };
  setLocale("en");
  assert.equal(activity(),"Context");
  assert.equal(activity("bash","pwsh"),"Commands");
  assert.equal(activity("bash","read"),"Commands and file reads");
});

test("step titles describe nested work in display order without implying a Tool ran", async () => {
  const tool = (id, toolName, parent, ordinal) => ({
    id, effectId:id, role:"tool", toolName, turnId:"one", text:"",
    ...(parent && {subcall:{parent_effect_id:parent, ordinal}}),
  });
  const step = (...entries) => projectFoldedChatItems(assembleConversationTurns(entries),
    {viewMode:"standard",collapseTiming:"completion",foldedReplies:"all"}, new Map(),
    {lastTurnRunning:true}).find(item => item.kind === "step-fold");
  const program = tool("root", "run_code");
  const command = tool("command", "bash", "root", 1);
  const duplicate = tool("other", "pwsh", "root", 2);
  const read = tool("read", "read", "root", 3);
  const edit = tool("edit", "write", "root", 4);
  const pair = step(duplicate, command, program);
  const triple = step(read, command, duplicate, program);
  const many = step(tool("last","grep","root",5), read, edit, command, program);
  setLocale("en");
  assert.equal(stepLabel(step({...tool("denied","bash"), review:"AUTO_REVIEW_DENIED",isError:true})), "Commands");
  assert.equal(stepLabel(pair), "Code and commands");
  assert.equal(stepLabel(triple), "Code, commands and file reads");
  assert.equal(stepLabel(many), "Code, commands, file reads and more");
  await setLocale("zh-CN");
  try {
    assert.equal(stepLabel(pair), "代码和命令");
    assert.equal(stepLabel(triple), "代码、命令和文件读取");
    assert.equal(stepLabel(many), "代码、命令、文件读取等");
  } finally {
    setLocale("en");
  }
});

test("work details distinguish running and historical groups and preserve every requested reply", () => {
  const rows = [
    {role:"user", id:"prompt", text:"Check"},
    {role:"assistant", id:"first", reasoning:"\n  Check the path\nThen read", text:"I will check."},
    {role:"tool", id:"file", toolName:"read", text:"Found"},
    {role:"assistant", id:"last", text:"Done."},
  ].map(row => ({...row,turnId:"first"}));
  const turns = assembleConversationTurns(rows);
  const project = (viewMode, running, foldedReplies = "all", overrides = new Map()) =>
    projectFoldedChatItems(turns, {viewMode, collapseTiming:"completion", foldedReplies}, overrides, {lastTurnRunning:running});
  const ids = items => items.filter(i => i.kind === "entry").map(i => i.key);
  for (const mode of ["compact","standard","detailed"]) {
    const settled = project(mode,false);
    assert.deepEqual(ids(settled), ["prompt","first","last"]);
    assert.equal(settled[1].reasoningLine, mode === "compact" ? "" : "Check the path");
    assert.deepEqual(ids(project(mode,false,"final")), ["prompt","last"]);
    const opened = project(mode,false,"final",new Map([[turns[0].turnKey,true]]));
    assert.deepEqual(opened.filter(i=>i.kind==="step-fold").map(i=>i.key),["step:first","step:file"]);
    assert.deepEqual(ids(opened), ["prompt","first","last"]);
    assert(!opened.find(i=>i.key==="first").showReasoning);
    const visible = project(mode,false,"final",new Map([
      [turns[0].turnKey,true],["step:first",true],["step:file",true],
    ]));
    assert.deepEqual(ids(visible), ["prompt","first","file","last"]);
    assert(visible.find(i=>i.key==="first").showReasoning);
  }
  for (const mode of ["compact","standard"]) {
    const active = project(mode,true,"final");
    assert.equal(active.some(i=>i.kind==="turn-fold"),false);
    assert.equal(active[1].kind, "step-fold");
    assert.equal(active[1].expanded, false);
    assert.deepEqual(ids(active), ["prompt","first","last"]);
  }
  for (const mode of ["detailed","verbose"]) {
    const active = project(mode,true,"final",new Map([[turns[0].turnKey,false]]));
    assert.equal(active.some(i => i.kind==="turn-fold"), false);
    assert.deepEqual(ids(active), ["prompt","first","file","last"]);
  }
  const replies = assembleConversationTurns(rows.filter(r=>r.role!=="tool").map(r=>({...r,reasoning:undefined})));
  const folded = foldedReplies => projectFoldedChatItems(replies,
    {viewMode:"standard",collapseTiming:"completion",foldedReplies},new Map());
  assert.deepEqual(folded("all").map(i=>i.key), ["prompt","first","last"]);
  assert.deepEqual(folded("final").map(i=>i.kind), ["entry","turn-fold","entry"]);
});

test("an interleaved human message keeps its position with one visible Turn and one comparison", () => {
  const entries = [
    {id:"start",role:"user",text:"Check"},
    {id:"explain",role:"assistant",text:"I will inspect."},
    {id:"read",role:"tool",text:"Contents"},
    {id:"additional",role:"user",text:"And the directory"},
    {id:"list",role:"tool",text:"Directory"},
    {id:"answer",role:"assistant",text:"Done"},
  ].map(entry=>({...entry,turnId:"a"}));
  const turns = assembleConversationTurns(entries);
  assert.equal(turns.length,1);
  const items = projectFoldedChatItems(turns, {
    viewMode:"standard",collapseTiming:"completion",foldedReplies:"final",
  },new Map());
  assert.deepEqual(items.map(row=>row.key), ["start","explain","step:read","additional","step:list","answer"]);
  assert.deepEqual(items.filter(row=>row.tail?.compare).map(row=>row.key), ["answer"]);
  const running = projectFoldedChatItems(assembleConversationTurns(entries.slice(0,3)), {
    viewMode:"detailed",collapseTiming:"completion",foldedReplies:"all",
  },new Map(),{lastTurnRunning:true});
  assert.deepEqual(running.map(row=>row.key), ["start","explain","read"]);
});

test("next message preserves inline Detailed steps across automated turns and folds on human input", () => {
  const policy = {viewMode:"detailed",collapseTiming:"next-input",foldedReplies:"final"};
  const entries = [
    {id:"ask",turnId:"a",role:"user",text:"Inspect"},
    {id:"tool",turnId:"a",role:"tool",text:"Here"},
    {id:"bot",turnId:"b",role:"assistant",text:"Next",reasoning:"Review"},
  ];
  const folds = () => projectFoldedChatItems(assembleConversationTurns(entries.slice()), policy, new Map())
    .filter(row=>row.kind==="turn-fold").map(row=>row.turnKey);
  assert.deepEqual(folds(), []);
  entries.push({id:"reply",turnId:"c",role:"user",text:"Continue"});
  assert.deepEqual(folds(), ["turn:a","turn:b"]);
});

test("settled turns project each successfully presented file once with its latest description", () => {
  const record = (id, turnId, path_hex, description, is_error = false, version = 1) => ({
    id, role:"tool", toolName:"present", text:"", turnId, toolResult:{
      is_error, value:{presented:{version, files:[{path_hex, description, length:1}]}},
    },
  });
  const turns = assembleConversationTurns([
    record("a", "one", "61", "Draft"), record("b", "one", "62", "Second"),
    record("update", "one", "61", "Final"), record("failed", "one", "63", "", true),
    record("unknown", "one", "64", "", false, 2), record("two", "two", "65", "Later"),
  ]);
  const policy = {viewMode:"standard", collapseTiming:"completion", foldedReplies:"all"};
  const project = running => projectFoldedChatItems(turns, policy, new Map(), {lastTurnRunning:running});
  const cards = items => items.filter(row => row.kind === "turn-tail").map(row => row.tail.files);
  const earlier = [{path:"61",description:"Final"},{path:"62",description:"Second"}];
  assert.deepEqual(cards(project(true)), [earlier]);
  assert.deepEqual(cards(project(false)), [earlier, [{path:"65",description:"Later"}]]);
  assert.equal(project(true).find(row => row.kind === "step-fold" && row.turnNumber === 2).isStreaming, true);
});

test("projection reuses settled rows only within the same folding boundary", () => {
  const policy = {viewMode:"standard",collapseTiming:"next-input",foldedReplies:"final"};
  const entries = Array.from({length:2},(_,i)=>[
    {id:i+"q",role:"user",turnId:"t"+i,text:"Question"},
    {id:i+"s",role:"assistant",turnId:"t"+i,text:"Step"},
    {id:i+"a",role:"assistant",turnId:"t"+i,text:"Done"},
  ]).flat();
  const previous = assembleConversationTurns(entries);
  const earlier = projectFoldedChatItems(previous, policy, new Map());
  const next = assembleConversationTurns([...entries,{id:"next",role:"user",turnId:"third",text:"More"}],entries);
  const rows = projectFoldedChatItems(next, policy, new Map(), {previous});
  assert.equal(rows[0],earlier[0]);
  assert.equal(rows.find(item=>item.key==="0a"),earlier.find(item=>item.key==="0a"));
  assert.equal(earlier.some(item=>item.key==="1s"),true);
  assert.equal(rows.some(item=>item.key==="1s"),false);
  assert.deepEqual(rows,projectFoldedChatItems(next.slice(),policy,new Map()));
  const manual = projectFoldedChatItems(next,policy,new Map([["turn:t0",true]]),{previous});
  assert(manual.some(item=>item.key==="0s"));
  let reads = 0;
  const details = usageVersion => ({
    usageVersion, turnUsage:()=>{ reads++; return {input_tokens:1,output_tokens:usageVersion}; },
  });
  const base = projectFoldedChatItems(previous,policy,new Map(),details(2));
  const detailed = projectFoldedChatItems(next,policy,new Map(),{previous,...details(2)});
  assert(Object.isFrozen(detailed));
  assert.equal(detailed[0],base[0]);
  assert.equal(detailed.find(item=>item.key==="0a").tail.tokens.output_tokens,2);
  const afterGrowth = reads;
  assert.equal(projectFoldedChatItems(next,policy,new Map(),details(2)),detailed);
  assert.equal(reads,afterGrowth);
  const updated = projectFoldedChatItems(next,policy,new Map(),{previous,...details(3)});
  assert.equal(updated.find(item=>item.key==="0a").tail.tokens.output_tokens,3);
  assert.notEqual(updated[0],base[0]);
  assert.equal(projectFoldedChatItems(next,policy,new Map()),rows);
});

test("history updates reuse the exact prefix of intact turns", () => {
  const base = [
    {id:"q", role:"user", text:"One"},
    {id:"a", role:"assistant", text:"Answer", turnId:"first"},
    {id:"next", role:"user", text:"Two", turnId:"second"},
    {id:"step", role:"assistant", text:"Step", turnId:"second"},
    {id:"answer", role:"assistant", text:"Result", turnId:"second"},
  ];
  const earlier = assembleConversationTurns(base);
  const update = (entries, retained) => {
    const next = assembleConversationTurns(entries, base);
    assert.deepEqual(next, assembleConversationTurns(entries.slice()));
    assert.equal(next.filter((turn,i)=>turn===earlier[i]).length,retained);
    return next;
  };
  assert.equal(update(base.slice(),2),earlier);
  update([...base,{id:"end",role:"assistant",text:"Final",turnId:"second"}],1);
  update([...base,{id:"q3",role:"user",text:"More"}],2);
  update([...base,{id:"q3",role:"user",turnId:"second",text:"More"}],1);
  update(base.with(3,{...base[3],reasoning:"Now visible"}),1);
  update(base.slice(0,-2),1);
  update(base.slice(0,2),1);
  update([{id:"old",role:"assistant",text:"Older"},...base],0);
  update([],0);
  update(base.with(1,{...base[1],turnId:"second"}),0);
  const joined = update(base.with(2,{...base[2],turnId:"first"}),0);
  assert.equal(joined[0].interleaved,true);
});

test("turn controls reuse a finished answer and do not change the plain projection", () => {
  const policy = {viewMode:"standard",collapseTiming:"completion",foldedReplies:"all"};
  const turns = assembleConversationTurns([
    {id:"q",role:"user",turnId:"a",factSeq:1,text:"Read"},
    {id:"a",role:"assistant",turnId:"a",factSeq:2,text:"Yes"},
    {id:"next",role:"user",turnId:"b",factSeq:3,text:"Next"},
  ]);
  const project = (running, controls) => projectFoldedChatItems(turns, policy, new Map(),
    {lastTurnRunning:running,turnControls:controls});
  const plain = project(false, false);
  assert.equal(plain.some(row=>row.tail),false);
  const withActions = project(false, true);
  assert.deepEqual(withActions.map(row=>[row.kind,row.tail?.seq]),[
    ["entry",undefined],["entry",2],["entry",undefined],["turn-tail",3],
  ]);
  assert.equal(project(true,true).length,3);
  assert.equal(project(false,false),plain);
});

test("a closed turn keeps its files and actions with the last reply or in one standalone row", () => {
  const policy = {viewMode:"standard", collapseTiming:"completion", foldedReplies:"all"};
  const tokens = {input_tokens:4, output_tokens:3};
  const tool = {id:"file", role:"tool", toolName:"present", turnId:"work", text:"",
    toolResult:{value:{presented:{version:1, files:[{path_hex:"61",description:"Report"}]}}}};
  const reply = {id:"reply", role:"assistant", turnId:"work", text:"Done"};
  const project = (entries, running = false) =>
    projectFoldedChatItems(assembleConversationTurns(entries), policy, new Map(), {lastTurnRunning:running,usageVersion:1,turnUsage:()=>tokens});
  const complete = project([tool, reply]);
  assert.deepEqual(complete.map(row => row.kind), ["turn-fold","entry"]);
  const tail = complete.at(-1).tail;
  assert.equal(tail.tokens, tokens);
  assert.equal(tail.compare, true);
  assert.deepEqual(tail.files, [{path:"61", description:"Report"}]);
  assert.equal(project([tool, reply], true).some(row => row.tail), false);
  const withoutReply = project([tool]);
  assert.equal(withoutReply.at(-1).kind, "turn-tail");
  assert.deepEqual(withoutReply.at(-1).tail, tail);
  const plain = project([reply]);
  assert.equal(plain.length, 1);
  assert.equal(plain[0].tail.compare, false);
  assert.equal(plain[0].tail.tokens, tokens);
});

test("nested calls follow their coordinator and admission order across folds", async () => {
  const tool = (id, parent, ordinal) => ({id, effectId:id, role:"tool", toolName:"read",
    turnId:"one", text:"", ...(parent && {subcall:{parent_effect_id:parent, ordinal}})});
  const toolEntries = [tool("second", "root", 2), tool("unloaded", "other", 1),
    tool("first", "root", 1), tool("root")];
  const turns = assembleConversationTurns(toolEntries);
  const policy = {viewMode:"detailed", collapseTiming:"next-input", foldedReplies:"all"};
  const folded = projectFoldedChatItems(turns, policy, new Map());
  const group = folded.find(item => item.kind === "tool-fold");
  assert.equal(group.count, 2);
  assert.equal(group.expanded, false);
  const visible = items => items.filter(item => item.kind === "entry").map(item => item.key);
  assert.equal(group.program.entry.id, "root");
  assert.equal(group.program.activity, "read");
  assert.deepEqual(visible(folded), ["unloaded"]);
  const open = projectFoldedChatItems(turns, policy, new Map([[group.key, true]]));
  assert.deepEqual(visible(open), ["unloaded", "root", "first", "second"]);
  assert.deepEqual(open.filter(item => item.programSource).map(item => item.key), ["root"]);
  assert.deepEqual(open.filter(item => item.nested).map(item => item.key), ["first", "second"]);
  const verbose = projectFoldedChatItems(turns, {...policy, viewMode:"verbose"}, new Map([[group.key,false]]));
  assert.deepEqual(visible(verbose), visible(open));
  assert(verbose.find(item => item.kind === "tool-fold").program.locked);
  const cached = () => projectFoldedChatItems(turns, {...policy, viewMode:"verbose"}, new Map());
  const projection = cached();
  const source = projection.find(item => item.programSource);
  assert.equal(entryDisplayText(source), "Source and result");
  await setLocale("zh-CN");
  try {
    assert.equal(cached(), projection);
    assert.equal(entryDisplayText(source), "源代码与结果");
  } finally {
    setLocale("en");
  }
  assert.deepEqual(toolEntries.map(entry => entry.id), ["second", "unloaded", "first", "root"]);
});

test("turn previews preserve a complete final character and bound whitespace normalization", () => {
  assert.equal(compactSnippet("abc😀1234", 5), "abc…");
  assert.equal(compactSnippet("abc😀", 5), "abc😀");
  assert.equal(compactSnippet(" abc   xyz ", 6, true), "abc x…");
  assert.equal(compactSnippet("a" + " ".repeat(1000) + "b", 5), "a…");
});

test("process-folding & turn-outline: WeakMap-memoized 200-turn folding and virtualized rail", () => {
  setLocale("en");
  const entries = [];
  for (let i = 1; i <= 200; i++) {
    entries.push({ id: `u-${i}`, role: "user", turnId: `t-${i}`, text: `Prompt ${i}` });
    entries.push({ id: `tool-${i}`, role: "tool", turnId: `t-${i}`, toolName: "read_file", text: "ok" });
    entries.push({
      id: `a-${i}`,
      role: "assistant",
      turnId: `t-${i}`,
      reasoning: `Thinking line for turn ${i}`,
      text: `Answer ${i}`,
    });
  }

  const turns1 = assembleConversationTurns(entries);
  const turns2 = assembleConversationTurns(entries);
  assert.equal(turns1, turns2, "mode switches must reuse WeakMap-cached AssembledTurn[] without re-folding");
  assert.equal(turns1.length, 200);

  const manual = new Map();
  const compactItems = projectFoldedChatItems(turns1, { viewMode: "compact", collapseTiming: "completion", foldedReplies: "all" }, manual);
  const standardItems = projectFoldedChatItems(turns1, { viewMode: "standard", collapseTiming: "completion", foldedReplies: "all" }, manual);
  const verboseItems = projectFoldedChatItems(turns1, { viewMode: "verbose", collapseTiming: "completion", foldedReplies: "all" }, manual);

  // Compact & standard fold all 200 turns (user + fold-bar + finalAssistant = 600 items); standard shows reasoning preview while compact hides it.
  assert.equal(compactItems.length, 600);
  assert.equal(standardItems.length, 600);
  assert.equal(compactItems[2].tail.turnId, "t-1");
  assert.equal(verboseItems.filter(item => item.tail?.compare).length, 200);
  assert.equal(compactItems[1].kind, "turn-fold");
  assert.equal(compactItems[1].reasoningLine, "");
  assert.equal(standardItems[1].kind, "turn-fold");
  assert.equal(standardItems[1].reasoningLine, "Thinking line for turn 1");

  // Verbose expands all tool entries without fold bars (user + tool + assistant = 600 entry items)
  assert.equal(verboseItems.filter(i => i.kind === "turn-fold").length, 0);
  assert.equal(verboseItems.filter(i => i.kind === "entry" && i.entry.role === "tool").length, 200);

  // Manual disclosure expands one turn without touching others
  manual.set(turns1[0].turnKey, true);
  const afterToggle = projectFoldedChatItems(turns1, { viewMode: "standard", collapseTiming: "completion", foldedReplies: "all" }, manual);
  assert.equal(afterToggle.length, 601);

  // Plain turn (no tools/reasoning) emits zero noisy fold chrome
  const plainTurns = assembleConversationTurns([
    { id: "pu-1", role: "user", text: "Hi" },
    { id: "pa-1", role: "assistant", text: "Hello" },
  ]);
  const plainProjected = projectFoldedChatItems(plainTurns, { viewMode: "standard", collapseTiming: "completion", foldedReplies: "all" }, new Map());
  assert.equal(plainProjected.filter(i => i.kind === "turn-fold").length, 0);
  assert.equal(plainProjected.some(i => i.tail), false);

  // Virtualized Turn-Outline Rail for 200 turns
  const { doc } = createFakeDoc();
  const stage = doc.createElement("div");
  doc.body.append(stage);
  const jumped = [];
  let reads = 0;
  const userText = createUserText();
  const rail = createTurnOutlineRail({
    doc, stage, view: () => undefined,
    promptPrefix(text, limit) {
      reads++;
      return userText.prefix(text, limit);
    },
    onJumpToTurn: turn => jumped.push(turn.turnNumber),
  });
  const viewport = rail.nav.querySelector(".rsi-turn-rail-viewport");
  let measurements = 0;
  let activeBeforeMeasurement;
  Object.defineProperty(viewport, "clientHeight", {get() {
    measurements++;
    activeBeforeMeasurement = rail.nav.querySelector('[aria-current="true"]')?.dataset.turnNumber;
    return 420;
  }});
  rail.update(turns1, 0, true);
  assert.equal(rail.nav.hidden, true);
  assert.equal(rail.getVisibleMarkCount(), 0);
  rail.update(turns1, 1280, true);
  const measured = measurements;
  rail.update(turns1, 1180, true);
  assert.equal(measurements, measured);
  assert.equal(rail.nav.hidden, false);
  assert.ok(rail.getVisibleMarkCount() <= 60, `expected virtualized turn marks <= 60, got ${rail.getVisibleMarkCount()}`);
  rail.setActiveTurn(3);
  let top = 0;
  let offsetReads = 0;
  Object.defineProperty(viewport, "scrollTop", {
    get() { offsetReads++; return top; },
    set(value) { top = value; },
  });
  rail.update(turns1.slice(0, 45), 1180, true);
  rail.update(turns1.slice(0, 46), 1180, true);
  assert.equal(offsetReads, 0, "all marks fit one window regardless of rail scroll");
  assert.equal(rail.getVisibleMarkCount(), 46);
  rail.setActiveTurn(46);
  assert.equal(activeBeforeMeasurement, "3", "read the viewport before changing the active mark's style");
  assert.ok(top > 0, "the last mark must still scroll into a shorter viewport");
  top = 40;
  rail.update(turns1.slice(0, 47), 1180, true);
  assert.ok(rail.nav.querySelector('[data-turn-number="47"]'));
  rail.update(turns1, 1180, true);
  rail.setActiveTurn(3);
  const mark3 = rail.nav.querySelector('[data-turn-number="3"]');
  assert.ok(mark3);
  assert.equal(mark3.getAttribute("aria-current"), "true");
  assert.equal(reads, 0);
  mark3.dispatchEvent({ type: "pointerenter" });
  assert.equal(reads, 1);
  assert.equal(rail.tooltip.hidden, false);
  assert.match(rail.tooltip.textContent, /Prompt 3/);
  assert.match(rail.tooltip.textContent, /Answer 3/);
  mark3.click();
  assert.deepEqual(jumped, [3]);

  // Hidden on narrow viewport <= 900
  rail.update(turns1, 880, true);
  assert.equal(rail.nav.hidden, true);
  rail.update(turns1, 1200, true);
  rail.setActiveTurn(195);
  assert.equal(rail.nav.querySelector('[data-turn-number="195"]').getAttribute("aria-current"), "true");
  rail.update(turns1, 880, true);
  viewport.scrollTop = 0;
  rail.update(turns1, 1200, true);
  rail.setActiveTurn(195);
  assert.equal(rail.nav.querySelector('[data-turn-number="195"]')?.getAttribute("aria-current"), "true");
  assert.equal(rail.nav.querySelector('[data-turn-number="195"]').tabIndex, 0);
  rail.dispose();
});

test("older Turn marks share one preview per focus and retire on escape or session changes", async () => {
  const { doc } = createFakeDoc();
  const stage = doc.createElement("div");
  doc.body.append(stage);
  const reads = [];
  const turns = assembleConversationTurns([
    {id:"u", turnId:"open", role:"user",text:"Current prompt"},
    {id:"a", turnId:"open", role:"assistant",text:"Unsettled answer"},
  ]);
  let view = {
    earlierTurns: 2, partialHistory: true, runningTurn:"open",
    turnOutline(number,signal) {
      return new Promise(resolve => reads.push({number, signal, resolve}));
    },
  };
  const rail = createTurnOutlineRail({
    doc, stage, view:() => view, promptPrefix:createUserText().prefix,
    onJumpToTurn: () => assert.fail("unselected"),
  });
  rail.update(turns,1280,true);
  rail.setActiveTurn(1);
  const current = rail.nav.querySelector('[data-turn-number="3"]');
  assert.equal(current.getAttribute("aria-current"),"true");
  current.dispatchEvent({type:"focus"});
  assert.match(rail.tooltip.textContent,/Current prompt/);
  assert.doesNotMatch(rail.tooltip.textContent,/Unsettled/);
  assert.equal(reads.length,0);
  view.runningTurn = undefined;
  rail.update(turns,1280,true);
  assert.match(rail.tooltip.textContent,/Unsettled/);

  const older = rail.nav.querySelector('[data-turn-number="1"]');
  older.dispatchEvent({type:"focus"});
  older.dispatchEvent({type:"pointerenter"});
  assert.deepEqual(reads.map(row => row.number),[1]);
  rail.nav.dispatchEvent({type:"keydown",key:"Escape"});
  assert(reads[0].signal.aborted);
  reads[0].resolve({prompt:"Stale",response:"Stale"});
  await Promise.resolve();
  assert.equal(rail.tooltip.hidden,true);
  older.dispatchEvent({type:"focus"});
  const key = "sk-" + "a1".repeat(24);
  reads[1].resolve({prompt:"Use " + key, response:"Recorded answer"});
  await Promise.resolve();
  assert.match(rail.tooltip.textContent,/Recorded answer/);
  assert.doesNotMatch(rail.tooltip.textContent,/sk-/);
  view = {...view};
  rail.update(turns,1280,true);
  assert(reads[1].signal.aborted);
  assert(rail.tooltip.hidden);
  rail.dispose();
});

// =========================================================================
// 4. Virtualized 3,000-Session Sidebar List
// =========================================================================

test("3,000-session sidebar: deterministic ordering, virtualized <= 48 DOM rows, auto-paging limit 256", async () => {
  setLocale("en");
  const { doc } = createFakeDoc();
  const sample = [
    { sessionId: "s_ord_old", title: "Old", cwd: "/w", lastActivityMs: 1000 },
    { sessionId: "s_pin_b", title: "Pin B", cwd: "/w", lastActivityMs: 5000, pinned: true },
    { sessionId: "s_blank", title: null, draftKind: "local", cwd: "/w", lastActivityMs: 500 },
    { sessionId: "s_arch", title: "Archived", cwd: "/w", lastActivityMs: 9999, archived: true },
    { sessionId: "s_pin_a", title: "Pin A", cwd: "/w", lastActivityMs: 5000, pinned: true },
    { sessionId: "s_ord_new", title: "New", cwd: "/w", lastActivityMs: 8000 },
  ];
  const ordered = sortSessionsForFlatList(sample, "s_blank").map(s => s.sessionId);
  assert.deepEqual(ordered, ["s_blank", "s_pin_a", "s_pin_b", "s_ord_new", "s_ord_old"]);
  const visible = Object.freeze(ordered.map(id => sample.find(item => item.sessionId === id)));
  assert.equal(sortSessionsForFlatList(visible, "s_blank"), visible);
  const archiveLast = Object.freeze([...visible, sample[3]]);
  assert.deepEqual(sortSessionsForFlatList(archiveLast, "s_blank"), visible);
  assert.deepEqual(sortSessionsForFlatList(visible, null).map(row => row.sessionId),
    ["s_pin_a", "s_pin_b", "s_ord_new", "s_ord_old"]);

  const pageCalls = [];
  const fakeMux = {
    connected: false,
    onStatusChange() {},
    subscribe() { return () => {}; },
    async call(path, req) {
      pageCalls.push({ path, req });
      return { entries: [], next: null, can_archive: false };
    },
    close() {},
  };
  const controller = new WorkbenchController(fakeMux);
  const sessions3000 = [];
  for (let i = 0; i < 3000; i++) {
    sessions3000.push({
      sessionId: `sess_${String(i).padStart(4, "0")}`,
      title: `Session #${i}`,
      cwd: "/workspace/main",
      workspaceId: "ws_1",
      lastActivityMs: 1_700_000_000_000 + i * 1000,
    });
  }
  controller.store.setState(s => ({
    ...s,
    workspaces: [{ id: "ws_1", name: "main", path: "/workspace/main", location: { kind: "local" } }],
    activeWorkspaceId: "ws_1",
    activeWorkspace: {location:{kind:"local"}, path:"/workspace/main"},
    sessions: sessions3000,
    recentNext: "cursor-next-page",
  }));

  const browser = createWorkspaceBrowser(doc, controller, () => {}, () => {}, () => true, new SlotRegistry());
  doc.body.append(browser.root);
  browser.root.clientHeight = 520;
  browser.render();

  browser.setViewOptions({ groupBy: "flat" });
  assert.equal(browser.getViewOptions().groupBy, "flat");

  const mountedRows = browser.root.querySelectorAll("[data-row-key]");
  assert.ok(mountedRows.length > 0 && mountedRows.length <= 48, `expected <= 48 mounted DOM rows for 3,000 sessions, got ${mountedRows.length}`);

  // Scrolling near bottom triggers passive auto-paging with limit: 256
  browser.root.scrollTop = 3000 * 34;
  browser.root.dispatchEvent({ type: "scroll" });
  await new Promise(r => setTimeout(r, 10));
  assert.equal(pageCalls.length, 1);
  assert.equal(pageCalls[0].req.limit, 256);

  browser.dispose();
  controller.dispose();
});

// =========================================================================
// 5. Rich Composer, QuotePreview, ModelSelection, PermissionPresets
// =========================================================================

function triggerInput(doc) {
  const field = doc.createElement("div");
  field.readEdit = () => ({text:field.value});
  field.syncReferenceIcons = () => {};
  field.selection = () => ({start:field.selectionStart,end:field.selectionEnd});
  return field;
}

test("composer completes quoted directories, preserving the open quote only while drilling", async () => {
  const { doc } = createFakeDoc();
  const input = triggerInput(doc);
  const list = doc.createElement("div");
  const queries = [];
  const composer = createRichComposer({
    lookupSkills: async () => [],
    launcher: doc.createElement("button"), viewport: doc.body,
    doc, input, list,
    lookupFiles: async query => {
      queries.push(query);
      return query === "my docs/"
        ? [{ kind: "file", display_path: "my docs/read me.md" }]
        : [{ kind: "directory", display_path: "my docs" }];
    },
    getSessionDirectory: () => assert.fail("quoted paths do not search sessions"),
    getStagedReferences: () => [],
    onEdited() {},
  });
  const key = key => composer.keyDown({ key, target: input, preventDefault() {} });
  assert.equal(composer.refresh({text:"Read "}),undefined,"plain input does not start a suggestion task");
  for (const drill of [false, true]) {
    input.value = 'Read @"my';
    input.selectionStart = input.selectionEnd = 9;
    const edit = {text:input.value, caret:input.selection()};
    const selection = input.selection;
    input.selection = () => assert.fail("a committed edit already supplied the caret");
    await composer.refresh(edit);
    input.selection = selection;
    if (drill) {
      key("Tab");
      assert.equal(input.value, 'Read @"my docs/');
      await Promise.resolve();
      assert.equal(queries.at(-1), "my docs/");
      assert.ok(list.querySelector(".rsi-trigger-breadcrumb"));
    }
    key("Enter");
    assert.equal(input.value, drill ? 'Read @"my docs/read me.md" ' : 'Read @"my docs/" ');
  }
  composer.dispose();
});

test("completion preserves the earliest eligible boundary, quote and caret span", () => {
  const at = (text, marker = "|") => detectComposerTrigger(text.replace(marker, ""), text.indexOf(marker));
  assert.deepEqual(at("a\n[/$x(@file|.txt rest"), {
    trigger:"/",query:"$x(@file",start:3,end:16,leading:false,quoted:false,
  });
  assert.deepEqual(at('\t@"one @two (a|" rest'), {
    trigger:"@",query:"one @two (a",start:1,end:15,leading:true,quoted:true,
  });
  assert.equal(at('@"a b\nmore|'), null);
  assert.equal(at('a@"file name|'), null);
  assert.equal(at('see@not-a-token|'), null);
  assert.equal(at('first\u3000$field| rest'), null);
  assert.equal(at("see @my|.js").end, 7);
  assert.equal(at(' //a|'), null);
  assert.equal(detectComposerTrigger("/plan",5,{hasCommandClaim:true}),null);
  assert.equal(at('($x'.repeat(500) + '\u2029end|'), null);
  const path = 'docs/' + '!'.repeat(500) + 'a.md';
  assert.equal(formatMention(path), '@' + path);
  assert.equal(formatMention(path + '！？'), '@"' + path + '！？"');
});

test("a quoted drill in the middle of the draft preserves later prose, punctuation and references", async () => {
  const { doc } = createFakeDoc();
  const input = triggerInput(doc);
  const list = doc.createElement("div");
  const composer = createRichComposer({
    lookupSkills: async () => [],
    launcher: doc.createElement("button"), viewport: doc.body,
    doc, input, list,
    lookupFiles: async query => query === "my docs/"
      ? [{kind:"file", display_path:"my docs/note.md"}]
      : [{kind:"directory", display_path:"my docs"}],
    getSessionDirectory: () => ({sessions: []}),
    getStagedReferences: () => [],
    onEdited() {},
  });
  const key = key => composer.keyDown({key, target: input, preventDefault() {}});
  for (const suffix of [" later", '), then @"a new file"', "，再读下一段。"]) {
    input.value = "Read (@my" + suffix;
    input.selectionStart = input.selectionEnd = 9;
    await composer.refresh();
    key("Tab");
    await Promise.resolve();
    key("Enter");
    assert.equal(input.value, 'Read (@"my docs/note.md"' + suffix);
    assert.equal(input.selectionStart, 'Read (@"my docs/note.md"'.length);
  }
  assert.equal(detectComposerTrigger('@"doc"', 5).end, 6);
  assert.equal(detectComposerTrigger('@"doc"', 6), null);
  composer.dispose();
});

test("only current choices at the opening caret can edit the composer", async () => {
  const { doc } = createFakeDoc();
  const input = triggerInput(doc);
  const list = doc.createElement("div");
  const composer = createRichComposer({
    lookupSkills: async () => [],
    launcher: doc.createElement("button"), viewport: doc.body,
    doc, input, list,
    lookupFiles: async query => [{kind: "file", display_path: query + ".txt"}],
    getSessionDirectory: () => ({sessions: []}),
    getStagedReferences: () => [],
    onEdited() {},
  });
  input.value = "@a";
  input.selectionStart = input.selectionEnd = 2;
  await composer.refresh();
  const old = list.querySelector('[role="option"]');
  input.value = "@b";
  await composer.refresh();
  old.click();
  assert.equal(input.value, "@b");
  const current = list.querySelector('[role="option"]');
  input.selectionStart = 0;
  current.click();
  assert.equal(input.value, "@b");
  assert(list.hidden);
  input.selectionStart = input.selectionEnd = 2;
  const request = composer.refresh();
  input.dispatchEvent({type:"compositionstart"});
  await request;
  assert(list.hidden);
  assert.equal(input.getAttribute("aria-activedescendant"), null);
  composer.dispose();
  assert.equal(input.getAttribute("aria-controls"), null);
});

test("folder controls can leave an empty listing and cannot act on a later menu", async () => {
  const { doc } = createFakeDoc();
  const input = triggerInput(doc);
  const list = doc.createElement("div");
  const queries = [];
  const composer = createRichComposer({
    lookupSkills: async () => [],
    launcher: doc.createElement("button"), viewport: doc.body,
    doc, input, list,
    lookupFiles: async query => {
      queries.push(query);
      return query === "my docs/sub/" ? [] : [{kind:"directory",display_path:query ? "my docs/sub" : "my docs"}];
    },
    getSessionDirectory: () => ({sessions: []}),
    getStagedReferences: () => [],
    onEdited() {},
  });
  input.value = "@";
  input.selectionStart = input.selectionEnd = 1;
  await composer.refresh();
  const first = list.querySelector(".rsi-trigger-drill");
  first.click();
  await Promise.resolve();
  assert.equal(input.value, '@"my docs/');
  const back = list.querySelector(".rsi-trigger-breadcrumb").firstChild;
  const next = list.querySelector(".rsi-trigger-drill");
  assert(!list.querySelector('[role="listbox"]').contains(next));
  next.click();
  await Promise.resolve();
  assert.equal(input.value, '@"my docs/sub/');
  assert.equal(list.querySelector('[role="status"]').textContent, "No matching files or folders.");
  back.click();
  first.click();
  assert.equal(input.value, '@"my docs/sub/');
  const trail = list.querySelector(".rsi-trigger-breadcrumb");
  assert.equal(trail.lastChild.getAttribute("aria-current"), "location");
  trail.querySelectorAll("button")[1].click();
  await Promise.resolve();
  assert.equal(input.value, '@"my docs/');
  list.querySelector(".rsi-trigger-breadcrumb").firstChild.click();
  await Promise.resolve();
  assert.equal(input.value, '@"');
  assert.equal(doc.activeElement, input);
  assert.deepEqual(queries, ["", "my docs/", "my docs/sub/", "my docs/", ""]);
  composer.dispose();
});

test("Escape aborts a pending path lookup and dismisses that hit until the user edits it", async () => {
  const { doc } = createFakeDoc();
  const input = triggerInput(doc);
  const list = doc.createElement("div");
  list.hidden = true;
  const deferred = Promise.withResolvers();
  const requests = [];
  const composer = createRichComposer({
    lookupSkills: async () => [],
    launcher: doc.createElement("button"), viewport: doc.body,
    doc, input, list,
    lookupFiles: (query, {signal}) => {
      requests.push(signal);
      return deferred.promise;
    },
    getSessionDirectory: () => ({ sessions: [], activeSessionId: "s" }),
    getStagedReferences: () => [],
  });
  input.value = "@a";
  input.selectionStart = input.selectionEnd = 2;
  const first = composer.refresh();
  assert(composer.keyDown({ key: "Escape", target: input, preventDefault() {} }));
  assert(requests[0].aborted);
  deferred.resolve([{ kind: "file", display_path: "ab.txt" }]);
  await first;
  await composer.refresh();
  assert.equal(requests.length, 1);
  assert(list.hidden);
  input.value = "@ab";
  input.selectionStart = input.selectionEnd = 3;
  await composer.refresh();
  assert.equal(requests.length, 2);
  assert(!list.hidden);
  assert(composer.keyDown({key:"Tab",shiftKey:true,target:input,preventDefault() {}}));
  assert(list.hidden);
  assert.equal(input.value,"@ab");
  composer.dispose();
});

test("mixed references stay selectable while a second source loads and a path refresh is pending", async t => {
  t.mock.timers.enable({apis:["setTimeout"]});
  const {doc} = createFakeDoc();
  const input = triggerInput(doc);
  const list = doc.createElement("div");
  const paths = Promise.withResolvers();
  const skills = Promise.withResolvers();
  const requests = [];
  const composer = createRichComposer({
    doc, input, list, launcher:doc.createElement("button"), viewport:doc.body,
    getSessionDirectory: () => ({sessions:[{sessionId:"1",title:"Review",cwd:"/docs"}]}),
    getStagedReferences: () => [],
    lookupSkills: () => skills.promise,
    lookupFiles: (query, request) => {
      requests.push(request);
      request.refreshAfter(25);
      return requests.length === 1 ? paths.promise : Promise.resolve([{kind:"file",display_path:"report.md"}]);
    },
  });
  const rows = () => list.querySelectorAll('[role="option"]').map(el => el.firstChild.textContent);
  const key = key => composer.keyDown({key,target:input,preventDefault() {}});
  input.value = "@re";
  input.selectionStart = input.selectionEnd = 3;
  const loading = composer.refresh();
  assert.deepEqual(rows(), ["@Review"]);
  assert(list.querySelector(".rsi-trigger-loading"));
  skills.resolve([{name:"research",description:"Search"}]);
  await Promise.resolve();
  assert.deepEqual(rows(), ["@research","@Review"]);
  assert(key("ArrowDown"));
  t.mock.timers.tick(50);
  assert.equal(requests.length,1);
  paths.resolve([{kind:"file",display_path:"readme.md"}]);
  await loading;
  assert.deepEqual(rows(), ["@readme.md","@research","@Review"]);
  assert.equal(list.querySelector('[aria-selected="true"]').firstChild.textContent,"@Review");
  assert.equal(list.querySelector(".rsi-trigger-loading"),null);
  t.mock.timers.tick(25);
  await Promise.resolve();
  assert.deepEqual(rows(), ["@report.md","@research","@Review"]);
  assert.equal(list.querySelector('[aria-selected="true"]').firstChild.textContent,"@Review");
  assert(key("Escape"));
  assert(requests[1].signal.aborted);
  t.mock.timers.tick(25);
  assert.equal(requests.length,2);
  assert(list.hidden);
  composer.dispose();
});

test("session suggestions stop after the first six eligible matches, following files", async () => {
  const { doc } = createFakeDoc();
  const input = triggerInput(doc);
  const list = doc.createElement("div");
  const sessions = [
    { sessionId: "active" }, { archived: true }, { draftKind: "local" }, { draftKind: "shared" },
    { title: "other" }, ...Array.from({ length: 6 }, (_, i) => ({ title: "Item " + i })),
  ].map((item, i) => ({ sessionId: "s" + i, title: "Item", cwd: "/w", ...item }));
  sessions.push({ get title() { assert.fail("scanned beyond the last visible match"); } });
  const references = [];
  const composer = createRichComposer({
    lookupSkills: async () => [],
    launcher: doc.createElement("button"), viewport: doc.body,
    doc, input, list,
    lookupFiles: async () => [{ kind: "file", display_path: "items.md" }],
    getSessionDirectory: () => ({ sessions, activeSessionId: "active" }),
    getStagedReferences: () => references,
  });
  input.value = "@ite";
  input.selectionStart = input.selectionEnd = input.value.length;
  await composer.refresh();
  const rows = list.querySelectorAll('[role="option"]');
  assert.deepEqual(Array.from(rows, row => row.dataset.triggerKind), ["file", ...Array(6).fill("session")]);
  assert.deepEqual(Array.from(rows, row => row.firstChild.textContent), ["@items.md",
    "@Item 0", "@Item 1", "@Item 2", "@Item 3", "@Item 4", "@Item 5"]);
  for (const id of ["a", "b", "c", "d"]) references.push({sourceSessionId:id, label:id});
  await composer.refresh();
  assert.equal(list.querySelectorAll('[role="option"]').length, 1);
  references.push({sourceSessionId:"e", label:"e"});
  composer.syncTokens();
  assert.match(composer.tokenBar.querySelector('[role="status"]').textContent, /4/);
  references.pop();
  composer.syncTokens();
  assert.equal(composer.tokenBar.querySelector('[role="status"]'), null);
  composer.dispose();
});

test("the active draft groups adjacent typing and keeps IME and replacement edits distinct", () => {
  const history = new DraftHistory();
  history.input("ab", "a😀b", 3, "insertText", "😀", 100);
  history.input("a😀b", "a😀xb", 4, "insertText", "x", 1100);
  history.input("a😀xb", "a😀xyb", 5, "insertText", "y", 2101);
  history.input("a😀xyb", "a😀你好b", 5, "compositionend", "你好", 2150);
  history.input("a😀你好b", "a😀你好b", 5, "insertText", "你好", 2151);
  assert.deepEqual(history.undo("a😀你好b"), {start:3,length:2,text:"xy"});
  assert.deepEqual(history.undo("a😀xyb"), {start:4,length:1,text:""});
  assert.deepEqual(history.undo("a😀xb"), {start:1,length:3,text:""});
  assert.equal(history.undo("ab"),undefined);
  assert.deepEqual(history.redo("ab"), {start:1,length:0,text:"😀x"});
  history.input("a😀xb","a\n😀xb",2,"insertFromPaste",null,3000);
  assert.equal(history.redo("a\n😀xb"),undefined);
  assert.deepEqual(history.undo("a\n😀xb"), {start:1,length:1,text:""});
  history.clear();
  assert.equal(history.undo("a😀xb"),undefined);
  assert.equal(history.redo("a😀xb"),undefined);
});

test("backward and forward deletion preserve the order of removed draft text", () => {
  const history = new DraftHistory();
  history.input("abcdef", "abdef", 2, "deleteContentBackward", null, 100);
  history.input("abdef", "adef", 1, "deleteContentBackward", null, 110);
  history.input("adef", "aef", 1, "deleteContentForward", null, 120);
  history.input("aef", "af", 1, "deleteContentForward", null, 130);
  assert.deepEqual(history.undo("af"), {start:1,length:0,text:"de"});
  assert.deepEqual(history.undo("adef"), {start:1,length:0,text:"bc"});
  assert.deepEqual(history.redo("abcdef"), {start:1,length:2,text:""});
  assert.deepEqual(history.redo("adef"), {start:1,length:2,text:""});
});

test("removing a mention edits the first exact span and preserves surrounding text", () => {
  function remove(text, label, expected) {
    const match = [...inlineMentions(text)].find(token=>token.label === label);
    assert(match,label);
    const {start,end}=mentionDeletion(text,match);
    assert.equal(text.slice(0,start) + text.slice(end),expected);
  }
  remove("  $lint-fast $lint done", "$lint", "  $lint-fast done");
  remove("  @a.tsx @a.ts \n  after", "@a.ts", "  @a.tsx \n  after");
  remove('  @"src/dir.ts" tail', "@src/dir.ts", "  tail");
  remove('@"src/docs/" next', "@src/docs/", "next");
  remove('@"my $skill @other.ts folder/a.txt" @a.ts', "@a.ts", '@"my $skill @other.ts folder/a.txt"');
  remove("See (@src/foo.ts), @src/foo.ts.", "@src/foo.ts", "See (), @src/foo.ts.");
  remove("See this @src/foo.ts.", "@src/foo.ts", "See this.");
  remove("在此\n  @图.png。", "@图.png", "在此\n  。");
  remove('read @"a.ts" @a.ts again', "@a.ts", "read @a.ts again");
  remove("read @a.ts again", "@a.ts", "read again");
  const text = "See @a.ts and @a.ts.";
  const second = [...inlineMentions(text)][1];
  const {start,end} = mentionDeletion(text,second);
  assert.equal(text.slice(0,start)+text.slice(end),"See @a.ts and.");
});

test("a reused conversation label removes the current draft's version", () => {
  const { doc } = createFakeDoc();
  const input = triggerInput(doc);
  const list = doc.createElement("div");
  const first = {sourceSessionId:"one", label:"Docs", raw:{}};
  const second = {...first, raw:{}};
  let current = first;
  const removed = [];
  const composer = createRichComposer({doc, input, list, launcher: doc.createElement("button"), viewport: doc.body, getStagedReferences: () => [current],
    onRemoveStagedReference: ref => removed.push(ref)});
  composer.syncTokens();
  const button = composer.tokenBar.firstChild.lastChild;
  current = second;
  composer.syncTokens();
  assert.equal(composer.tokenBar.firstChild.lastChild, button);
  button.click();
  assert.equal(removed[0], second);
  composer.dispose();
});

test("file suggestions only insert paths that round-trip through the mention grammar", async () => {
  const { doc } = createFakeDoc();
  const input = triggerInput(doc);
  const list = doc.createElement("div");
  const composer = createRichComposer({
    lookupSkills: async () => [],
    launcher: doc.createElement("button"), viewport: doc.body,
    doc, input, list, getStagedReferences: () => [], onEdited() {},
    getSessionDirectory: () => ({sessions: []}),
    lookupFiles: async () => [
      ...['a"b.txt', "a\nb.txt", "a]b.txt", "a.ts.", "README"].map(display_path => ({kind:"file", display_path})),
      {kind:"file", display_path:"a�", path:"6180"},
      {kind:"file", display_path:"a�", path:"61efbfbd"},
    ],
  });
  const paths = ["a]b.txt", "a.ts.", "README", "a�"];
  for (const [index, path] of paths.entries()) {
    input.value = '@a';
    input.selectionStart = input.selectionEnd = 2;
    await composer.refresh();
    const options = list.querySelectorAll('[role="option"]');
    assert.equal(options.length, paths.length);
    assert.equal(options[index].firstChild.textContent, "@" + path);
    for (let i = 0; i < index; i++) composer.keyDown({key:"ArrowDown", target:input, preventDefault() {}});
    composer.keyDown({key:"Enter", target:input, preventDefault() {}});
    assert.equal(input.value, '@"' + path + '" ');

  }
  composer.dispose();
});

test("command and skill prefixes share one read per catalog until the picker closes", async () => {
  const {doc} = createFakeDoc();
  const input = triggerInput(doc);
  const list = doc.createElement("div");
  const commands = Promise.withResolvers();
  const requests = [], skills = [];
  let result = commands.promise;
  let disconnects = 0;
  doc.defaultView.ResizeObserver = class {
    observe() {}
    disconnect() { disconnects++; }
  };
  const composer = createRichComposer({
    doc, input, list, launcher: doc.createElement("button"), viewport: doc.body,
    getSessionDirectory: () => ({sessions: [], activeSessionId: "active"}),
    getStagedReferences: () => [],
    canRunSessionCommands: () => true,
    canOpenPicker: () => true,
    lookupCommands(signal) {
      requests.push(signal);
      return result;
    },
    lookupFiles: async () => [],
    async lookupSkills(signal) {
      skills.push(signal);
      return [{name: "review", description: ""}, {name: "render", description: ""}];
    },
  });
  function edit(text) {
    input.value = text;
    input.selectionStart = input.selectionEnd = text.length;
    return composer.refresh();
  }

  const first = edit("/");
  const second = edit("/mo");
  assert.equal(requests.length, 1);
  assert.deepEqual(skills,requests);
  assert(!requests[0].aborted);
  commands.resolve({revision: {kind:"durable", control_seq: 1}, commands: []});
  await Promise.all([first, second]);
  assert(list.textContent.includes("/model"));
  assert(!list.textContent.includes("/file"));
  await edit("/comp");
  assert(list.textContent.includes("/compact"));
  assert(!list.textContent.includes("/model"));
  assert.equal(requests.length, 1);
  assert.equal(disconnects, 0);
  await edit("/xyzzy");
  assert(list.hidden);
  await edit("/xyz");
  await edit("/mo");
  assert(list.textContent.includes("/model"));
  assert.equal(requests.length, 1, "backspacing past a miss reuses the catalog");

  await edit("/rev");
  assert(list.textContent.includes("/review"));
  assert.equal(skills.length,1);
  await edit("$re");
  assert.equal(list.hidden,true);
  await edit("@re");
  assert(list.textContent.includes("render"));
  await edit("@rev");
  assert(list.textContent.includes("review"));
  assert(!list.textContent.includes("render"));
  assert.equal(skills.length, 2);
  composer.close();
  await edit("@rev");
  assert.equal(skills.length, 3);

  const stale = edit("/");
  composer.close();
  assert(requests[1].aborted && skills[3].aborted);
  await stale;
  assert(list.hidden);

  result = Promise.resolve({revision: null, commands: []});
  await edit("/");
  result = commands.promise;
  await edit("/m");
  assert.equal(requests.length, 4, "missing active-session catalog can be retried");
});

test("Add keeps the selection and offers files even while command discovery is pending", async () => {
  const {doc} = createFakeDoc();
  const input = triggerInput(doc);
  const list = doc.createElement("div");
  const launcher = doc.createElement("button");
  const catalog = Promise.withResolvers();
  const actions = [];
  const composer = createRichComposer({
    doc, input, list, launcher, viewport: doc.body,
    getSessionDirectory: () => ({sessions: [], activeSessionId: null}),
    getStagedReferences: () => [],
    canRunSessionCommands: () => true,
    canOpenPicker: () => true,
    lookupCommands: () => catalog.promise,
    lookupSkills: async()=>[],
    onExecuteBuiltinCommand: name => actions.push(name),
    onEdited: () => actions.push("edited"),
  });
  input.value = "keep draft";
  input.selectionStart = 5;
  input.selectionEnd = 10;
  launcher.click();
  const file = list.querySelector('[role="option"]');
  assert.equal(launcher.getAttribute("aria-expanded"), "true");
  assert.equal(file.getAttribute("aria-selected"), "true");
  file.click();
  assert.deepEqual(actions, ["file"]);
  assert.equal(input.value, "keep draft");
  assert.equal(launcher.getAttribute("aria-expanded"), "false");
  catalog.resolve({revision:null, commands:[{id:"review", name:"review", inputKind:"text", description:"Review"}]});
  await catalog.promise;
  assert(list.hidden);
  launcher.click();
  await catalog.promise;
  file.click();
  assert.deepEqual(actions, ["file"]);
  assert(!list.textContent.includes("/compact"));
  assert(!list.textContent.includes("/review"));
  assert(list.textContent.includes("/model"));
  launcher.click();
  assert(list.hidden);

  input.selectionStart = 0;
  launcher.click();
  await catalog.promise;
  assert(list.textContent.includes("/review"));
  input.selectionEnd = 0;
  doc.dispatchEvent({type:"selectionchange"});
  assert(list.hidden);
  input.value = "/file";
  input.selectionStart = input.selectionEnd = 5;
  await composer.refresh();
  composer.keyDown({key:"Enter", target:input, preventDefault() {}});
  assert.equal(input.value, "");
  assert.deepEqual(actions, ["file", "edited", "file"]);
  composer.dispose();
});

test("native drops and absolute completion use the selected session's working directory",()=>{
  assert.equal(mentionPath("/work/plan 1.md","/work"),"plan 1.md");
  assert.equal(mentionPath("/work2/x","/work"),"/work2/x");
  assert.equal(mentionPath("C:\\work\\src\\x.ts","C:/work/"),"src/x.ts");
  assert.equal(mentionPath("/work","/work/"),".");
  assert.equal(mentionPath("/src/x","/"),"src/x");
  assert.equal(mentionPath("src/name\\1","/repo"),"src/name\\1");
});

test("rich-composer: /, @file/@dir Tab drill + breadcrumb, @session reference, $skill, and IME guard", async () => {
  setLocale("en");
  assert.equal(detectComposerTrigger("https://example.com/a", 21), null);
  assert.equal(detectComposerTrigger("See @\"my file.ts\"", 16)?.quoted, true);

  const { doc } = createFakeDoc();
  const input = triggerInput(doc);
  const list = doc.createElement("div");
  doc.body.append(input, list);

  const capturedRefs = [];
  const builtins = [];
  const composer = createRichComposer({
    launcher: doc.createElement("button"), viewport: doc.body,
    doc,
    input,
    list,
    lookupFiles: async q =>
      q === "src/"
        ? [{ path: "src/index.ts", display_path: "src/index.ts", kind: "file" }]
        : [{ path: "src", display_path: "src", kind: "directory" }],
    getSessionDirectory: () => ({
      sessions: [{ sessionId: "sess_design", title: "Design Review", cwd: "/w" }],
      activeSessionId: "here",
    }),
    canRunSessionCommands: () => true,
    canOpenPicker: () => true,
    lookupCommands: async () => ({
      revision: { kind: "durable", control_seq: 3 },
      commands: [{ id: "cmd_1", name: "review", description: "Run review", draftSafe: true, inputKind: "text", inputHint: "scope", acceptsAttachments: false }],
    }),
    lookupSkills: async () => [
      {name:"tdd",description:"Test-driven dev",model_readable:true},
      {name:"review",description:"My checklist",model_readable:false},
    ],
    getStagedReferences: () => capturedRefs,
    onCaptureSessionReference: async (sid, title) => {
      capturedRefs.push({ label: title, sourceSessionId: sid, raw: { session_id: sid } });
      composer.syncTokens();
    },
    onRemoveStagedReference: ref => {
      const idx = capturedRefs.indexOf(ref);
      if (idx >= 0) capturedRefs.splice(idx, 1);
    },
    onExecuteBuiltinCommand: b => builtins.push(b),
    onExecuteBareCommand: () => {},
    onEdited: () => {},
  });
  doc.body.append(composer.tokenBar);

  // 1. @dir Tab drill -> breadcrumb + child file pick
  input.value = "@sr";
  input.selectionStart = input.selectionEnd = 3;
  await composer.refresh();
  assert.equal(list.hidden, false);
  assert.equal(list.querySelector('[role="listbox"]').getAttribute("aria-label"), "Workspace paths");
  assert.equal(composer.keyDown({ key: "Tab", target: input, isComposing: true, preventDefault() {} }), false, "IME composition must guard Tab");
  assert.equal(composer.keyDown({ key: "Tab", target: input, preventDefault() {} }), true);
  assert.equal(input.value, "@src/");
  await new Promise(r => setTimeout(r, 10));
  assert.ok(list.querySelector(".rsi-trigger-breadcrumb"), "drilled path must render folder breadcrumb");

  // 2. Escape dismisses and suppresses immediate re-open on identical trigger
  assert.equal(composer.keyDown({ key: "Escape", target: input, preventDefault() {} }), true);
  assert.equal(list.hidden, true);
  await composer.refresh();
  assert.equal(list.hidden, true);

  // 3. @session reference capture pill
  input.value = "@design";
  input.selectionStart = input.selectionEnd = 7;
  await composer.refresh();
  const sessionOpt = list.querySelector('[data-trigger-kind="session"]');
  assert.ok(sessionOpt);
  sessionOpt.click();
  await new Promise(r => setTimeout(r, 10));
  assert.equal(capturedRefs.length, 1);
  assert.ok(composer.tokenBar.querySelector('[data-reference-pill="session"]'));

  // 4. / command claim pill + builtin /model
  input.value = "/rev";
  input.selectionStart = input.selectionEnd = 4;
  await composer.refresh();
  composer.keyDown({ key: "Enter", target: input, preventDefault() {} });
  assert.equal(composer.getCommandClaim()?.id, "cmd_1");
  assert.equal(composer.getCommandClaim()?.name, "review");
  assert.equal(composer.getCommandClaim()?.acceptsAttachments, false);
  assert.ok(composer.tokenBar.querySelector('[data-command-pill="review"]'));

  composer.clearCommandClaim();
  input.value = "/mod";
  input.selectionStart = input.selectionEnd = 4;
  await composer.refresh();
  composer.keyDown({ key: "Enter", target: input, preventDefault() {} });
  assert.deepEqual(builtins, ["model"]);

  for (const [text,expected] of [["/td","/tdd "],["See /td","See $tdd "],["/checklist","/skill review "]]) {
    input.value = text;
    input.selectionStart = input.selectionEnd = text.length;
    await composer.refresh();
    composer.keyDown({key:"Enter",target:input,preventDefault(){}});
    assert.equal(input.value,expected);
    assert.equal(composer.getCommandClaim(),null);
  }

  // 5. Unified file and skill completion.
  input.value = "@td";
  input.selectionStart = input.selectionEnd = 3;
  await composer.refresh();
  list.querySelector('[data-trigger-kind="skill"]').click();
  assert.equal(input.value, "$tdd ");

  composer.dispose();
});

function permissionPicker(doc, executeSessionCommand, update, catalog = {
  modes:["read-only", "workspace-write", "danger-full-access"].map(preset => ({preset})),
}, autoReview = createStore(null)) {
  const setup = {
    autoReview,
    store:createStore({skipConfirmations:[]}),
    watchAutoReview() {},
  };
  const mux = {async call(path,{target}) {
    assert(path.endsWith("/permission/catalog/1/read"));
    return {target, body:catalog};
  }};
  return createPermissionPresets(doc, {setup, mux, executeSessionCommand}, update,
    createPermissionConfirmationHost(doc, setup, () => {}));
}

test("a disabled Auto setting wins in either delivery order with an older Session catalog", async () => {
  for (const first of ["catalog", "setting"]) {
    const {doc} = createFakeDoc();
    const review = createStore(null);
    const picker = permissionPicker(doc, assert.fail, () => {}, {
      modes:["read-only","auto"].map(preset => ({preset})),
    }, review);
    const current = {value:{sandbox:"read-only",approval:"ask"},revision:{kind:"draft",revision:1}};
    const session = {permission:{getSnapshot:() => current},owner:{getSnapshot:() => true}};
    const draft = {};
    doc.body.append(picker.button, picker.menu);
    picker.bind(session,draft);
    picker.menu.showPopover();
    const choices = () => picker.menu.children.map(row => row.dataset.permissionPreset);
    if (first === "catalog") {
      await Promise.resolve();
      assert.deepEqual(choices(),["read-only","auto"]);
    }
    review.setState({value:{enabled:false}});
    picker.bind(session,draft);
    await Promise.resolve();
    assert.deepEqual(choices(),["read-only"]);
    picker.dispose();
  }
});

test("blank permissions do not span composers or allow submission during preparation", async () => {
  const {doc} = createFakeDoc();
  const saves = [];
  const pending = Promise.withResolvers();
  const busy = [];
  const picker = permissionPicker(doc, (command, mode, revision) => {
    assert.equal(command, "rsi.permission.select");
    saves.push({mode, revision});
    return pending.promise;
  }, () => busy.push(a.selectingPermission));
  doc.body.append(picker.button, picker.menu);
  const a = {}, b = {};
  picker.bind(undefined, a);
  assert(!picker.button.hidden);
  assert.equal(picker.button.dataset.permission, undefined);
  picker.menu.showPopover();
  assert(picker.menu.children.every(row => row.getAttribute("aria-checked") === "false"));
  picker.menu.children[2].click();
  const risk = doc.body.querySelector(".rsi-risk-dialog");
  picker.bind(undefined, b);
  assert(!risk.open);
  risk.close("confirm");
  assert.deepEqual(saves, []);
  picker.menu.showPopover();
  const oldChoice = picker.menu.children[0];
  picker.bind(undefined, a);
  assert(!picker.menu.matches(":popover-open"));

  picker.menu.showPopover();
  oldChoice.click();
  assert.deepEqual(saves, [], "a discarded menu cannot write to a new draft");
  assert(picker.menu.matches(":popover-open"));
  picker.menu.children[0].click();
  assert.deepEqual(saves, [{mode:"read-only", revision:null}]);
  assert(picker.button.disabled);
  const initial = {value:{sandbox:"workspace-write",approval:"ask"},revision:{kind:"draft",revision:0}};
  const session = {permission:{getSnapshot:() => initial},owner:{getSnapshot:() => true}};
  picker.bind(session, a);
  assert(a.selectingPermission, "the newly created draft is still waiting for its command");
  assert.equal(picker.button.dataset.permission, "workspace-write", "the projected policy remains visible");
  picker.bind(undefined, b);
  assert(!picker.button.disabled, "another composer can still choose a policy");
  picker.bind(session, a);
  assert(picker.button.disabled, "switching back must not race an earlier write");
  pending.resolve(true);
  await pending.promise;
  assert.deepEqual(busy, [true, false]);
  picker.bind(undefined);
  assert(picker.button.hidden);
  picker.dispose();
});

test("selection, search and label updates keep matching options and one selected check", () => {
  const {doc} = createFakeDoc();
  const models = ["x","y","a","b","c"].map(model => ({deployment:"lab", model}));
  let names = {};
  const picker = createSearchableModelPicker({doc, onSelect:() => {}});
  const show = index => picker.update(models, models[index], names);
  show(0);
  const rows = () => picker.listbox.querySelectorAll(".rsi-model-candidate");
  const [first, second] = rows();
  const checked = () => rows().filter(row => row.querySelector('[data-icon="check"]'));
  assert.deepEqual(checked(), [first]);
  assert.equal(second.querySelectorAll("span").length, 1, "an unchecked option only needs its label");
  show(1);
  picker.searchInput.value = "lab";
  picker.searchInput.dispatchEvent({type:"input"});
  assert.equal(rows()[0], first);
  assert.equal(rows()[1], second);
  assert.equal(first.getAttribute("aria-selected"), "false");
  assert.equal(second.getAttribute("aria-selected"), "true");
  names = {"lab / x":"Fast model"};
  show(1);
  assert.equal(first.title, "Fast model");
  assert.deepEqual(checked(), [second]);
  assert.equal(first.childElementCount, 1);
  assert.equal(rows()[0], first);
  assert.equal(rows()[1], second);
  picker.dispose();
});

test("the model list groups by first provider appearance and navigates in display order", () => {
  const {doc} = createFakeDoc();
  const picked = [];
  const picker = createSearchableModelPicker({doc, onSelect:ref => picked.push(ref)});
  const a = {deployment:"lab",model:"x"};
  const b = {deployment:"cloud",model:"x"};
  const c = {deployment:"lab",model:"y"};
  picker.update([a,b,c,{deployment:"lab",model:"z"},{deployment:"cloud",model:"z"}],a);
  const sections = () => [...picker.listbox.children].map(el => el.getAttribute("aria-label"));
  assert.deepEqual(sections(), ["lab","cloud"]);
  picker.searchInput.dispatchEvent({type:"keydown",key:"ArrowDown"});
  picker.searchInput.dispatchEvent({type:"keydown",key:"Enter"});
  assert.deepEqual(picked, [c]);
  picker.searchInput.value = "cloud";
  picker.searchInput.dispatchEvent({type:"input"});
  assert.deepEqual(sections(), ["cloud"]);
  picker.dispose();
});

test("model search follows the selected and navigated routes through catalog changes", () => {
  const {doc} = createFakeDoc();
  const picked = [];
  const picker = createSearchableModelPicker({doc, onSelect: model => picked.push(model)});
  const a = {deployment:"a", model:"a/b"};
  const b = {deployment:"a/a", model:"b"};
  const c = {deployment:"c", model:"b"};
  const extra = ["x","y","z"].map(model => ({deployment:"lab",model}));
  const update = models => picker.update([...models,...extra], {...b});
  const press = key => picker.searchInput.dispatchEvent({type:"keydown",key});
  const active = () => picker.searchInput.getAttribute("aria-activedescendant");
  update([a,b,c]);
  const retired = picker.listbox.querySelectorAll(".rsi-model-candidate")[1];
  assert.equal(active(), retired.id);
  press("ArrowDown");
  update([{...c},a,b]);
  assert.equal(active(), picker.listbox.querySelectorAll(".rsi-model-candidate")[0].id);
  press("Enter");
  assert.deepEqual(picked, [c]);
  update([a,b]);
  assert.equal(active(), picker.listbox.querySelectorAll(".rsi-model-candidate")[1].id);
  picker.searchInput.value = "missing";
  picker.searchInput.dispatchEvent({type:"input"});
  assert.equal(active(), null);
  assert(press("Enter").defaultPrevented);
  assert(!picker.searchInput.dispatchEvent({type:"keydown",key:"Enter",isComposing:true}).defaultPrevented);
  picker.searchInput.value = "";
  picker.searchInput.dispatchEvent({type:"input"});
  assert.equal(active(), picker.listbox.querySelectorAll(".rsi-model-candidate")[1].id);
  retired.click();
  const closed = picker.listbox.querySelectorAll(".rsi-model-candidate")[0];
  picker.close();
  closed.click();
  assert.deepEqual(picked, [c]);
  picker.dispose();
});

test("QuotePreview, searchable ModelSelection (0 RPCs), and PermissionPresets risk dialog", async () => {
  setLocale("en");
  const serialized = serializePromptWithQuotes(["Line 1\nLine 2", "Second quote"], "Explain this");
  assert.equal(serialized, "> Line 1\n> Line 2\n\n> Second quote\n\nExplain this");
  assert.equal(serializePromptWithQuotes(["A\r\nB"], " \n\n  body  \n"), "> A\n> B\n\n\n\nbody  \n");
  assert.equal(serializePromptWithQuotes(["A"], "  "), "> A");
  assert.deepEqual(splitLeadingBlockquotes(serialized), {
    quotes: ["Line 1\nLine 2", "Second quote"],
    body: "Explain this",
  });

  const { doc, win } = createFakeDoc();
  const stage = doc.createElement("div");
  const transcript = doc.createElement("section");
  const msgBody = doc.createElement("div");
  msgBody.dataset.textInteractionSource = "true";
  const textNode = doc.createTextNode("Important invariant");
  msgBody.append(textNode);
  transcript.append(msgBody);
  stage.append(transcript);
  doc.body.append(stage);

  let observed;
  win.MutationObserver = class {
    observe(node) { observed = node; }
    disconnect() { observed = undefined; }
  };
  const quoteInput = doc.createElement("textarea");
  const quotes = [];
  const qp = createQuotePreviewController({ doc, stage, scrollPort:stage, transcript, input: quoteInput, quotes });
  doc.body.append(qp.quoteStrip);
  let reads = 0;
  const range = {getClientRects: () => [{left:100, top:120, width:120, height:20, bottom:140, right:220}],
    commonAncestorContainer:textNode, startContainer:textNode, endContainer:textNode,
    startOffset:0, endOffset:textNode.data.length };
  const data = textNode.data;
  Object.defineProperty(textNode, "data", {get() { reads++; return data; }});
  win.getSelection = () => ({
    isCollapsed: false,
    rangeCount: 1,
    anchorNode: textNode,
    focusNode: textNode,
    toString: () => assert.fail("must preserve the selected markup"),
    getRangeAt: () => range,
    removeAllRanges() {},
  });
  transcript.dispatchEvent({ type: "pointerup" });
  assert.equal(qp.floatingAction.hidden, false);
  assert.equal(observed, transcript);
  assert.equal(reads, 0);
  qp.floatingAction.click();
  assert.equal(observed, undefined);
  assert.equal(reads, 1);
  assert.deepEqual(quotes, ["Important invariant"]);
  assert.equal(qp.quoteStrip.querySelectorAll("[data-quote-preview]").length, 1);
  const original = qp.quoteStrip.firstChild;
  qp.addQuote("other");
  qp.addQuote("Important invariant");
  qp.quoteStrip.lastChild.lastChild.click();
  assert.equal(qp.quoteStrip.firstChild, original);
  assert.deepEqual(quotes, ["Important invariant", "other"]);
  assert.equal(doc.activeElement, quoteInput);
  const stale = original.lastChild;
  for (let i = 0; i < 5; i++) qp.addQuote("additional");
  assert.equal(quotes.length, 7);
  const parked = ["independent"];
  qp.showQuotes(parked);
  stale.click();
  assert.deepEqual(parked, ["independent"]);
  qp.showQuotes(quotes);
  assert.equal(qp.quoteStrip.childElementCount, 7);
  qp.showQuotes([]);
  assert.equal(qp.quoteStrip.childElementCount, 0);
  assert(qp.quoteStrip.hidden);
  qp.dispose();

  assert.equal(filterModelCandidates([{ deployment: "ds", model: "deepseek-chat" }, { deployment: "oai", model: "gpt-5" }], "deep").length, 1);

  const picked = [];
  const picker = createSearchableModelPicker({ doc, onSelect: ref => picked.push(ref) });
  picker.update([], null);
  assert.equal(picker.container.hidden, true);
  assert.equal(picker.listbox.childElementCount, 0);
  picker.update([{ deployment: "ds", model: "deepseek-chat" }], null);
  assert.equal(picker.container.hidden, false);
  picker.listbox.querySelector(".rsi-model-candidate").click();
  assert.deepEqual(picked, [{ deployment: "ds", model: "deepseek-chat" }]);
  picker.dispose();

  // Two-level composer model menu: no scope selector, search only when > 4 models,
  // trailing checkmarks without capability badge pills, root -> model/effort/team drill & Escape back.
  {
    const menu = doc.createElement("div");
    let popoverOpen = false;
    menu.matches = sel => sel === ":popover-open" && popoverOpen;
    menu.hidePopover = () => { popoverOpen = false; };
    const trigger = doc.createElement("button");
    const effortPicked = [];
    const models4 = [
      { deployment: "deepseek", model: "deepseek-flash" },
      { deployment: "deepseek", model: "deepseek-v4-pro" },
    ];
    const models5 = [
      ...models4,
      { deployment: "openai", model: "gpt-5" },
      { deployment: "openai", model: "gpt-5-mini" },
      { deployment: "anthropic", model: "claude-sonnet" },
    ];
    const teamSave = [];
    let teamObs = {
      team: createStore({ value: { enabled: false, total: 0, completed: 0, tasks: [] }, revision: { kind: "draft", revision: 0 } }),
      owner: createStore(true),
      requestOwner() {},
    };
    let modelMenuCtrl;
    const team = createTeamMode(
      doc, trigger, menu, undefined, () => false,
      async (enabled, revision) => { teamSave.push({ enabled, revision }); return true; },
      (origin, title, pane, focusTarget) => modelMenuCtrl.openBuiltinPane(origin, title, pane, focusTarget),
    );
    modelMenuCtrl = createModelMenu({
      menu,
      trigger,
      configure() {},
      teamCell: team.element,
      reportFailure: () => {},
      chooseModel: (model, effort) => effortPicked.push({ model, effort }),
    });
    doc.body.append(trigger, menu);
    team.bind(teamObs);

    // No routable model selected -> opens directly to model list pane; <= 4 models hides search & badges.
    modelMenuCtrl.update({
      models: models4,
      route: undefined,
      routeLabel: "Choose model",
      effortProfile: undefined,
      effortValue: null,
      statusText: "",
      canConfigure: false,
    });
    popoverOpen = true;
    modelMenuCtrl.open();
    assert.equal(menu.dataset.pane, "model");
    assert.equal(menu.querySelector('[data-action="select-model-scope"]'), null, "no scope dropdown");
    assert.equal(menu.querySelector('[data-action="search-models"]'), null, "<= 4 models hides search");
    assert.equal(menu.querySelector(".rsi-model-badges"), null, "composer menu omits capability badge pills");

    // Selected routable model -> opens to compact root pane (Model, Effort, Agent Team).
    modelMenuCtrl.update({
      models: models5,
      route: models5[0],
      routeLabel: "deepseek-flash",
      effortProfile: { default: "high", supported: ["low", "medium", "high"] },
      effortValue: null,
      statusText: "",
      canConfigure: false,
    });
    modelMenuCtrl.open();
    assert.equal(menu.dataset.pane, "root");
    assert.equal(menu.querySelector('[data-action="choose-model"]').hidden, false);
    assert.equal(menu.querySelector('[data-action="select-effort"]').hidden, false);
    assert.equal(team.element.hidden, false);

    // Drill into Model pane (> 4 models shows search + trailing checkmark on selected row).
    menu.querySelector('[data-action="choose-model"]').click();
    assert.equal(menu.dataset.pane, "model");
    assert.ok(menu.querySelector('[data-action="search-models"]'), "> 4 models shows search");
    const activeCandidate = menu.querySelector('[aria-selected="true"]');
    assert.ok(activeCandidate?.querySelector('[data-icon="check"]'), "selected model has checkmark");
    // Escape returns to root pane and focuses the Model cell.
    menu.dispatchEvent({ type: "keydown", key: "Escape" });
    assert.equal(menu.dataset.pane, "root");
    assert.equal(doc.activeElement, menu.querySelector('[data-action="choose-model"]'));

    // Drill into Effort pane: default "high" is already in supported so no duplicate "Default" row.
    menu.querySelector('[data-action="select-effort"]').click();
    assert.equal(menu.dataset.pane, "effort");
    const effortButtons = [...menu.querySelectorAll('[data-effort]')];
    assert.deepEqual(effortButtons.map(b => b.dataset.effort), ["low", "medium", "high"]);
    assert.equal(effortButtons[2].getAttribute("aria-checked"), "true");
    // Picking the already-checked effort closes without mutating.
    effortButtons[2].click();
    assert.equal(popoverOpen, false);
    assert.deepEqual(effortPicked, []);
    // Picking a different effort commits and closes with selectionFocus on trigger.
    popoverOpen = true;
    modelMenuCtrl.open();
    menu.querySelector('[data-action="select-effort"]').click();
    menu.querySelector('[data-effort="low"]').click();
    assert.equal(popoverOpen, false);
    assert.equal(trigger.dataset.selectionFocus, "");
    assert.deepEqual(effortPicked, [{ model: models5[0], effort: "low" }]);

    // Drill into Team detail pane, Escape returns to root & focuses Team cell.
    popoverOpen = true;
    modelMenuCtrl.open();
    team.element.click();
    assert.equal(menu.dataset.pane, "detail");
    const teamSwitch = menu.querySelector('[data-action="toggle-agent-team"]');
    assert.ok(teamSwitch);
    const teamLabel = team.element.firstChild.firstChild;
    const mode = teamObs.team.getSnapshot().value;
    const latest = {kind:"draft", revision:1};
    teamObs.team.setState({value:mode, revision:latest});
    team.bind(teamObs);
    assert(team.element.firstChild.firstChild === teamLabel, "command revisions do not rewrite the Team label");
    teamSwitch.onchange();
    assert.deepEqual(teamSave, [{enabled:true, revision:latest}]);
    assert(teamSwitch.disabled);
    teamObs.team.setState({value:mode, revision:{kind:"draft", revision:2}});
    team.bind(teamObs);
    assert(!teamSwitch.disabled, "a new projection releases the pending switch");
    teamObs.owner.setState(false);
    team.bind(teamObs);
    assert(teamSwitch.disabled);
    teamObs.owner.setState(true);
    team.bind(teamObs);
    assert(!teamSwitch.disabled);
    menu.dispatchEvent({ type: "keydown", key: "Escape" });
    assert.equal(menu.dataset.pane, "root");
    assert.equal(doc.activeElement, team.element);

    teamObs.team.setState({value:{...mode, enabled:true}, revision:{kind:"draft", revision:3}});
    team.bind(teamObs);
    assert.equal(trigger.getAttribute("aria-description"), "Agent teamwork");
    try {
      await setLocale("zh-CN");
      team.render();
      assert.equal(trigger.getAttribute("aria-description"), "智能体协作");
      assert.equal(team.element.firstChild.textContent, "智能体协作");
    } finally {
      setLocale("en");
    }
    team.dispose();
    modelMenuCtrl.dispose();
  }

  const applied = [];
  const draft = {};
  const acknowledgement = Promise.withResolvers();
  const perms = permissionPicker(doc, (command, mode, revision) => {
    assert.equal(command, "rsi.permission.select");
    applied.push({mode, revision});
    return acknowledgement.promise;
  }, () => {});
  doc.body.append(perms.button, perms.menu);
  assert(perms.button.hidden);
  const revision = {kind:"draft",revision:3};
  let current = {value:{preset:null,sandbox:"workspace-write",approval:"ask"},revision};
  const session = {permission:{getSnapshot:() => current},owner:{getSnapshot:() => true}, requestOwner() {}};
  perms.bind({...session,owner:{getSnapshot:() => false}});
  assert(perms.button.disabled);
  assert.equal(perms.button.getAttribute("aria-haspopup"), null);
  assert.equal(perms.button.popoverTargetElement, null);
  perms.bind(session, draft);
  assert(!perms.button.disabled);
  assert.equal(perms.button.getAttribute("aria-haspopup"), "menu");
  assert.equal(perms.button.popoverTargetElement, perms.menu);
  const full = async () => {
    assert.equal(perms.menu.childElementCount, 0);
    perms.menu.showPopover();
    await Promise.resolve();
    perms.menu.children[2].click();
  };
  const dialog = () => doc.body.querySelector(".rsi-risk-dialog");
  await full();
  assert(dialog().open);
  assert.equal(applied.length, 0, "wait for explicit confirmation");
  dialog().close("cancel");
  assert.equal(applied.length, 0);
  await full();
  current = {...current,revision:{kind:"draft",revision:4}};
  perms.bind(session, draft);
  assert(!dialog(), "a new revision cancels an unconfirmed request");
  assert.equal(applied.length, 0);
  await full();
  const previous = dialog();
  perms.bind(undefined);
  previous.close("confirm");
  assert.equal(applied.length, 0, "a dismissed Session cannot apply a decision");
  perms.bind(session, draft);
  await full();
  const unchecked = dialog();
  assert(unchecked.querySelector('[data-action="confirm-full-access"]').disabled);
  unchecked.close("confirm");
  assert.equal(applied.length, 0, "an unchecked confirmation cannot raise permissions");
  await full();
  const checkbox = dialog().querySelector("input");
  checkbox.checked = true;
  checkbox.dispatchEvent({ type: "change" });
  assert(!dialog().querySelector('[data-action="confirm-full-access"]').disabled);
  dialog().close("confirm");
  assert.deepEqual(applied, [{mode:"danger-full-access",revision:current.revision}]);
  assert.equal(perms.button.dataset.permission,"workspace-write","no optimistic elevation");
  assert(perms.button.disabled);
  acknowledgement.resolve(true);
  await acknowledgement.promise;
  assert(!perms.button.disabled, "a delayed projection must not block the next command");
  assert.equal(perms.button.dataset.permission,"workspace-write","only a projection can elevate");
  perms.bind({permission:{getSnapshot:() => null},owner:session.owner});
  assert(perms.button.hidden);
  perms.dispose();
});

// =========================================================================
// 6. Native `<dialog closedby="any">` ImageLightbox & Safe Markdown Images/Tables
// =========================================================================

function appendStream(host, copy) {
  const render = streamMarkdown(host, copy);
  let previous = "", cursor;
  return text => {
    if (!cursor || !text.startsWith(previous)) cursor = {blockId:0};
    previous = text;
    render(text, cursor);
  };
}

test("code copy reports only the latest write and allows new streaming text", async ctx => {
  ctx.mock.timers.enable({ apis: ["setTimeout"] });
  setLocale("en");
  const { doc } = createFakeDoc();
  const host = doc.createElement("div");
  doc.body.append(host);
  const writes = [];
  const update = appendStream(host, text => {
    const write = Promise.withResolvers();
    writes.push({ text, ...write });
    return write.promise;
  });
  update("```js\none");
  const copy = host.querySelector("button");
  copy.focus();
  copy.click();
  copy.click();
  update("```js\none two");
  copy.click();
  assert.deepEqual(writes.map(w => w.text), ["one", "one two"]);
  assert.equal(copy.textContent, "Copy code");
  writes[1].reject(new Error("clipboard denied"));
  await Promise.resolve();
  assert.equal(copy.textContent, "Copy failed");
  writes[0].resolve();
  await Promise.resolve();
  assert.equal(copy.textContent, "Copy failed");
  copy.click();
  assert.equal(copy.textContent, "Copy code");
  writes[2].resolve();
  await Promise.resolve();
  assert.equal(copy.textContent, "Copied");
  ctx.mock.timers.tick(1000);
  assert.equal(copy.textContent, "Copy code");
  assert.equal(doc.activeElement, copy);
});

test("inline additions leave earlier tokens mounted and reparse unfinished markup", () => {
  const { doc } = createFakeDoc();
  const host = doc.createElement("div");
  const update = appendStream(host, () => {});
  for (const prefix of ["", "- ", "### "]) {
    let source = prefix + "[Guide](https://example.com)";
    update(source);
    const guide = host.querySelector("a");
    for (const part of [" more", " words ", "**in", " bold**", " [next](", "https://example.org)", "\r", "\n"]) {
      source += part;
      update(source);
      assert.equal(host.querySelector("a"), guide);
    }
    assert.equal(host.querySelectorAll("a").length, 2);
    assert.equal(host.querySelector("strong").textContent, "in bold");
  }
  update("**[temporary](https://example.com)");
  assert.ok(host.querySelector("a"));
  update("**[temporary](https://example.com)**");
  assert.equal(host.querySelector("strong").querySelector("a").textContent, "temporary");
  update("[![preview](/preview.png)");
  update("[![preview](/preview.png)](https://example.com)");
  assert.ok(host.querySelector("a").querySelector("img"));
  update("before!");
  update("before![icon](/icon.png)");
  assert.ok(host.querySelector("img"));
  update("replacement");
  assert.equal(host.textContent, "replacement");
});

test("appending bullets keeps completed list items and replaces only a partial row", () => {
  const { doc } = createFakeDoc();
  const host = doc.createElement("div");
  const update = appendStream(host, () => {});
  const start = "- **one**\r\n";
  update(start);
  const first = host.querySelector("li");
  for (const next of ["*", "* tw", "* two\n", "* two\n- three\n\nNext"]) {
    update(start + next);
    assert.equal(host.querySelector("li"), first);
  }
  assert.equal(host.querySelectorAll("ul").length, 3, "a change of bullet marker begins another GFM list");
  assert.deepEqual([...host.querySelectorAll("li")].map(item => item.textContent), ["one", "two", "three"]);
  update("- replacement");
  assert.equal(host.querySelectorAll("li").length, 1);
  assert.equal(host.querySelector("li").textContent, "replacement");
});

test("chat paragraphs preserve soft lines, blank separation and inert markup while streaming", () => {
  const { doc } = createFakeDoc();
  const host = doc.createElement("div");
  const source = "line one\r\nline two\n\nNew paragraph\n\n<div>[inert](https://example.com)</div>";
  const update = appendStream(host, () => {});
  update("line one\r\nli");
  const first = host.firstChild;
  update(source);
  assert.equal(host.firstChild,first);
  for (let i = 0; i < 2; i++) {
    const paragraphs = host.querySelectorAll("p");
    assert.equal(paragraphs.length,3);
    assert.equal(paragraphs[0].textContent, "line one\nline two");
    assert.equal(paragraphs[1].textContent, "New paragraph");
    assert.equal(paragraphs[2].textContent,"<div>[inert](https://example.com)</div>");
    assert.equal(host.querySelector("a"),null);
    renderSafeMarkdown(host,source);
  }
});

test("markdown images/wide-tables & native <dialog closedby=any> ImageLightbox (en & zh-CN)", () => {
  setLocale("en");
  assert.equal(sanitizeImageSrc("https://example.com/a.png"), "https://example.com/a.png");
  assert.equal(sanitizeImageSrc("data:image/png;base64,AAAA"), "data:image/png;base64,AAAA");
  assert.equal(sanitizeImageSrc("data:image/svg+xml;base64,AAAA"), null);
  assert.equal(sanitizeImageSrc("javascript:alert(1)"), null);

  const { doc } = createFakeDoc();
  const mdHost = doc.createElement("div");
  renderSafeMarkdown(
    mdHost,
    [
      "Standalone ![Chart](https://example.com/chart.png) and linked [![Badge](https://example.com/b.png)](https://example.com/)",
      "",
      "| A | B | C | D |",
      "| - | - | - | - |",
      "| 1 | 2 | 3 | 4 |",
    ].join("\n"),
  );
  const lightboxBtn = mdHost.querySelector('[data-action="open-lightbox"]');
  assert.ok(lightboxBtn, "standalone markdown image must render lightbox button");
  const standalone = lightboxBtn.querySelector("img");
  assert.equal(standalone.src, "https://example.com/chart.png");
  assert.equal(standalone.alt, "Chart");
  assert.equal(standalone.referrerPolicy, "no-referrer");
  assert.equal(mdHost.querySelectorAll('[data-action="open-lightbox"]').length, 1, "linked image must stay a link, not lightbox button");
  const link = mdHost.querySelector("a");
  const badge = link.querySelector("img");
  assert.equal(badge.referrerPolicy, "no-referrer");
  assert.equal(badge.decoding, "async");
  badge.dispatchEvent({ type: "error" });
  standalone.dispatchEvent({ type: "error" });
  assert.equal(mdHost.querySelector('[data-action="open-lightbox"]'), null);
  assert.equal(link.href, "https://example.com/");
  assert.equal(link.textContent, "Image unavailable · Badge");
  assert.equal(mdHost.querySelector(".rsi-md-image-alt").textContent, "Image unavailable · Chart");
  const wideTable = mdHost.querySelector(".rsi-md-table-wide");
  assert.ok(wideTable, "4-column table must carry rsi-md-table-wide class");

  const lb = createImageLightbox(doc);
  lb.open("https://example.com/chart.png", "Chart");
  const dialog = doc.body.querySelector(".rsi-image-lightbox");
  assert.equal(dialog.getAttribute("closedby"), "any");
  assert.equal(dialog.open, true);
  const zoomIn = dialog.querySelector('[data-action="lightbox-zoom-in"]');
  const zoomOut = dialog.querySelector('[data-action="lightbox-zoom-out"]');
  const reset = dialog.querySelector('[data-action="lightbox-zoom-reset"]');
  assert.equal(reset.textContent, "100%");
  zoomIn.click();
  assert.equal(reset.textContent, "125%");
  for (let n = 0; n < 12; n++) zoomIn.click();
  assert.equal(reset.textContent, "400%");
  assert(zoomIn.disabled);
  reset.click();
  for (let n = 0; n < 4; n++) zoomOut.click();
  assert.equal(reset.textContent, "25%");
  assert(zoomOut.disabled);

  const stage = dialog.querySelector(".rsi-lightbox-stage");
  stage.dispatchEvent({type:"wheel",deltaY:-100});
  assert.equal(reset.textContent, "50%");
  assert.match(reset.getAttribute("aria-label"), /50%/);
  for (const gesture of [{deltaY:0,deltaX:20},{deltaY:5,deltaX:30},{ctrlKey:true},{metaKey:true},{shiftKey:true}]) {
    const event = stage.dispatchEvent({type:"wheel", deltaY:-100, ...gesture});
    assert(!event.defaultPrevented);
  }
  assert.equal(reset.textContent, "50%");

  stage.scrollLeft = 0;
  stage.scrollWidth = 2 * stage.clientWidth;
  reset.click();
  zoomIn.click();
  stage.firstElementChild.dispatchEvent({type:"pointerdown",button:0,pointerId:3,clientX:50,clientY:30});
  assert(stage.classList.contains("is-panning"));
  stage.scrollWidth = stage.clientWidth;
  reset.click();
  assert(!stage.classList.contains("is-panning"));

  dialog.dispatchEvent({type:"pointerdown", target:stage.firstChild, button:0});
  dialog.dispatchEvent({type:"pointerup", target:stage});
  assert.equal(dialog.open, true, "a drag from the image keeps the viewer open");
  dialog.dispatchEvent({type:"pointerdown", target:dialog, button:0});
  dialog.dispatchEvent({type:"pointerup", target:dialog});
  assert.equal(dialog.open, false);

  setLocale("zh-CN");
  lb.refreshLabels();
  assert.equal(dialog.getAttribute("aria-label"), "图片预览");
  renderSafeMarkdown(mdHost, "![](/missing.png?code=private)");
  mdHost.querySelector("img").dispatchEvent({ type: "error" });
  assert.equal(mdHost.textContent, "图片无法加载");

  lb.open("/missing.png", "图表");
  const image = dialog.querySelector("img");
  assert.equal(image.referrerPolicy, "no-referrer");
  image.dispatchEvent({ type: "error" });
  assert.equal(zoomIn.hidden, true);
  assert.equal(dialog.querySelector(".rsi-lightbox-caption").textContent, "图片无法加载 · 图表");
  dialog.querySelector('[data-action="close-lightbox"]').click();
  lb.open("/chart.png", "图表");
  assert.equal(zoomIn.hidden, false);
  assert.equal(dialog.querySelector(".rsi-lightbox-caption").textContent, "图表");
  setLocale("en");
  lb.dispose();
});

test("invalid or missing context observations do not hide complete Session totals", async () => {
  for (const [used, window] of [[-1, 5], [1.5, 8], [1, 0], [0, null], [1, Number.MAX_SAFE_INTEGER + 1]]) {
    const tokens = {input_tokens:12, output_tokens:0};
    const controller = new WorkbenchController({
      onStatusChange() {},
      async call() {
        return {target:"selected",body:{complete:true, summary:{attempts:1, reported_attempts:1, tokens,
          last_context:{input_tokens:used, description:{profile:{context_window_tokens:window}}}}}};
      },
    });
    const metrics = await controller.readSessionMetrics("selected");
    assert.equal(metrics.context, undefined);
    assert.deepEqual(metrics.tokens, tokens);
  }
});

test("a childless activity reading carries only the parent's running state", async () => {
  const controller = new WorkbenchController({
    onStatusChange() {},
    async call(_path, {target}) {
      return {target, body: {session: {has_open_turn:true}, descendants: []}};
    },
  });
  assert.deepEqual(await controller.readSessionPanelDetails("selected"), {runningTurns: 1});
});

test("session telemetry reads the host's model usage, descendant activity and ready MCP tools", async () => {
  const calls = [];
  const signal = new AbortController().signal;
  const controller = new WorkbenchController({
    onStatusChange() {},
    async call(path, payload, receivedSignal) {
      calls.push(path);
      assert.equal(receivedSignal, signal);
      if (path.endsWith("/mcp-configuration/status/1/read")) {
        assert.deepEqual(payload, {});
        return {servers: [
          {ready: true, tools: [{selected: true}, {selected: false}]},
          {ready: false, tools: [{selected: true}]},
        ]};
      }
      assert.deepEqual(payload, {target: "selected", input: null});
      if (path.endsWith("/session/metrics/2/read")) return {target:payload.target,body: {complete:true, summary: {
        attempts: 1, reported_attempts:1, tokens: {input_tokens: 110, output_tokens: 12, reasoning_tokens: 4, cache_read_tokens: 92},
        last_context: {input_tokens: 110, description: {profile: {context_window_tokens: 8192}}},
      }}};
      assert.match(path, /\/session\/agent-subtree\/1\/read$/);
      const idle = {has_open_turn: false, has_active_activation: false, has_waking_message: false};
      return {target:payload.target,body: {session: {...idle, session_id: "selected", has_open_turn: true}, descendants: [
        {task_name: "Build", parent_session_id: "c", execution_owner:{kind:"one_shot"}, status: {...idle, session_id: "a", has_active_activation: true}},
        {task_name: "Review", parent_session_id: "selected", execution_owner:{kind:"turn_activation"}, status: {...idle, session_id: "b", has_waking_message: true}}, {task_name: "Idle", parent_session_id: "selected", status: {...idle, session_id: "c"}},
      ]}};
    },
  });
  assert.deepEqual(await controller.readSessionMetrics("selected", signal), {
    sessionId: "selected", attempts: 1,
    tokens: {input_tokens:110, output_tokens:12, reasoning_tokens:4, cache_read_tokens:92}, context: {used:110, window:8192},
  });
  assert.equal(calls.length, 1);
  calls.length = 0;
  assert.deepEqual(await controller.readSessionPanelDetails("selected", signal), {
    runningTurns: 1,
    subagents: {byParent: new Map([
      ["c", [{sessionId: "a", taskName: "Build", status: "running", parentId:"c", continuable:false}]],
      ["selected", [{sessionId: "b", taskName: "Review", status: "waiting", parentId:"selected", continuable:true},
        {sessionId: "c", taskName: "Idle", status: "idle", parentId:"selected", continuable:false}]],
    ]), activeCount: 2},
  });
  assert.equal(calls.length, 1);
  assert.deepEqual(await controller.readMcpSummary(signal), {total:2, ready:1, tools:1});
  assert.equal(calls.length, 2);
  assert.ok(calls.every(path => !path.includes("/metrics/")));
});

test("workspace labels retain distinct SSH registrations at the same named endpoint", async () => {
  const candidate = (target, name, host, allowed = true) => ({
    candidate: {target, name, endpoint: {user:"dev", host, port:22}},
    connected:true, permissions:{use_target:allowed},
  });
  const targets = [
    candidate("one", "Build", "box.test"), candidate("two", "Build", "peer.test"),
    candidate("three", "Build", "box.test"), candidate("four", "Build", "box.test"),
    candidate("five", "Docs", "box.test"), candidate("six", "Docs", "box.test", false),
  ];
  const controller = new WorkbenchController({onStatusChange(){}, call:async () => ({targets})});
  const workspaces = targets.slice(0, 5).map(({candidate:{target}}) => ({
    id:target, name:"App", path:"/work", location:{kind:"ssh", target},
  }));
  controller.store.setState(s => ({...s, workspaces}));
  const choices = await controller.sshDirectoryTargets();
  const expected = [
    "Build · dev@box.test:22 · one", "Build · dev@peer.test:22",
    "Build · dev@box.test:22 · three", "Build · dev@box.test:22 · four", "Docs",
  ];
  assert.deepEqual([...choices.values()].map(choice => choice.name), expected);
  const labels = workspaceLabels(controller.store.getSnapshot().workspaces);
  assert.deepEqual([...labels.values()].map(label => label.detail), expected);
});

test("workspace labels distinguish peers before filtering and preserve roots, hosts and separators", () => {
  const local = (path, name = "Docs") => ({id:path,path,name,location:{kind:"local"}});
  const list = [
    local("/projects/one/guides/docs"), local("/projects/two/guides/docs"), local("/"),
    local("D:\\site\\docs"), local("E:\\site\\docs"), local("Z:\\"),
    local("/other", "Notes"),
    {...local("/projects/one/guides/docs"), id:"remote", location:{kind:"ssh",target:"builder"}},
  ];
  const labels = workspaceLabels(list);
  assert.deepEqual([...labels.values()].map(row => row.name), [
    "Docs · one/guides/docs", "Docs · two/guides/docs", "Docs · /",
    "Docs · D:\\site\\docs", "Docs · E:\\site\\docs", "Docs · Z:\\", "Notes", "Docs · builder",
  ]);
  assert.equal(labels.get("remote").path, "builder:/projects/one/guides/docs");
  const named = workspaceLabels([{ ...list.at(-1), sshName: "Remote build" }]).get("remote");
  assert.equal(named.name, "Docs · Remote build");
  assert.equal(named.path, "builder:/projects/one/guides/docs");
  assert.equal(workspaceLabels([list[0]]).get(list[0].id).name, "Docs");
  const tail = "/x".repeat(8000);
  const deep = workspaceLabels([local("/one" + tail), local("/two" + tail)]);
  assert.equal(deep.get("/two" + tail).detail, "two" + tail);
});

test("plain runs in streamed and settled Markdown preserve GFM tokens and link scope", async () => {
  const {lexMarkdown} = await loadMarkdownGrammar();
  for (const source of [
    "Notes: ordinary prose.\n\n# Status: done\n\n- First item\n- Second item",
    "www.example.org HTTPS://example.org/register ftp://example.org/path a@example.org",
    "Read [a note][id], [a](https://example.org) and <https://example.org>.\n\n[id]: /docs",
    "Start <code>literal\n\nAnother line\n\nEnd</code> &amp; a\\*b  \nnext",
    "**strong**, _emphasis_, ~~gone~~ and `code`.",
    "标题：内容。\n\n请**「检查」**它，~~完成~~ [更多][id]。\n\n[id]: /docs",
    "[id] in a later document remains unresolved.",
  ]) {
    const grammar = /[^\x00-\x7f]/.test(source) ? new Marked(markedCjkFriendly()) : new Marked();
    const expected = grammar.lexer(source);
    for (const streaming of [true, false]) assert.deepEqual(lexMarkdown(source, streaming), expected);
  }
});

test("only strong asterisks extend emphasis across CJK punctuation", async () => {
  const {lexMarkdown} = await loadMarkdownGrammar();
  const source = "请**「检查」**它，**提醒：**继续。*提醒！*继续 _好_人 *普通*内容";
  for (const streaming of [true, false]) {
    const [paragraph] = lexMarkdown(source, streaming);
    assert.deepEqual(paragraph.tokens.filter(token => token.type !== "text").map(token => token.raw),
      ["**「检查」**", "**提醒：**", "*普通*"]);
  }
});

test("single tildes keep numeric ranges intact across streaming, settlement and file preview", async () => {
  const {parseMarkdownFile} = await loadMarkdownGrammar();
  const cold = await import("../src/plugins/markdown.ts?range");
  for (const ranges of ["10~20 or 30~40", "约 10~20 分钟，或 30~40 分钟"]) {
    assert(!cold.needsSettledMarkdown(ranges));
    const source = ranges + " ~~old~~ ~literal~";
    assert(cold.needsSettledMarkdown(source));
    const {doc} = createFakeDoc();
    const live = doc.createElement("div");
    const settled = doc.createElement("div");
    const append = appendStream(live);
    append(ranges + " ~");
    assert.equal(live.textContent, ranges + " ~");
    append(source);
    renderSafeMarkdown(settled, source);
    for (const body of [live, settled]) {
      assert.equal(body.textContent, ranges + " old ~literal~");
      assert.deepEqual(body.querySelectorAll("del").map(node => node.textContent), ["old"]);
    }
    const [paragraph] = parseMarkdownFile(source).tokens;
    assert.deepEqual(paragraph.tokens.filter(token => token.type === "del").map(token => token.text), ["old"]);
  }
});

test("streamed text keeps its selected node as entities and emphasis complete", async () => {
  await loadMarkdownGrammar();
  const {doc} = createFakeDoc();
  const host = doc.createElement("div");
  const update = appendStream(host);
  update("Ready");
  const paragraph = host.firstChild;
  const text = paragraph.firstChild;
  assert.equal(text.nodeType, 3);
  update("Ready &amp; waiting **now");
  assert.equal(text.textContent, "Ready & waiting **now");
  update("Ready &amp; waiting **now** <b>yes</b>");
  assert.equal(host.firstChild, paragraph);
  assert.equal(paragraph.firstChild, text);
  assert.equal(paragraph.textContent, "Ready & waiting now <b>yes</b>");
  assert.equal(paragraph.querySelector("b"), null);
  assert.equal(paragraph.querySelector("strong").textContent, "now");
});

test("GFM nested structure, CJK punctuation, escapes and literal HTML stay safe", () => {
  const {doc} = createFakeDoc();
  const host = doc.createElement("div");
  renderSafeMarkdown(host, [
    "请**「检查」**它 &amp; ~~obsolete~~ <https://example.org>.",
    "", "> 3. [x] _Nested_", ">    - child", "",
    "[read][doc]", "", "[doc]: https://example.com/docs", "",
    "<script>alert(1)</script>", "", "[bad](javascript:alert%280%29)",
  ].join("\n"));
  assert.equal(host.querySelector("strong").textContent, "「检查」");
  assert.equal(host.querySelector("del").textContent, "obsolete");
  assert.equal(host.querySelector("blockquote").querySelector("input").disabled, true);
  assert.equal(host.querySelector("ol").getAttribute("start"), "3");
  assert.equal(host.querySelector("em").textContent, "Nested");
  assert.equal(host.querySelector("ul").textContent, "child");
  assert.equal(host.querySelector("script"), null);
  assert.match(host.textContent, /& obsolete/);
  assert.deepEqual(host.querySelectorAll("a").map(a => a.href), ["https://example.org", "https://example.com/docs"]);
});

test("tight Markdown lists keep inline content and nested updates directly in each item", () => {
  const {doc} = createFakeDoc();
  const host = doc.createElement("div");
  const update = appendStream(host);
  const lead = "3. See [docs](https://example.org) &amp; ";
  update(lead);
  const item = host.querySelector("li");
  const text = item.firstChild;
  const link = item.querySelector("a");
  assert.equal(text.nodeType, 3);
  assert(link.parentElement === item);
  const nested = lead + "**中文**\n   - [x] Done";
  update(nested);
  assert(item.firstChild === text && item.querySelector("a") === link);
  assert(item.querySelector("strong").parentElement === item);
  const child = item.querySelector("li");
  assert(child.firstChild.disabled && child.firstChild.checked);
  assert.equal(child.childNodes[1].nodeType, 3);
  renderSafeMarkdown(host, nested + "\n\nMore", undefined, undefined, "settle");
  assert(item.firstChild === text && item.querySelector("a") === link);
  assert.equal(item.textContent, "See docs & 中文Done");
  update("- first\n\n- next");
  assert.deepEqual(host.querySelectorAll("p").map(p => p.textContent), ["first", "next"]);
});

test("loose Markdown lists preserve earlier task text, links and nested lists", () => {
  const {doc} = createFakeDoc();
  const host = doc.createElement("div");
  const update = appendStream(host);
  const start = "- [x] First [docs](https://example.org)\n  - child\n- second";
  update(start);
  const item = host.querySelector("li");
  const box = item.firstChild;
  const text = item.childNodes[1];
  const link = item.querySelector("a");
  const nested = item.querySelector("ul");
  const loose = start + "\n\n- third";
  let selectionReads = 0;
  doc.getSelection = () => { selectionReads++; return null; };
  update(loose);
  assert(selectionReads <= 1, "reading selection between moves can force a layout for every row");
  assert.deepEqual(host.querySelectorAll("p").map(p => p.textContent), ["First docs", "second", "third"]);
  const paragraph = item.firstChild;
  assert(paragraph.firstChild === box && box.checked && paragraph.childNodes[1] === text && link.parentElement === paragraph);
  assert(item.lastChild === nested);
  selectionReads = 0;
  renderSafeMarkdown(host, loose, undefined, undefined, "settle");
  assert.equal(selectionReads, 0);
  assert(paragraph.childNodes[1] === text && item.querySelector("a") === link && item.lastChild === nested);
  renderSafeMarkdown(host, start, undefined, undefined, "settle");
  assert(item.firstChild === box && item.childNodes[1] === text);
  assert(item.querySelector("a") === link && item.lastChild === nested);
  assert(!host.firstChild.hasAttribute("data-loose"));
  renderSafeMarkdown(host, start.replace("[x]", "[ ]"), undefined, undefined, "settle");
  assert.equal(item.firstChild.checked, false);
});

test("only a complete HTTP address makes an inline code span a link", () => {
  const {doc} = createFakeDoc();
  const host = doc.createElement("div");
  const local = "http://127.0.0.1:3201/a";
  const remote = "https://example.com/search?q=a%20b&amp;x=1#section";
  const source = [
    "`" + local + "`", "`" + remote + "`", "`curl " + local + "`", "`" + local + " --help`",
    "`  " + local + "  `", "`javascript:alert(1)`", "`mailto:example@example.org`", "`https://`",
    "[`" + local + "`](https://example.org/guide)", "```txt\n" + local + "\n```",
  ].join("\n\n");
  appendStream(host)(source);
  const [first, second, outer] = host.querySelectorAll("a");
  assert.deepEqual(host.querySelectorAll("a").map(a => a.href), [local, remote, "https://example.org/guide"]);
  assert.equal(outer.querySelector("code").textContent, local);
  for (const a of [first, second]) {
    assert.equal(a.parentElement.tagName, "CODE");
    assert.equal(a.textContent, a.href);
    assert.equal(a.target, "_blank");
    assert.equal(a.rel, "noopener noreferrer");
  }
  renderSafeMarkdown(host, source, undefined, undefined, "settle");
  assert(host.querySelector("a") === first && host.querySelectorAll("a")[1] === second);
});

test("settling Markdown links retains label text and refreshes changed destinations", () => {
  const {doc} = createFakeDoc();
  const host = doc.createElement("div");
  const source = '[**Docs**](https://example.org "Guide")';
  const settle = value => renderSafeMarkdown(host, value, undefined, undefined, "settle");
  renderSafeMarkdown(host, source);
  const link = host.querySelector("a");
  const text = link.firstChild.firstChild;
  settle(source + "\n\n[Other][2]\n\n[2]: https://example.invalid/");
  assert(link === host.querySelector("a") && link.firstChild.firstChild === text);
  assert.equal(link.title, "Guide");
  settle('[**Docs**](https://example.org "Manual")');
  assert.equal(link.title, "Manual");
  settle("[Docs](mailto:test@example.org)");
  assert.equal(host.querySelector("a").href, "mailto:test@example.org");
  settle("[Docs](javascript:alert%280%29)");
  assert.equal(host.querySelector("a"), null);
});

test("plain prose appends only the suffix until a split marker needs the grammar", () => {
  const {doc} = createFakeDoc();
  for (const prefix of ["", "# Intro\r\n\n", "```js\nlet a = 1;\n```\n\n"]) {
    const host = doc.createElement("div");
    const append = appendStream(host);
    const update = text => append(prefix + text);
    update("Find");
    const text = host.lastChild.firstChild;
    const appended = [];
    text.appendData = delta => appended.push(delta);
    Object.defineProperty(text, "data", {get:() => assert.fail("reread the displayed prefix")});
    update("Find 中文");
    update("Find 中文 www");
    assert.deepEqual(appended, [" 中文", " www"]);
    update("See www");
    update("See www.example.com");
    assert.equal(host.querySelector("a").href, "http://www.example.com");
    update("https:/");
    update("https://example.com");
    assert.equal(host.querySelector("a").href, "https://example.com");
    update("12345");
    update("12345. A list");
    assert.equal(host.querySelector("ol").getAttribute("start"), "12345");
  }
});

test("unchanged streaming prose needs no new nodes when reasoning settles", () => {
  const {doc} = createFakeDoc();
  const host = doc.createElement("div");
  const update = streamMarkdown(host);
  const text = "A finding\n\nFollow-up.";
  update(text, {blockId: 1}, true);
  const first = host.firstChild;
  update(text, undefined, false);
  assert(first === host.firstChild);
});

test("link definitions leave completed paragraphs mounted and resolve across blocks at settlement", () => {
  const {doc} = createFakeDoc();
  const host = doc.createElement("div");
  const update = appendStream(host);
  const lead = "[Inline](https://example.com/)\n\n[Read][doc]\n\nNotes\n\n";
  update(lead);
  const first = host.firstChild;
  const definition = "[doc]: https://example.com/first\n\n";
  const text = lead + definition + "[doc]: https://example.com/ignored\n\nA\n\nB\n\nC";
  update(text);
  update(text + " end");
  assert(first === host.firstChild, "definitions must not restart the reply");
  assert.deepEqual(host.querySelectorAll("p").slice(2).map(p => p.textContent), ["Notes", "A", "B", "C end"]);
  assert(needsSettledMarkdown(text));
  renderSafeMarkdown(host, text + " end", undefined, undefined, "settle");
  assert.deepEqual(host.querySelectorAll("a").map(node => node.href),
    ["https://example.com/", "https://example.com/first"]);
  assert.deepEqual(host.querySelectorAll("p").slice(2).map(p => p.textContent), ["Notes", "A", "B", "C end"]);
});

test("the first Markdown load preserves the selected text through appends and parsing", async () => {
  const {doc} = createFakeDoc();
  const cold = await import("../src/plugins/markdown.ts?selected-prefix");
  const host = doc.createElement("div");
  const stream = cold.streamMarkdown(host);
  const cursor = {blockId: 0};
  stream("Read this", cursor);
  const selected = host.firstChild.firstChild;
  stream("Read this **report", cursor);
  assert(host.firstChild.firstChild === selected);
  const source = "Read this **report**\n\nSecond paragraph &amp; details";
  stream(source, cursor);
  assert(host.firstChild.firstChild === selected);
  assert.equal(selected.data, source);
  await cold.loadMarkdownGrammar();
  assert(host.firstChild.firstChild === selected);
  assert.equal(selected.data, "Read this ");
  assert.equal(host.querySelector("strong").textContent, "report");
  stream(source + " continued.", cursor);
  assert.deepEqual(host.querySelectorAll("p").map(p => p.textContent),
    ["Read this report", "Second paragraph & details continued."]);
});

test("the first Markdown load honors replacement, settlement and the latest streaming text", async () => {
  const {doc} = createFakeDoc();
  const cold = await import("../src/plugins/markdown.ts?first-reply");
  const live = doc.createElement("div");
  const stream = cold.streamMarkdown(live);
  stream("**First");
  stream("**Latest**");
  const settled = doc.createElement("div");
  const text = "Note[^x]\n\n[^x]: Complete";
  cold.streamMarkdown(settled)(text);
  cold.renderSafeMarkdown(settled, text);
  const retired = doc.createElement("div");
  cold.streamMarkdown(retired)("**Old message**");
  cold.renderSafeMarkdown(retired, "New message");
  assert.equal(live.textContent, "**Latest**");
  await cold.loadMarkdownGrammar();
  assert.equal(live.querySelector("strong").textContent, "Latest");
  assert.equal(retired.textContent, "New message");
  assert.match(settled.querySelector(".rsi-footnotes").textContent, /Complete/);
});

test("a settled grammar pass reuses the same code and retires a replaced block", () => {
  const {doc} = createFakeDoc();
  const body = doc.createElement("div");
  const source = "```sh\necho $HOME\n```";
  const note = "\n\nA reference[^a]\n\n[^a]: Done";
  appendStream(body)(source);
  const pre = body.querySelector("pre");
  const settle = text => renderSafeMarkdown(body, text, undefined, undefined, "settle");
  settle(source + note);
  assert(pre && body.querySelector("pre") === pre);
  assert.match(body.querySelector(".rsi-footnotes").textContent, /Done/);
  settle(source.replace("sh", "js"));
  assert(body.querySelector("pre") !== pre);
  assert.equal(body.querySelector(".rsi-footnotes"), null);
  settle(source.replace("echo $HOME", "pwd"));
  assert.equal(body.querySelector("pre").textContent, "pwd");
  assert(!needsSettledMarkdown(source));
  assert(needsSettledMarkdown("   ``` math\nx+1\n   ```"));
  assert(needsSettledMarkdown("An equation $x+1$."));
});

test("Markdown footnotes respect first use and keep literal references out of the note list", () => {
  const {doc} = createFakeDoc();
  const host = doc.createElement("div");
  renderSafeMarkdown(host, [
    "First[^b], [^A], again[^B], [^unknown] and `[^c]`.",
    "", "[^a]: Text in **bold**", "[^B]: Read", "    the file", "[^c]: Unused",
    "", "```", "[^A]", "```",
  ].join("\n"));
  const list = host.querySelector(".rsi-footnotes");
  assert.deepEqual(list.querySelectorAll("li").map(li=>li.textContent),["Read\nthe file ↩ ↩2","Text in bold ↩"]);
  assert.match(host.querySelector("p").textContent,/First1, 2, again1, \[\^unknown\]/);
  assert.equal(host.querySelector("pre").textContent,"[^A]");
});

test("workspace file links resolve only within the selected root and preserve source line numbers", () => {
  const {doc} = createFakeDoc();
  const host = doc.createElement("div");
  const opened = [];
  renderSafeMarkdown(host, [
    "[read](./docs/a%20b.md#L11)", "[edit](/work/src/app.rs:3:5)", "[external](/workspace/outside.md)",
    "[parent](../private.txt)", "[scheme](data:text/html,hi)", "[escaped](%2e%2e/outside)",
  ].join(" "), undefined, {root:"/work", open:(...args) => opened.push(args)});
  assert.equal(host.querySelector("a"), null);
  for (const link of host.querySelectorAll("button")) link.onclick();
  assert.deepEqual(opened, [["docs/a b.md",11],["src/app.rs",3]]);
});

test("only the task item's own marker becomes a checkbox", () => {
  const {doc} = createFakeDoc();
  for (const gap of ["\n", "\n\n"]) {
    const host = doc.createElement("div");
    const source = "- [x] first\n  > [x] literal" + gap + "- [ ] later";
    renderSafeMarkdown(host, source);
    assert.deepEqual(host.querySelectorAll("input").map(item => item.checked), [true, false]);
    assert.equal(host.querySelector("blockquote").textContent, "[x] literal");
    assert.equal(host.textContent, "first[x] literallater");
  }
});

test("a hard break consumes directly appended spaces and keeps the text node", () => {
  const {doc} = createFakeDoc();
  const host = doc.createElement("div");
  const stream = appendStream(host);
  const start = "# Intro\n\nNotes\n\nFirst";
  stream(start);
  const first = host.lastChild.firstChild;
  stream(start + "  ");
  stream(start + "  \nSecond");
  assert.equal(host.lastChild.firstChild, first);
  assert.equal(first.data, "First");
  assert.equal(host.lastChild.querySelectorAll("br").length, 1);
});

test("a setext underline can complete a heading over a provisional list and table", () => {
  const {doc} = createFakeDoc();
  const host = doc.createElement("div");
  const stream = appendStream(host);
  const start = "First\r\n+\r\n| - | - |\r\n";
  stream(start);
  stream(start + "---\nNext");
  assert.equal(host.querySelector("h3")?.textContent, "First\n+\n| - | - |");
  assert.equal(host.lastChild.textContent, "Next");
});

test("fence closure matches the opener and ignores trailing tabs across chunks", () => {
  const {doc} = createFakeDoc();
  for (const marker of ["~~~", "```"]) {
    const start = marker + "ts\nvalue\n";
    const mixed = marker + (marker === "~~~" ? "`" : "~");
    const host = doc.createElement("div");
    const stream = appendStream(host);
    stream(start);
    const code = host.querySelector("code");
    const body = start + mixed + "\n\n";
    stream(body);
    stream(body + marker.slice(0, 2));
    const final = body + marker + "\t\n\nAfter";
    stream(final);
    assert(code === host.querySelector("code"));
    const fresh = doc.createElement("div");
    renderSafeMarkdown(fresh, final);
    for (const target of [host, fresh]) {
      assert.equal(target.querySelector("code").textContent, "value\n" + mixed + "\n");
      assert.equal(target.lastChild.textContent, "After");
    }
  }
});

test("streaming fences retain the parser's indentation, quotation and list boundaries", () => {
  const {doc} = createFakeDoc();
  for (const [start, more] of [
    ["  ```ts\n  a", "bc\n  def"],
    ["> ```ts\n> a", "bc\n> def"],
    ["- ```ts\n  a", "bc\n  def"],
    ["> ```ts\n> a", "bc\n\nAfter"],
    ["- ```ts\n  a", "bc\n\nAfter"],
    ["> ```ts\n> a\n\nAfter", " remains prose"],
    ["~~~js\nabc\n~~~``\n", "\nAfter"],
  ]) {
    const host = doc.createElement("div");
    const fresh = doc.createElement("div");
    const stream = appendStream(host);
    stream(start);
    const code = host.querySelector("code");
    stream(start + more);
    renderSafeMarkdown(fresh, start + more);
    assert.equal(code.textContent, fresh.querySelector("code").textContent);
    assert.equal(host.textContent, fresh.textContent);
    assert(code === host.querySelector("code"));
  }
});

test("inline backticks and tildes extend a streaming fence without reading its prefix", () => {
  const {doc} = createFakeDoc();
  const host = doc.createElement("div");
  const stream = appendStream(host);
  const start = "# Preview\n\n```js\nconst path = ";
  stream(start);
  const code = host.querySelector("code").firstChild;
  const appended = [];
  code.appendData = delta => appended.push(delta);
  Object.defineProperty(code, "data", {get: () => assert.fail("read the whole program")});
  stream(start + "`~/file`");
  stream(start + "`~/file`\nconsole.log(`path: ${path}`)");
  assert.deepEqual(appended, ["`~/file`", "\nconsole.log(`path: ${path}`)"]);
});

test("GFM stream treats an invalid closing fence as code and leaves incomplete math alone", () => {
  const {doc} = createFakeDoc();
  const host = doc.createElement("div");
  const stream = appendStream(host);
  const start = "```diff\n+added\n-removed\n";
  stream(start);
  stream(start + "```ignored\nmore\n```");
  assert.equal(host.querySelector("code").textContent, "+added\n-removed\n```ignored\nmore");
  stream("**$unfinished and `$code$`");
  assert.equal(host.querySelector(".rsi-math"), null);
});

test("large nested programs expand in order, independently at each depth", () => {
  const tool = (id, parent, ordinal) => ({id, effectId:id, role:"tool", toolName:"read",
    turnId:"one", text:"", ...(parent && {subcall:{parent_effect_id:parent, ordinal}})});
  const nested = Array.from({length:48}, (_, i) => tool("child-" + i, "inner", i)).reverse();
  const turns = assembleConversationTurns([...nested, tool("inner", "outer", 1), tool("outer")]);
  const policy = {viewMode:"detailed", collapseTiming:"next-input", foldedReplies:"all"};
  const state = new Map();
  const rows = () => projectFoldedChatItems(turns, policy, state).filter(item => item.kind !== "turn-tail");
  const outer = rows()[0];
  state.set(outer.key, true);
  const inner = rows()[2];
  assert.equal(inner.count, 48);
  assert.equal(inner.depth, 1);
  state.set(inner.key, true);
  const more = rows().at(-1);
  assert.equal(more.count, 28);
  assert.equal(more.limit, 20);
  assert.equal(rows()[4].nested, 2);
  assert.equal(rows()[4].key, "child-0");
  state.set(more.key, 40);
  assert.equal(rows().at(-1).count, 8);
  state.set(more.key, 80);
  assert.equal(rows().at(-1).key, "child-47");
});

test("compaction, output limits and written plans survive collapsing work", () => {
  const entries = [
    {id:"prompt", role:"system", notice:{kind:"system_prompt"}},
    {id:"plan", role:"tool", toolName:"plan_write", factSeq:2, toolResult:{value:{document:{title:"Next",body:"## Ready"}}}},
    {id:"auto", role:"system", notice:{kind:"compaction",summary_seq:3}},
    {id:"reply", role:"assistant", text:"partial"},
    {id:"end", role:"system", notice:{kind:"max_tokens"}},
  ].map(entry => ({text:"", turnId:"one", ...entry}));
  entries.push({id:"manual",role:"system",text:"",notice:{kind:"compact_command"}});
  const turns = assembleConversationTurns(entries);
  const rows = projectFoldedChatItems(turns, {viewMode:"compact", collapseTiming:"immediate", foldedReplies:"final"}, new Map());
  assert.deepEqual(rows.filter(row=>row.kind==="entry").map(row=>row.key), ["auto","reply","end","manual"]);
  assert.equal(rows.find(row=>row.kind==="turn-tail").tail.plan.seq, 2);
  assert.equal(turns.at(-1).turnId, undefined);
  assert.deepEqual(turns.map(turn => turn.ordinal), [1,1]);
});

test("usage and action labels follow Session turn numbers through paging and manual compaction", () => {
  const turns = assembleConversationTurns([
    {id:"reply",role:"assistant",turnId:"one",text:"before"},
    {id:"manual",role:"system",text:"",notice:{kind:"compact_command"}},
    {id:"after",role:"assistant",turnId:"two",text:"after"},
  ]);
  const project = earlierTurns => projectFoldedChatItems(turns,
    {viewMode:"standard", collapseTiming:"immediate", foldedReplies:"final"}, new Map(),
    {earlierTurns, turnUsage:() => ({input_tokens:4,output_tokens:5})});
  const numbers = earlierTurns => project(earlierTurns).filter(row => row.tail)
    .map(row => [row.turnNumber,row.tail.sessionNumber]);
  assert.deepEqual(numbers(7),[[1,8],[3,9]]);
  assert.deepEqual(numbers(5),[[1,6],[3,7]]);
});

test("file mentions use committed effects from the closing turn, with no ambiguous shortcuts", async () => {
  const {fileMentions} = await import("../src/features/conversation/presented-files.ts");
  const tool = (toolName,value,isError=false) => ({role:"tool",toolName,toolResult:{value},isError});
  const rows = [
    tool("write",{path:"/work/a/index.ts",bytes_written:1}),
    tool("edit",{path:"/work/a/index.ts",replacements:1}),
    tool("write",{path:"../outside.txt",bytes_written:1}),
    tool("edit",{path:"ignored.txt",replacements:0}),
    tool("write",{path:"error.txt",bytes_written:1},true),
    {role:"assistant",text:"See `index.ts` and `a/index.ts`"},
    tool("apply_patch",{effects:[
      {kind:"delete",path:"gone.txt"},{kind:"add",path:"kept.txt"},{kind:"mkdir",path:"temp"}
    ]},true),
  ].map((entry,i)=>({turnId:"one", id:"test"+i, text:"",...entry}));
  const folded = projectFoldedChatItems(assembleConversationTurns(rows),{viewMode:"verbose",collapseTiming:"immediate"},new Map());
  const closing = folded.find(row=>row.entry?.role==="assistant").closing;
  assert.equal(folded.at(-1).tail,closing);
  assert.deepEqual([...closing.edits], [["/work/a/index.ts","edited"],["../outside.txt","written"],["gone.txt","deleted"],["kept.txt","created"]]);
  const mentions = fileMentions([{path:Buffer.from("b/index.ts").toString("hex")}],closing.edits,"/work");
  assert.equal(mentions.get("index.ts"),null);
  assert.equal(mentions.get("kept.txt"),"kept.txt");
  assert.equal(mentions.get("/work/a/index.ts"),"a/index.ts");
  for (const path of ["outside.txt","../outside.txt","ignored.txt","gone.txt","error.txt"]) assert(!mentions.has(path));
});

test("the panel retains chosen order and places a new contribution after its registered predecessor", () => {
  const registered = ["activity","tasks","build/run","build/check","logs/details"];
  assert.deepEqual(sectionOrder([],registered),registered);
  assert.deepEqual(sectionOrder(["build/run","tasks","activity","logs/details"],registered),
    ["build/run","build/check","tasks","activity","logs/details"]);
  assert.deepEqual(sectionOrder(["tasks","tasks","missing","activity"],registered),
    ["tasks","build/run","build/check","logs/details","activity"]);
});

test("a frame can skip intermediate deltas without rebuilding a frozen Markdown prefix", () => {
  const {doc} = createFakeDoc();
  const host = doc.createElement("div");
  const decoder = new ModelLiveDecoder();
  const emit = (revision, text) => decoder.push({
    session_id:"s", turn_id:"t", effect_id:"e", purpose:"conversation",
    status:{state:"streaming"}, revision, index:0, count:1, offset:revision - 1,
    events:revision, after_seq:revision === 1 ? 0 : undefined,
    encoded_bytes:5000 + revision * 100,
    records:[{k:"text", i:0, t0:revision, s:[text]}],
  });
  const update = streamMarkdown(host);
  const first = emit(1, "# Title\n\nFirst\n\nSecond\n\nThird");
  update(first.content.text, first.textCursor);
  const title = host.firstChild;
  emit(2, " with");
  const latest = emit(3, " more");
  update(latest.content.text, latest.textCursor);
  assert(title && host.firstChild === title, "the heading is retained across batched growth");
  const fresh = doc.createElement("div");
  renderSafeMarkdown(fresh, latest.content.text);
  assert.equal(host.textContent, fresh.textContent);
});

test("only contiguous appends can retain the frozen Markdown prefix", () => {
  const {doc} = createFakeDoc();
  const host = doc.createElement("div");
  const update = streamMarkdown(host);
  const start = "# Title\n\nFirst\n\nSecond\n\nThird";
  const cursor = {blockId:1};
  update(start,cursor);
  const title = host.firstChild;
  let text = start;
  for (const part of [" grows", " more"]) {
    text += part;
    update(text,cursor);
    assert(host.firstChild === title);
  }
  // Same block number after a reset and a new tail both replace the prefix.
  const next = {blockId:2};
  for (const [change, value] of [[{blockId:1}, text + "!"], [next, text + "!!"],
    [next, start], [next, start.replace("Title", "Other")]]) {
    const first = host.firstChild;
    text = value;
    update(text,change);
    assert(host.firstChild !== first);
    const fresh = doc.createElement("div");
    renderSafeMarkdown(fresh,text);
    assert.equal(host.textContent,fresh.textContent);
  }
  const before = host.firstChild;
  update(text);
  assert.equal(host.firstChild,before);
  update(text + " settled");
  assert.notEqual(host.firstChild,before);
  update("# Corrected");
  assert.equal(host.textContent,"Corrected");
});

test("composer permission control follows Host defaultPermission live when unset and respects explicit selection", () => {
  setLocale("zh-CN");
  const {doc} = createFakeDoc();
  const control = permissionPicker(doc, async () => true, () => {});
  const draft = { text: "", attachments: [], references: [] };
  control.bind(undefined, draft, "workspace-write");
  assert.equal(control.button.dataset.permission, "workspace-write");
  assert.match(control.button.textContent, /工作区可写/);
  control.bind(undefined, draft, "danger-full-access");
  assert.equal(control.button.dataset.permission, "danger-full-access");
  assert.match(control.button.textContent, /完全访问/);
  const explicitSession = {
    permission: { getSnapshot: () => ({ value: { sandbox: "read-only", approval: "ask", rules: [] } }) },
    owner: { getSnapshot: () => true },
    requestOwner() {},
  };
  control.bind(explicitSession, draft, "danger-full-access");
  assert.equal(control.button.dataset.permission, "read-only");
  assert.match(control.button.textContent, /只读/);
});

test("question disclosures use recorded order, mask replies and never need the intent reader", () => {
  setLocale("en");
  const {doc} = createFakeDoc();
  const toolMeta = toolIntentMeta("ask_user", {questions: [
    {prompt:"Which channel?",options:["Canary","Stable"]}, {prompt:"Why?"}
  ]});
  assert.deepEqual(toolMeta, {prompts:["Which channel?","Why?"]});
  assert.equal(toolIntentMeta("ask_user", {questions:[{prompt:"first"}, {}]}), undefined);
  assert.deepEqual(toolIntentMeta("ask_user", {questions:[{prompt:"界".repeat(180)}]}),
    {prompts:["界".repeat(169)+"…"]});
  const base = {id:"ask", role:"tool", toolName:"ask_user", intentSeq:4, effectId:"ask", text:"", toolMeta};
  const show = (fields) => {
    const view = createToolDisclosure(doc, {...base, ...fields}, {view:{recordedFact:assert.fail}});
    view.element.open = true;
    view.setMounted(true);
    return view;
  };
  const waiting = show({toolPhase:"running"});
  assert.match(waiting.element.querySelector("summary").textContent, /Ask question.*Waiting for reply/);
  assert.doesNotMatch(waiting.element.textContent, /Running|ask_user/);
  assert.match(waiting.element.textContent, /Which channel\?.*Why\?/);
  const reply = "Use https://ann:private-value@example.org/\n<iframe>";
  const answered = show({toolResult:{value:{answers:["Stable",reply]}}});
  assert.equal(answered.element.querySelector("summary").textContent,"Your reply");
  assert.deepEqual([...answered.element.querySelectorAll("dt")].map(el=>el.textContent), toolMeta.prompts);
  assert.equal(answered.element.querySelector("dd").textContent,"Stable");
  assert.doesNotMatch(answered.element.textContent,/private-value/);
  assert.equal(answered.element.querySelector("iframe"), null);
  assert(answered.element.querySelector(".rsi-mask-toggle"));
  const missing = show({toolResult:{value:{answers:["Yes"]}}});
  assert.doesNotMatch(missing.element.textContent,/Which channel/);
  assert.match(missing.element.textContent,/Answer 1.*Yes/);
  for (const entry of [
    {isError:true,toolResult:{value:{answers:["Yes"]},content:[{type:"text",text:"Failed to answer"}]}},
    {toolResult:{value:{answers:[null]},content:[{type:"text",text:"Failed to answer"}]}}
  ]) assert.match(show(entry).element.textContent,/Failed to answer/);
});

test("agent disclosures render the seven control results without treating old receipts as live state", () => {
  setLocale("en");
  const {doc} = createFakeDoc();
  const opened = [];
  const open = (id, label) => opened.push([id, label]);

  // 1. subagent: { session_id, message_id, path } — no hardcoded Running badge on settled history.
  const spawn = createToolDisclosure(doc, {
    id: "tool-1",
    role: "tool",
    toolName: "subagent",
    toolMeta: { taskName: "worker-alpha", message: "Inspect the repository" },
    toolResult: { value: { session_id: "child-1", message_id: "msg-1", path: [1] } },
    text: "",
  }, {onOpenSubagent:open});
  assert.match(spawn.element.querySelector("summary").textContent, /Create subagent.*worker-alpha/);
  spawn.element.open = true;
  spawn.setMounted(true);
  assert.equal(spawn.element.querySelector(".rsi-tool-details-badge"), null, "settled subagent must not pin a Running badge");
  assert.match(spawn.element.textContent, /msg-1/);
  const openBtn = spawn.element.querySelector('[data-action="open-subagent-sidebar"]');
  assert.ok(openBtn);
  openBtn.onclick();
  assert.deepEqual(opened, [["child-1", "worker-alpha"]]);

  // 2. The caller's inbox owns the wait result.
  const wait = createToolDisclosure(doc, {
    id: "tool-2",
    role: "tool",
    toolName: "wait_agent",
    toolResult: { value: { timedOut: false } },
    text: "",
  });
  assert.match(wait.element.querySelector("summary").textContent, /Input ready/);

  // 3. list_agents: { agents: [{ session_id, parent_session_id, task_name, path, state: "running"|"ready"|"idle" }] }
  const list = createToolDisclosure(doc, {
    id: "tool-3",
    role: "tool",
    toolName: "list_agents",
    toolResult: {
      value: {
        self: "root",
        agents: [
          { session_id: "root", parent_session_id: null, task_name: null, path: [], state: "running" },
          { session_id: "child-run", parent_session_id: "root", task_name: "runner", path: [1], state: "running" },
          { session_id: "child-rdy", parent_session_id: "root", task_name: "queued-worker", path: [2], state: "ready" },
          { session_id: "child-idl", parent_session_id: "root", task_name: "done-worker", path: [3], state: "idle" },
        ],
      },
    },
    text: "",
  }, {onOpenSubagent:open});
  list.element.open = true;
  list.setMounted(true);
  const badges = list.element.querySelectorAll(".rsi-tool-details-badge");
  assert.deepEqual(badges.map(b => [b.textContent, b.dataset.tone ?? "neutral"]), [
    ["Running", "info"],
    ["Running", "info"],
    ["Ready", "warning"],
    ["Inactive", "neutral"],
  ]);

  // 4. send_message: { message_id, state: "pending" | "claimed" | "discarded" }
  for (const [state, label, tone] of [
    ["pending", "Queued", "info"],
    ["claimed", "Delivered", "success"],
    ["discarded", "Discarded", "error"],
  ]) {
    const sent = createToolDisclosure(doc, {
      id: `tool-send-${state}`,
      role: "tool",
      toolName: "send_message",
      toolMeta: { target: "child-1", message: "hello" },
      toolResult: { value: { message_id: `m-${state}`, state } },
      text: "",
    }, {onOpenSubagent:open});
    sent.element.open = true;
    sent.setMounted(true);
    const heading = sent.element.querySelector(".rsi-tool-details-text");
    const badge = sent.element.querySelector(".rsi-tool-details-badge");
    assert.equal(heading.textContent, "Send message");
    assert.equal(badge.textContent, label);
    assert.equal(badge.dataset.tone, tone);
  }

  // 5. interrupt_agent: { accepted: bool, already_terminal: bool }
  const interrupted = createToolDisclosure(doc, {
    id: "tool-int-1",
    role: "tool",
    toolName: "interrupt_agent",
    toolMeta: { target: "child-1" },
    toolResult: { value: { accepted: true, already_terminal: false } },
    text: "",
  }, {onOpenSubagent:open});
  interrupted.element.open = true;
  interrupted.setMounted(true);
  assert.equal(interrupted.element.querySelector(".rsi-tool-details-badge").textContent, "Interrupt requested");

  const terminal = createToolDisclosure(doc, {
    id: "tool-int-2",
    role: "tool",
    toolName: "interrupt_agent",
    toolMeta: { target: "child-1" },
    toolResult: { value: { accepted: false, already_terminal: true } },
    text: "",
  });
  terminal.element.open = true;
  terminal.setMounted(true);
  assert.equal(terminal.element.querySelector(".rsi-tool-details-badge").textContent, "Already finished");

  const models = createToolDisclosure(doc, {
    id: "tool-models", role:"tool", text:"", toolName:"list_subagent_models",
    toolResult:{value:{models:[{deployment:"test",model:"chat"}],has_more:false}},
  });
  models.element.open = true;
  models.setMounted(true);
  assert.match(models.element.textContent, /test \/ chat/);
  const fork = createToolDisclosure(doc, {
    id:"tool-fork", role:"tool", text:"", toolName:"subagent_fork",
    toolResult:{value:{session_id:"child-2", message_id:"msg-2",path:[2]}},
  });
  assert.match(fork.element.querySelector("summary").textContent, /Fork subagent/);
});
