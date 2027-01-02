import { decodeTerminalInput } from "./terminal-input.mjs";
import test from "node:test";
import { MuxCallError } from "../src/kernel/mux-client.ts";
import { localFileTarget, workspacePathText, workspacePathHex } from "../src/features/files/file-path.ts";
import assert from "node:assert/strict";

import {
  Vt100Screen,
  createTerminalViewport,
} from "../src/features/terminal/vt100.ts";
import {
  OPEN_IN_APP_CHOICE_KEY,
  OPEN_TARGETS_API,
  createLocalLauncher,
} from "../src/features/open-in-app/open-in-app.ts";
import {
  DIRECTORY_PICKER_API,
  SESSION_API,
  WorkbenchController,
} from "../src/models/session-store.ts";

class MockText {
  constructor(data) {
    this.nodeType = 3;
    this.nodeValue = String(data);
    this.parentNode = null;
  }
  get textContent() { return this.nodeValue; }
  set textContent(v) { this.nodeValue = String(v); }
}

class MockFragment {
  constructor() {
    this.nodeType = 11;
    this.childNodes = [];
  }
  appendChild(node) {
    this.childNodes.push(node);
    return node;
  }
}

class MockElement {
  constructor(tag, doc) {
    this.nodeType = 1;
    this.tagName = tag.toUpperCase();
    this.ownerDocument = doc;
    this.parentNode = null;
    this.childNodes = [];
    this.className = "";
    this.hidden = false;
    this.dataset = {};
    this.attrs = new Map();
    this.listeners = new Map();
    this.styleAssigned = false;
    const self = this;
    this.style = new Proxy({
      setProperty(name) {
        self.styleAssigned = true;
        assert.equal(self.className,"rsi-open-in-menu");
        assert.match(name,/^--menu-[xy]$/);
      },
    }, {
      set(_t, prop, value) {
        self.styleAssigned = true;
        throw new Error(`CSP violation: inline style.${String(prop)} = ${String(value)}`);
      },
    });
  }
  get firstChild() { return this.childNodes[0] ?? null; }
  get textContent() {
    return this.childNodes.map(c => c.textContent ?? "").join("");
  }
  set textContent(val) {
    const text = String(val);
    this.childNodes = text.length > 0 ? [new MockText(text)] : [];
  }
  appendChild(node) {
    if (node instanceof MockFragment) {
      for (const child of node.childNodes) this.appendChild(child);
      node.childNodes = [];
      return node;
    }
    node.parentNode = this;
    this.childNodes.push(node);
    return node;
  }
  append(...nodes) {
    for (const node of nodes) {
      this.appendChild(typeof node === "string" ? new MockText(node) : node);
    }
  }
  replaceChildren(...nodes) {
    for (const child of this.childNodes) child.parentNode = null;
    this.childNodes = [];
    this.append(...nodes);
  }
  replaceWith(node) {
    if (!this.parentNode) return;
    const siblings = this.parentNode.childNodes;
    siblings[siblings.indexOf(this)] = node;
    node.parentNode = this.parentNode;
    this.parentNode = null;
  }
  remove() {
    if (!this.parentNode) return;
    const idx = this.parentNode.childNodes.indexOf(this);
    if (idx >= 0) this.parentNode.childNodes.splice(idx, 1);
    this.parentNode = null;
  }
  setAttribute(name, value) {
    if (name === "style") {
      this.styleAssigned = true;
      throw new Error(`CSP violation: setAttribute("style", ${value})`);
    }
    this.attrs.set(name, String(value));
  }
  getAttribute(name) {
    return this.attrs.has(name) ? this.attrs.get(name) : null;
  }
  removeAttribute(name) {
    this.attrs.delete(name);
  }
  addEventListener(type, fn) {
    const list = this.listeners.get(type) ?? [];
    list.push(fn);
    this.listeners.set(type, list);
  }
  removeEventListener(type, fn) {
    const list = this.listeners.get(type);
    if (!list) return;
    const idx = list.indexOf(fn);
    if (idx >= 0) list.splice(idx, 1);
  }
  click() {
    const ev = { target: this, stopPropagation() {}, preventDefault() {} };
    for (const fn of this.listeners.get("click") ?? []) fn(ev);
  }
  contains(target) {
    let cur = target;
    while (cur) {
      if (cur === this) return true;
      cur = cur.parentNode;
    }
    return false;
  }
  showPopover() { assert(this.parentNode && this.popover === "manual"); }
  getBoundingClientRect() { return { width: 640, height: 432, top: 0, left: 0, right: 640, bottom: 432 }; }
  focus() {
    if (this.ownerDocument?.body.contains(this)) this.ownerDocument.activeElement = this;
  }
  walkElements(out = []) {
    for (const child of this.childNodes) {
      if (child instanceof MockElement) {
        out.push(child);
        child.walkElements(out);
      }
    }
    return out;
  }
  find(pred) {
    return this.walkElements().find(pred) ?? null;
  }
}

function createMockDocument() {
  const docListeners = new Map();
  const doc = {
    defaultView: Object.assign(new EventTarget(),{innerHeight: 720}),
    createElement(tag) { return new MockElement(tag, doc); },
    createElementNS(_ns, tag) { return new MockElement(tag, doc); },
    createDocumentFragment() { return new MockFragment(); },
    createTextNode(text) { return new MockText(text); },
    addEventListener(type, fn) {
      const list = docListeners.get(type) ?? [];
      list.push(fn);
      docListeners.set(type, list);
    },
    removeEventListener(type, fn) {
      const list = docListeners.get(type);
      if (!list) return;
      const idx = list.indexOf(fn);
      if (idx >= 0) list.splice(idx, 1);
    },
  };
  doc.body = new MockElement("body", doc);
  doc.activeElement = doc.body;
  return doc;
}

test("VT100 reports the cursor at the query, across chunks, with no private or string replies", () => {
  const screen = new Vt100Screen(80, 24);
  const write = text => screen.writeBytes(new TextEncoder().encode(text));
  assert.equal(write("界\x1b[6"), "");
  assert.equal(write("n\x1b[23;80HA\x1b[6n\r\n"), "\x1b[1;3R\x1b[23;80R");
  assert.equal(write("\x1b[?6n\x1b[6;7n\x1b[6 n\x1b]1;\x1b[6n\x07"), "");
  for (const tag of ["]", "P", "_", "^", "X"]) {
    assert.equal(write("\x1b" + tag + "x".repeat(9000) + "\x1b[6n\x1b"), "");
    assert.equal(write("\\\x1b[6n"), "\x1b[24;1R");
    assert.equal(write("\x1b" + tag + "ignore\x18\x1b[6n"), "\x1b[24;1R");
  }
});

test("PTY substitutes and literal replacement characters each occupy one cell", () => {
  const screen = new Vt100Screen(12, 3);
  const input = new TextEncoder().encode("ok◊◊a�");
  for (const byte of input) screen.writeBytes(Uint8Array.of(byte));
  assert.equal(screen.readRowText(0), "ok◊◊a�");
  assert.equal(screen.cursorCol, 6);
  screen.writeText("\r\nok🚀!");
  assert.equal(screen.cursorCol, 5);
});

test("unwritten cells stay blank across cursor movement, alternate screens and reflow", () => {
  const screen = new Vt100Screen(10, 3);
  const doc = createMockDocument();
  const rows = Array.from({length:3}, () => doc.createElement("div"));
  assert.deepEqual(screen.readScreenLines(), ["", "", ""]);
  screen.writeText("\x1b[1;4H\u0301界\u0301\r\n\x1b[3GZ\r\n\x1b[5G");
  const primary = ["   界\u0301", "  Z", ""];
  assert.deepEqual(screen.readScreenLines(), primary);
  screen.projectToDom(doc, rows);
  assert.deepEqual(rows.map(row => row.textContent), [primary[0], primary[1], "     "]);
  screen.writeText("\x1b[?1049h\x1b[3G!\x1b[?1049l");
  assert.deepEqual(screen.readScreenLines(), primary);
  screen.writeText("\x1b[?1049h");
  assert.deepEqual(screen.readScreenLines(), ["", "", ""]);
  screen.writeText("\x1b[?1049l");
  screen.resize(4, 3);
  screen.resize(12, 3);
  assert.deepEqual(screen.readScreenLines(), primary);
  assert.equal(screen.readTranscript(), "   界\u0301\n  Z");
});

test("shrinking the primary terminal keeps recent output and input, restoring height reveals retained rows", () => {
  const screen = new Vt100Screen(16, 4);
  screen.writeText("a\r\nb\r\nc\r\nd\r\n$ ");
  screen.resize(16, 2);
  assert.deepEqual(screen.readScreenLines(), ["d", "$"]);
  screen.writeText("echo");
  assert.equal(screen.readTranscript(), "a\nb\nc\nd\n$ echo");
  screen.resize(16, 5);
  assert.deepEqual(screen.readScreenLines(), ["a", "b", "c", "d", "$ echo"]);
  screen.writeText(" ok");
  assert.equal(screen.readRowText(4), "$ echo ok");
});

test("a split reflows completed output at cell boundaries, preserving hard breaks, wide marks and the prompt", () => {
  const screen = new Vt100Screen(10, 4);
  screen.writeText("\x1b[31mabc界\u0301def\x1b[0m\r\n1234\r\n56\r\n$ ");
  screen.resize(4, 4);
  assert.equal(screen.readTranscript(), "abc\n界\u0301de\nf\n1234\n56\n$");
  screen.resize(10, 4);
  assert.deepEqual(screen.readScreenLines(), ["abc界\u0301def", "1234", "56", "$"]);
  const doc = createMockDocument();
  const rows = Array.from({ length: 4 }, () => doc.createElement("div"));
  screen.projectToDom(doc, rows);
  assert.match(rows[0].firstChild.className, /rsi-term-ink-1/);
  screen.writeText("ok");
  assert.equal(screen.readRowText(3), "$ ok");
});

test("only automatic wraps join, including padded CJK and multi-chunk ASCII", () => {
  const screen = new Vt100Screen(4, 5);
  screen.writeText("ABCD");
  screen.writeText("FG\r\nABC界\u0301X\r\n$ ");
  screen.resize(10, 5);
  assert.deepEqual(screen.readScreenLines(), ["ABCDFG", "ABC界\u0301X", "$", "", ""]);
  screen.writeText("\r\nbar\r\n>");
  screen.resize(2, 2);
  screen.resize(10, 5);
  assert.deepEqual(screen.readScreenLines(), ["ABCDFG", "ABC界\u0301X", "$", "bar", ">"]);
});

test("a bounded ring discards oldest overflow and keeps the user's scroll anchor on resize", () => {
  const screen = new Vt100Screen(10, 3, 2);
  screen.writeText("old\r\n1234567890\r\nabcdefghi\r\n$ ");
  screen.scrollHistory(1);
  screen.resize(3, 2);
  assert.equal(screen.historyOffset, 2);
  assert.equal(screen.readTranscript(), "abc\ndef\nghi\n$");
  screen.resize(10, 4);
  assert.equal(screen.historyOffset, 0);
  assert.deepEqual(screen.readScreenLines(), ["abcdefghi", "$", "", ""]);
});

test("resizing history above an addressed cursor leaves the visible rows in place", () => {
  const screen = new Vt100Screen(8, 3);
  screen.writeText("12345678\r\nX\r\nY\r\nZ\x1b[1;2H");
  screen.resize(2, 4);
  screen.writeText("!");
  assert.deepEqual(screen.readScreenLines(), ["X!", "Y", "Z", ""]);
});

test("alternate grid clips without history and restores the primary prompt after resize", () => {
  const screen = new Vt100Screen(10, 4);
  screen.writeText("old\r\n12345678\r\nwork\r\n$ \x1b[?1049h12345678\r\nabcd");
  screen.resize(4, 2);
  assert.equal(screen.readTranscript(), "1234\nabcd");
  screen.writeText("\x1b[?1049lgo");
  assert.equal(screen.readTranscript(), "old\n1234\n5678\nwork\n$ go");
  screen.resize(10, 4);
  assert.deepEqual(screen.readScreenLines(), ["old", "12345678", "work", "$ go"]);
});

test("VT100 clears the whole annotated wide glyph on overwrite or clipping", () => {
  const screen = new Vt100Screen(8, 2);
  screen.writeText("\x1b[31m界\u0301\r\x1b[1CX");
  assert.equal(screen.readRowText(0), " X");
  const doc = createMockDocument();
  const rows = [doc.createElement("div"), doc.createElement("div")];
  screen.projectToDom(doc, rows);
  assert.equal(rows[0].textContent.trimEnd(), " X");

  screen.writeText("\r\nA\u0301界\u0301B\u0301");
  screen.resize(2, 2);
  screen.resize(8, 2);
  assert.equal(screen.readRowText(1), "A\u0301");
});

test("VT100 character edits move combining marks with their cells and clear split wide characters", () => {
  const screen = new Vt100Screen(6, 2);
  screen.writeText("A\u0301B\u0301界\u0301C\u0301\r\x1b[C\x1b[@");
  assert.equal(screen.readRowText(0), "A\u0301 B\u0301界\u0301C\u0301");
  screen.writeText("\x1b[3P");
  assert.equal(screen.readRowText(0), "A\u0301 C\u0301");
  screen.writeText("\r\nA界\u0301Z\r\x1b[2C\x1b[@");
  assert.equal(screen.readRowText(1), "A   Z");

  screen.writeText("\r\x1b[2Kabcd界\u0301\r\x1b[P");
  assert.equal(screen.readRowText(1), "bcd界\u0301");
  screen.writeText("\x1b[4CX");
  assert.equal(screen.readRowText(1), "bcd X");
});

test("VT100 region scroll and resize preserve marked lines in the screen and history ring", () => {
  const screen = new Vt100Screen(6, 4, 2);
  screen.writeText("H\u0301\r\nA\u0301\r\nB\u0301\r\nC\u0301\r\nD\u0301");
  screen.writeText("\x1b[2;4r\x1b[S");
  assert.deepEqual(screen.readScreenLines(), ["A\u0301", "C\u0301", "D\u0301", ""]);
  screen.writeText("\x1b[T\x1b[4;1HY");
  screen.resize(8, 4);
  assert.equal(screen.readTranscript(), "H\u0301\nA\u0301\n\nC\u0301\nY");
  screen.writeText("\x1b[?1049hO\u0301\x1b[?1049l");
  assert.equal(screen.readTranscript(), "H\u0301\nA\u0301\n\nC\u0301\nY");
});

test("Vt100Screen preserves exact screen lines across 1-byte and 8 KiB chunk boundaries for UTF-8, CJK wrap, CSI, SGR, alt-screen, and >8 KiB OSC discard", () => {
  const encoder = new TextEncoder();
  const payload =
    "\x1b[2J\x1b[H" +
    "\x1b[1;32mheader:\x1b[0m \x1b[38;5;208m中文测试\x1b[0m\r\n" +
    // Trigger exact double-width CJK wrap at column 79 (width 2 cannot fit at col 79 -> wraps to col 0).
    "A".repeat(79) + "界" + "end\r\n" +
    // Oversized OSC > 8 KiB must be bounded and discarded cleanly without corrupting subsequent text.
    "\x1b]0;" + "X".repeat(9000) + "\x07" +
    // Split UTF-8 4-byte emoji + CSI cursor movement + erase line.
    "emoji: 🚀 ok!\r\n" +
    // Enter alt screen, paint, exit alt screen: primary content stays intact.
    "\x1b[?1049h\x1b[HALT-ONLY\x1b[?1049l" +
    "tail-line: 你好世界\r\n" +
    // Pad payload past 16 KiB so 8 KiB splits cross multi-byte CJK and CSI tokens.
    "log-line ".repeat(1000) + "\x1b[31m红\x1b[0m\r\n" +
    "\x1b[24;1HFINAL_SENTINEL_界";
  const raw = encoder.encode(payload);
  assert.ok(raw.length > 16 * 1024);

  const whole = new Vt100Screen(80, 24);
  whole.writeBytes(raw);

  const chunked8k = new Vt100Screen(80, 24);
  for (let off = 0; off < raw.length; off += 8192) {
    chunked8k.writeBytes(raw.subarray(off, Math.min(raw.length, off + 8192)));
  }

  const chunked1b = new Vt100Screen(80, 24);
  for (let off = 0; off < raw.length; off++) {
    chunked1b.writeBytes(raw.subarray(off, off + 1));
  }

  assert.deepEqual(chunked8k.readScreenLines(), whole.readScreenLines());
  assert.deepEqual(chunked1b.readScreenLines(), whole.readScreenLines());
  assert.equal(whole.altScreenActive, false);
  assert.equal(whole.readRowText(23), "FINAL_SENTINEL_界");
  assert.ok(!whole.readVisibleText().includes("ALT-ONLY"));
});

const terminalLabels = { label: "Terminal", inputHint: "Shift+Tab" };

test("Terminal text pastes send one Enter per line break, including bracketed paste", () => {
  const writes = [];
  const view = createTerminalViewport({
    doc:createMockDocument(), ...terminalLabels, onInput: bytes => writes.push(new TextDecoder().decode(bytes)),
  });
  const screen = new Vt100Screen();
  view.setScreen(screen, false);
  const text = "甲\r\n\r\n乙\n丙\r丁";
  view.paste(text);
  screen.writeText("\x1b[?2004h");
  const root = view.element.find(el => el.className === "rsi-terminal-view");
  root.listeners.get("paste")[0]({ clipboardData:{getData:() => text}, preventDefault() {} });
  view.setScreen(screen, true);
  view.paste(text);
  assert.deepEqual(writes, ["甲\r\r乙\r丙\r丁", "\x1b[200~甲\r\r乙\r丙\r丁\x1b[201~"]);
  view.dispose();
});

test("Terminal IME shows only active preedit and commits once to its original screen", () => {
  const writes = [];
  const view = createTerminalViewport({
    doc:createMockDocument(), ...terminalLabels, onInput: bytes => writes.push(new TextDecoder().decode(bytes)),
  });
  const root = view.element.find(el => el.className === "rsi-terminal-view");
  const input = root.find(el => el.className === "rsi-term-ime");
  const compose = (phase, data) => root.listeners.get("composition" + phase)[0]({target:input,data});
  view.setScreen(new Vt100Screen(80,24), false);
  compose("start","");
  input.value = "你";
  input.oninput({isComposing:true});
  assert.equal(root.dataset.preedit,"");
  compose("end","");
  assert.equal(root.dataset.preedit,undefined);
  assert.equal(input.value,"");
  assert.deepEqual(writes,[]);
  compose("start","");
  compose("end","你好");
  input.oninput({isComposing:false});
  compose("start","");
  view.setScreen(new Vt100Screen(80,24), false);
  compose("end","旧");
  assert.deepEqual(writes,["你好"]);
  view.dispose();
});

test("Terminal focus traversal sends no bytes and active input keeps completion and interrupt", () => {
  const doc = createMockDocument();
  const writes = [];
  let searches = 0;
  const viewport = createTerminalViewport({
    doc, ...terminalLabels, onInput: data => writes.push(...data), onFind: () => searches++,
  });
  const screen = new Vt100Screen(80, 24);
  const root = viewport.element.find(el => el.className === "rsi-terminal-view");
  const key = (key, flags = {}) => {
    let handled = false;
    root.listeners.get("keydown")[0]({key, ...flags, preventDefault() { handled = true; }});
    return handled;
  };
  viewport.setScreen(screen, false);
  assert.equal(key("Tab"), false);
  assert.equal(key("Tab", {shiftKey:true}), false);
  const input = root.find(el => el.className === "rsi-term-ime");
  assert.equal(input.getAttribute("aria-description"), terminalLabels.inputHint);
  assert.deepEqual([root.tabIndex, input.tabIndex], [-1, 0]);
  assert.equal(key("x", {defaultPrevented:true}), false);
  assert.equal(key("f", {ctrlKey:true, isComposing:true}), false);
  assert.equal(key("PageUp", {shiftKey:true, keyCode:229}), false);
  assert.equal(key("f", {ctrlKey:true, altKey:true}), false);
  assert.equal(searches, 0);
  assert.equal(key("f", {ctrlKey:true}), true);
  assert.equal(searches, 1);
  assert.equal(key("C", {ctrlKey:true, shiftKey:true}), false);
  assert.equal(key("V", {ctrlKey:true, shiftKey:true}), false);
  assert.equal(key("v", {ctrlKey:true}), false);
  doc.getSelection = () => ({type:"Range"});
  assert.equal(key("c", {ctrlKey:true}), false);
  delete doc.getSelection;
  assert.equal(key("c", {metaKey:true}), false);
  assert.equal(key("i", {ctrlKey:true}), true);
  assert.equal(key("c", {ctrlKey:true}), true);
  assert.equal(key("Tab"), true);
  assert.equal(key("Tab", {shiftKey:true}), false);
  assert.equal(key("Tab", {ctrlKey:true}), false);
  root.listeners.get("blur")[0]();
  assert.equal(key("Tab"), false);
  root.click();
  assert.equal(key("Tab"), true);
  viewport.setScreen(screen, true);
  assert.equal(input.getAttribute("aria-description"), null);
  assert.deepEqual([root.tabIndex, input.tabIndex], [0, -1]);
  assert.equal(key("Tab"), false);
  assert.equal(key("x"), false);
  viewport.setScreen(screen, false);
  assert.equal(key("Tab"), false);
  assert.equal(key("x"), true);
  viewport.setScreen(new Vt100Screen(80, 24), false);
  assert.equal(key("Tab"), false);
  viewport.dispose();
  assert.deepEqual(writes, [9, 3, 9, 9, 120]);
});

test("A follower keeps the Host grid until takeover, then fits complete cells without redundant resize", async () => {
  const doc = createMockDocument();
  let observe;
  doc.defaultView = { ResizeObserver: class {
    constructor(callback) { observe = callback; }
    observe() {}
    disconnect() {}
  } };
  const screen = new Vt100Screen(80, 37);
  screen.writeText("\x1b[37;1Hlast row");
  const sizes = [];
  const viewport = createTerminalViewport({
    doc, ...terminalLabels,
    onResize(cols, rows) {
      sizes.push([cols, rows]);
      screen.resize(cols, rows);
    },
  });
  const probe = viewport.element.find(el => el.className === "rsi-term-probe");
  const root = viewport.element.find(el => el.className === "rsi-terminal-view");
  root.getBoundingClientRect = () => ({ width: 605, height: 629 });
  probe.getBoundingClientRect = () => ({ width: 80, height: 17.546875 });
  viewport.setScreen(screen, true);
  observe();
  assert.deepEqual(sizes, []);
  assert.equal(screen.rows, 37);
  assert.match(screen.readVisibleText(), /last row/);
  viewport.setScreen(screen, false);
  observe();
  assert.deepEqual(sizes, [[75, 35]]);
  probe.getBoundingClientRect = () => ({ width: 70, height: 16 });
  observe();
  assert.deepEqual(sizes, [[75, 35], [86, 39]]);
  viewport.setScreen(null, false);
  await Promise.resolve();
  assert.equal(root.textContent, "");
  viewport.dispose();
});

test("Vt100Screen bounds scrollback to 1,000 lines and DOM projector emits zero inline style attributes (CSP safe)", async () => {
  const screen = new Vt100Screen(80, 24, 1000);
  let bulk = "";
  for (let i = 0; i < 1500; i++) {
    bulk += `\x1b[38;2;255;120;40m\x1b[1;4mline-${i}\x1b[0m\r\n`;
  }
  screen.writeText(bulk);
  assert.equal(screen.scrollbackLength, 1000);
  assert.ok(screen.readVisibleText().includes("line-1499"));
  const log = screen.readTranscript().split("\n");
  assert.equal(log.length, 1023);
  assert.equal(log[0], "line-477");
  assert.equal(log.at(-1), "line-1499");
  screen.writeText("\x1b[?1049hother");
  assert(!screen.readTranscript().includes("line-"));
  screen.writeText("\x1b[?1049l");

  const doc = createMockDocument();
  const viewport = createTerminalViewport({ doc, ...terminalLabels });
  viewport.setScreen(screen, true);
  await Promise.resolve();
  const all = viewport.element.walkElements();
  const styledSpans = all.filter(el => el.tagName === "SPAN" && !el.className.includes("rsi-term-probe"));
  assert.ok(styledSpans.length > 0, "expected styled SGR spans in projected DOM");
  for (const el of all) {
    assert.equal(el.styleAssigned, false, "terminal DOM must never set inline style attributes under strict CSP");
    assert.equal(el.getAttribute("style"), null);
  }
  assert.ok(
    styledSpans.some(el => el.className.includes("rsi-term-bold") && el.className.includes("rsi-term-fg-")),
    "expected static CSP-safe ANSI classes",
  );
  viewport.dispose();
});

test("PTY links originate only from visible HTTP text and leave control strings inert", async () => {
  const screen = new Vt100Screen(80, 4);
  screen.writeText("http://example.org/path.\r\n\x1b[1mhttps://example.org/home\x1b[0m\r\n" +
    "javascript:alert(1) \x1b]8;;https://hidden.invalid\x07label\x1b]8;;\x07");
  const viewport = createTerminalViewport({doc:createMockDocument(), ...terminalLabels});
  viewport.setScreen(screen, true);
  await Promise.resolve();
  const links = viewport.element.walkElements().filter(el => el.tagName === "A");
  assert.deepEqual(links.map(el => el.href), ["http://example.org/path","https://example.org/home"]);
  assert(links.every(el => el.target === "_blank" && el.rel === "noopener noreferrer"));
  viewport.dispose();
});

function terminalSession({ catalog, attach, close, observe }) {
  const calls = [];
  const streams = new Set();
  const controller = new WorkbenchController({
    connected:true,
    onStatusChange:() => () => {},
    close() {},
    subscribe(path, payload, handlers) {
      if (!path.includes("session/terminal-output/")) return () => {};
      const { attachment } = payload.input;
      observe?.(attachment, handlers.onItem);
      streams.add(attachment);
      return () => streams.delete(attachment);
    },
    async call(path, request) {
      if (path.includes("/session/create/")) {
        calls.push("draft");
        return {creation:request,draft:{revision:0,header:{
          session_id:request.session_id,coordinates:{location:{kind:"local"},path:"/work"},
        }}};
      }
      const {target, input} = request;
      if (path.includes("/session/conversation-history/")) {
        return {target, body:{entries:[], durable_control_seq:0, durable_seq:0, running:false}};
      }
      if (path.includes("/session/terminal-shells/")) {
        calls.push("catalog");
        const bindings = await catalog(target);
        return {target, body:{location:{kind:"local"}, sandbox:"workspace-write", shells:[], bindings}};
      }
      if (path.includes("/session/terminal/")) {
        const op = input.operation ?? input;
        calls.push(op.type);
        if (op.type === "close_key") return close ? close(target, op.key) : {target, body:{type:"done"}};
        if (op.type === "attach" || op.type === "create") {
          const id = op.type === "attach" ? await attach(op.terminal) : op.key;
          const terminal = {id, size:{columns:80, rows:24}, phase:{state:"running"},
            controller:null, controller_epoch:2, sandbox:"workspace-write"};
          return {target, body:{type:"attached", value:{id:"view-" + id, stream_epoch:1, terminal}}};
        }
        assert.equal(op.type, "detach");
        assert.equal(op.attachment, "view-" + op.terminal);
        assert.equal(op.epoch, 2);
      }
      return {};
    },
  });
  return {calls, streams, controller};
}

const savedShell = id => ({key:"saved-" + id, title:"Shell " + id, shell:"bash", terminal:{id}});

test("OSC executable paths use the numbered shell fallback without hiding task titles or user renames", async () => {
  const callbacks = new Map();
  const windows = "C:\\Windows\\System32/WindowsPowerShell/v1.0/PowerShell.EXE";
  const {controller} = terminalSession({
    catalog: () => [
      {...savedShell("first"), shell:"powershell", title:null},
      {...savedShell("second"), title:"/bin/bash"},
    ],
    attach: async id => id,
    observe: (attachment, onItem) => callbacks.set(attachment,onItem),
  });
  await controller.selectSession("work");
  await controller.loadTerminalTabs();
  function update(id,title) {
    const attachment = "view-" + id;
    callbacks.get(attachment)({target:"work",body:{
      terminal:{id}, attachment, stream_epoch:1, cursor:0, next_cursor:0, appearance:{title},
    }}, new Uint8Array());
    return controller.store.getSnapshot().terminalTabs.find(tab => tab.key === "saved-"+id).title;
  }
  assert.equal(update("first","repo/building"),"repo/building");
  assert.equal(update("first",windows),null);
  assert.equal(update("second","working"),"/bin/bash");
  controller.dispose();
});

test("a close needs the Host receipt, and a late receipt cannot retire a new attachment", async () => {
  const delayed = Promise.withResolvers();
  const keys = [];
  const {controller, streams} = terminalSession({
    catalog: target => target === "one" ? [savedShell("first")] : [],
    attach: id => id,
    close(target, key) {
      keys.push(key);
      if (keys.length === 1) throw new Error("Host unavailable");
      if (keys.length === 2) return {target:"other", body:{type:"done"}};
      if (keys.length === 3) return delayed.promise;
      return {target, body:{type:"done"}};
    },
  });
  await controller.selectSession("one");
  await controller.openTerminal();
  const key = controller.activeTerminalKey;
  await controller.closeTerminalTab(key);
  assert.equal(controller.activeTerminalKey, key);
  assert.match(controller.store.getSnapshot().lastError, /Host unavailable/);
  await controller.closeTerminalTab(key);
  assert.deepEqual([...streams], ["view-first"]);
  const pending = controller.closeTerminalTab(key);
  await controller.selectSession("two");
  await controller.selectSession("one");
  await controller.openTerminal();
  delayed.resolve({target:"one", body:{type:"done"}});
  await pending;
  assert.equal(controller.activeTerminalKey, key);
  assert.deepEqual([...streams], ["view-first"]);
  await controller.closeTerminalTab(key);
  assert.deepEqual(keys, Array(4).fill(key));
  assert.equal(streams.size, 0);
  assert.equal(controller.activeTerminalKey, null);
  controller.dispose();
});

test("overlapping first opens launch one shell, while explicit new tabs have independent identities", async () => {
  const {controller, calls} = terminalSession({catalog:() => []});
  await controller.selectSession("empty");
  assert.deepEqual(await Promise.all([controller.openTerminal(),controller.openTerminal()]), [true,true]);
  assert.deepEqual(calls, ["catalog","create"]);
  await Promise.all([controller.openTerminal(80,24,{createNew:true}),controller.openTerminal(80,24,{createNew:true})]);
  assert.deepEqual(calls, ["catalog","create","create","create"]);
  assert.equal(new Set(controller.store.getSnapshot().terminalTabs.map(tab => tab.key)).size, 3);
  controller.dispose();
});

test("opening a terminal on a workspace draft keeps the composer and shares promotion", async () => {
  const {controller, calls} = terminalSession({catalog:() => []});
  controller.store.setState(s => ({...s, workspaces:[{id:"where",path:"/work",location:{kind:"local"}}]}));
  controller.selectWorkspace("where", "blank");
  const draft = controller.store.getSnapshot().draft;
  draft.text = "Pick up here";
  try {
    assert.deepEqual(await Promise.all([controller.openTerminal(), controller.openTerminal()]), [true, true]);
    assert.deepEqual(calls, ["draft","catalog","create"]);
    assert.equal(controller.store.getSnapshot().draft, draft);
    assert.equal(draft.text, "Pick up here");
  } finally { controller.dispose(); }
});

test("opening saved shells shares the catalog, keeps order and releases only its own followers", async () => {
  const listeners = new EventTarget();
  const previous = globalThis.window;
  globalThis.window = listeners;
  try {
    const {controller, calls, streams} = terminalSession({
      catalog:() => [savedShell("a"), savedShell("b")],
      attach:async id => {
        if (id === "a") await new Promise(resolve => setImmediate(resolve));
        return id;
      },
    });
    await controller.selectSession("saved");
    const opens = [controller.loadTerminalTabs(), controller.openTerminal(), controller.openTerminal()];
    await Promise.all(opens);
    assert.deepEqual(calls, ["catalog","attach","attach"]);
    assert.deepEqual(controller.store.getSnapshot().terminalTabs.map(tab => [tab.title, tab.hasControl]),
      [["Shell a",false],["Shell b",false]]);
    assert.equal(await controller.sendTerminalBytes(new Uint8Array([65])), false);
    listeners.dispatchEvent(Object.assign(new Event("pagehide"), {persisted:true}));
    assert.equal(streams.size, 2);
    listeners.dispatchEvent(Object.assign(new Event("pagehide"), {persisted:false}));
    assert.deepEqual(calls, ["catalog","attach","attach","detach","detach"]);
    assert.equal(streams.size, 0);
    controller.dispose();
    assert.equal(calls.length, 5);
  } finally {
    if (previous === undefined) delete globalThis.window;
    else globalThis.window = previous;
  }
});

test("switching Session while attaching drops the late follower without closing the shell", async () => {
  const started = Promise.withResolvers();
  const done = Promise.withResolvers();
  const {controller, calls, streams} = terminalSession({
    catalog:() => [savedShell("a")],
    attach:id => { started.resolve(id); return done.promise; },
  });
  await controller.selectSession("saved");
  const opening = controller.openTerminal();
  await started.promise;
  await controller.selectSession("other");
  done.resolve("a");
  assert.equal(await opening, false);
  assert.deepEqual(calls, ["catalog","attach","detach"]);
  assert.equal(streams.size, 0);
  assert.equal(controller.activeTerminalKey, null);
  controller.dispose();
});

test("a failed catalog or mismatched attachment does not create a replacement shell", async () => {
  let first = true;
  const {controller, calls, streams} = terminalSession({
    catalog:() => {
      if (first) { first = false; throw Error("catalog offline"); }
      return [savedShell("a")];
    },
    attach:() => "other",
  });
  await controller.selectSession("saved");
  assert.equal(await controller.openTerminal(), false);
  assert.equal(controller.store.getSnapshot().lastError, "catalog offline");
  assert.equal(await controller.openTerminal(), false);
  assert.match(controller.store.getSnapshot().lastError, /attachment coordinates/);
  assert.deepEqual(calls, ["catalog","catalog","attach"]);
  assert.equal(streams.size, 0);
  controller.dispose();
});

test("WorkbenchController terminal handles multi-tab create/rename/close, partial Accepted writes, non-replayed Unknown receipts, and Takeover", async () => {
  const calls = [];
  const streams = new Map();
  let nextTermSeq = 1;
  let inputReply;
  let epoch = 1;
  let eligible = false;

  const fakeMux = {
    connected: true,
    onStatusChange: () => () => {},
    close: () => {},
    subscribe: (path, payload, handlers) => {
      if (path.includes("terminal-output/6/stream")) {
        streams.set(payload.input.terminal, { payload, handlers });
      }
      return () => {
        if (path.includes("terminal-output/6/stream")) {
          streams.delete(payload.input.terminal);
        }
      };
    },
    call: async (path, payload) => {
      calls.push({ path, payload });
      if (path.includes("/session/conversation-history/")) {
        return {
          target: payload.target,
          body: { entries: [], durable_control_seq: 0, durable_seq: 0, running: false },
          coordinates: { location: { kind: "local" }, path: "/workspace" },
        };
      }
      if (path.includes(`${SESSION_API}/session/terminal-shells/1/read`)) {
        return {
          target: payload.target,
          body: {
            location: { kind: "local" },
            sandbox: "workspace-write",
            program: "/bin/bash",
            arguments: ["--noprofile", "--norc", "-i"],
            cwd: "/workspace",
            shells: [
              { id: "bash", label: "Bash", program: "/bin/bash", arguments: [], is_default: true },
              { id: "zsh", label: "Zsh", program: "/bin/zsh", arguments: [], is_default: false },
            ],
            bindings: [],
          },
        };
      }
      if (path.includes(`${SESSION_API}/session/terminal/5/mutation`)) {
        const input = payload.input;
        if (input.type === "create") {
          const id = `pty-${nextTermSeq++}`;
          return {
            target: payload.target,
            body: {
              type: "attached",
              value: {
                id: `att-${id}`,
                stream_epoch: 1,
                terminal: {
                  id,
                  sandbox: "workspace-write",
                  size: input.size,
                  phase: { state: "running" },
                  controller: `att-${id}`,
                  controller_epoch: 1,
                },
              },
            },
          };
        }
        if (input.type === "rename" || input.type === "close_key") {
          return { target: payload.target, body: { type: "done" } };
        }
        if (input.type === "operate" && ["takeover", "hand_back"].includes(input.operation.type)) {
          const returning = input.operation.type === "hand_back";
          if (returning) assert.equal(input.operation.epoch, epoch);
          return {
            target: payload.target,
            body: {
              type: "terminal",
              value: {
                id: input.operation.terminal,
                sandbox: "workspace-write",
                size: { rows: 24, columns: 80 },
                phase: { state: "running" },
                controller: returning ? "agent" : input.operation.attachment,
                can_hand_back: eligible && !returning,
                controller_epoch: ++epoch,
              },
            },
          };
        }
      }
      if (path.includes(`${SESSION_API}/session/terminal-input/2/mutation`)) {
        const op = decodeTerminalInput(payload);
        const receipt = { epoch: op.epoch, sequence: op.sequence, result: { state: "accepted", bytes: op.bytes.length } };
        return inputReply({target: op.target, body: {type: "input", value: receipt}});
      }
      return {};
    },
  };

  const controller = new WorkbenchController(fakeMux);
  await controller.selectSession("sess_multi");
  await controller.loadTerminalTabs();
  assert.equal(controller.store.getSnapshot().terminalCatalog?.shells.length, 2);

  assert.equal(await controller.openTerminal(80, 24, { shell: "bash", title: "Main" }), true);
  assert.equal(await controller.openTerminal(80, 24, { shell: "zsh", title: "Logs", createNew: true }), true);
  let snap = controller.store.getSnapshot();
  assert.equal(snap.terminalTabs.length, 2);
  const tab2Key = controller.activeTerminalKey;
  assert.equal(snap.terminalTabs[1].shell, "zsh");
  assert.equal(snap.terminalTabs[1].title, "Logs");

  const focused = controller.store.version;
  for (const tab of snap.terminalTabs) {
    controller.selectTerminalTab(tab.key);
    assert.equal(controller.activeTerminalKey, tab.key);
    assert.equal(controller.getActiveTerminalScreen(), controller.getActiveTerminalScreen(tab.key));
  }
  controller.selectTerminalTab("missing");
  assert.equal(controller.activeTerminalKey, tab2Key);
  assert.equal(controller.store.version, focused, "changing only the keyboard target keeps the workbench snapshot");

  assert.equal(await controller.renameTerminalTab(tab2Key, "  Server Logs  "), true);
  assert.equal(controller.store.getSnapshot().terminalTabs[1].title, "Server Logs");

  inputReply = reply => {
    if (reply.body.value.sequence === 1) reply.body.value.result.bytes = 2;
    return reply;
  };
  const ok = await controller.sendTerminalBytes(new TextEncoder().encode("hello\r"));
  assert.equal(ok, true);
  const inputCalls = calls.filter(c => c.path.includes("terminal-input/2/mutation"));
  assert.equal(decodeTerminalInput(inputCalls[0].payload).target, "sess_multi");
  assert.equal(inputCalls.length, 2);
  assert.equal(new TextDecoder().decode(Uint8Array.from(decodeTerminalInput(inputCalls[0].payload).bytes)), "hello\r");
  assert.equal(new TextDecoder().decode(Uint8Array.from(decodeTerminalInput(inputCalls[1].payload).bytes)), "llo\r");
  assert.equal(decodeTerminalInput(inputCalls[1].payload).sequence, 2);

  const writes = () => calls.filter(call => call.path.includes("terminal-input/2/mutation"));
  const bytes = new TextEncoder().encode("test");
  const stream2 = streams.get("pty-2");
  const reportControl = (controller, controller_epoch) => stream2.handlers.onItem(
    {target:"sess_multi", body:{
      terminal:{id:"pty-2", controller, controller_epoch}, attachment:"att-pty-2",
      stream_epoch:1, reset:false, cursor:0, next_cursor:0,
    }},
    new Uint8Array(),
  );
  for (const [reason, change] of [
    ["missing", () => ({})],
    ["disconnected", () => { throw new MuxCallError("disconnected", "detached"); }],
    ["outcome unknown", () => { throw new MuxCallError("outcome_unknown", "lost"); }],
    ["other Session", r => { r.target = "other"; }],
    ["other reply", r => { r.body.type = "done"; }],
    ["other controller", r => { r.body.value.epoch++; }],
    ["other command", r => { r.body.value.sequence++; }],
    ["zero", r => { r.body.value.result.bytes = 0; }],
    ["fractional", r => { r.body.value.result.bytes = 1.5; }],
    ["too many", r => { r.body.value.result.bytes++; }],
    ["pending", r => { r.body.value.result = { state: "pending" }; }],
    ["unknown", r => { r.body.value.result = { state: "unknown" }; }],
  ]) {
    inputReply = r => change(r) ?? r;
    const before = writes().length;
    const outcomes = await Promise.all([controller.sendTerminalBytes(bytes), controller.sendTerminalBytes(bytes)]);
    assert.deepEqual(outcomes, [false, false], reason);
    assert.equal(writes().length, before + 1, reason);
    reportControl("att-pty-2", epoch);
    assert.ok(controller.store.getSnapshot().terminalTabs[1].notice, reason);
    assert.equal(controller.store.getSnapshot().terminalTabs[1].hasControl, false, reason);
    assert.equal(await controller.takeoverTerminal(), true);
  }

  // Delayed output predating takeover cannot revoke the new writer.
  reportControl("other", epoch - 1);
  const capacity = () => { throw new MuxCallError("domain", "busy", {code:"terminal", error:{type:"capacity"}}); };
  inputReply = capacity;
  assert.equal(await controller.sendTerminalBytes(bytes), false);
  inputReply = r => r;
  assert.equal(await controller.sendTerminalBytes(bytes), true);
  assert.deepEqual(writes().slice(-3).map(call => decodeTerminalInput(call.payload).sequence), [1, 1, 1]);
  const nextEpoch = controller.takeoverTerminal();
  const oldInput = controller.sendTerminalBytes(bytes);
  assert.equal(await nextEpoch, true);
  assert.equal(await oldInput, false);

  stream2.handlers.onItem(
    { target: "sess_multi", body: { terminal: { id: "pty-2", controller: "other-att", controller_epoch: epoch + 1 }, attachment: "att-pty-2", stream_epoch: 1, reset: false, cursor: 0, next_cursor: 5 } },
    new TextEncoder().encode("stale"),
  );
  assert.equal(controller.getActiveTerminalScreen().readVisibleText(), "stale");
  assert.equal(controller.store.getSnapshot().terminalTabs[1].hasControl, false);
  stream2.handlers.onItem(
    { target: "sess_multi", body: { terminal: { id: "pty-2", controller: "other-att", controller_epoch: epoch + 1 }, attachment: "att-pty-2", stream_epoch: 2, reset: true, cursor: 0, next_cursor: 5 } },
    new TextEncoder().encode("fresh"),
  );
  assert.equal(controller.getActiveTerminalScreen().readVisibleText(), "fresh");

  assert.equal(await controller.takeoverTerminal(), true);
  snap = controller.store.getSnapshot();
  assert.equal(snap.terminalTabs[1].hasControl, true);
  assert.equal(snap.terminalTabs[1].notice, null);

  assert.equal(snap.terminalTabs[1].handBackEpoch, null);
  assert.equal(await controller.handBackTerminal(tab2Key, epoch), false);
  eligible = true;
  assert(await controller.takeoverTerminal());
  const writer = controller.store.getSnapshot().terminalTabs[1];
  assert.equal(writer.handBackEpoch, epoch);
  const before = calls.length;
  assert.equal(await controller.handBackTerminal(tab2Key, epoch - 1), false);
  assert.equal(calls.length, before, "do not dispatch from stale confirmation");
  assert.deepEqual(await Promise.all([
    controller.handBackTerminal(tab2Key, epoch),
    controller.handBackTerminal(tab2Key, epoch),
    controller.sendTerminalBytes(bytes),
  ]), [true, false, false]);
  assert.equal(calls.length, before + 1);
  assert.deepEqual(calls.at(-1).payload.input.operation, {
    type: "hand_back", terminal: "pty-2", attachment: "att-pty-2", epoch: writer.handBackEpoch,
  });
  assert.equal(controller.store.getSnapshot().terminalTabs[1].hasControl, false);
  assert.equal(controller.store.getSnapshot().terminalTabs[1].handBackEpoch, null);
  assert(await controller.takeoverTerminal());
  eligible = false;

  // Query the first shell while the second has focus.
  let cursor = 0;
  let streamEpoch = 1;
  const query = (data, writerEpoch = 1, reset = false) => {
    const chunk = new TextEncoder().encode(data);
    if (reset) { streamEpoch++; cursor = 0; }
    return streams.get("pty-1").handlers.onItem({
      target:"sess_multi",
      body:{
        terminal:{id:"pty-1", controller:"att-pty-1", controller_epoch:writerEpoch},
        attachment:"att-pty-1", stream_epoch:streamEpoch, reset, cursor, next_cursor:cursor += chunk.length,
      },
    }, chunk);
  };
  const n = writes().length;
  await query("x\x1b[6n\n\r\x1b[6n");
  assert.equal(writes().length, n + 1);
  const reply = decodeTerminalInput(writes().at(-1).payload);
  assert.deepEqual([reply.terminal, reply.attachment, reply.epoch, reply.sequence], ["pty-1", "att-pty-1", 1, 1]);
  assert.equal(new TextDecoder().decode(Uint8Array.from(reply.bytes)), "\x1b[1;2R\x1b[2;1R");
  await query("\x1b[6n", 1, true);
  const transfer = controller.takeoverTerminal(snap.terminalTabs[0].key);
  await query("\x1b[6n");
  assert(await transfer);
  await query("\x1b[6n");
  inputReply = () => ({});
  await query("\x1b[6n", epoch);
  await query("\x1b[6n", epoch);
  assert.equal(writes().length, n + 2, "only the current writer can answer a live query");
  assert.equal(controller.store.getSnapshot().terminalTabs[0].hasControl, false);

  const interrupted = streams.get("pty-2");
  interrupted.handlers.onError(new MuxCallError("disconnected", "dropped"));
  assert(controller.store.getSnapshot().terminalTabs[1].interrupted);
  const beforeReconnect = writes().length;
  assert.equal(await controller.sendTerminalBytes(bytes), false);
  controller.reconnectTerminal();
  assert.equal(controller.store.getSnapshot().terminalTabs[1].interrupted, false);
  assert.notEqual(streams.get("pty-2"), interrupted);
  assert.equal(writes().length, beforeReconnect);

  await controller.closeTerminalTab(tab2Key);
  assert.equal(controller.store.getSnapshot().terminalTabs.length, 1);
  assert.equal(controller.activeTerminalKey, snap.terminalTabs[0].key);
  await controller.closeTerminalTab(controller.activeTerminalKey);
  assert.equal(controller.store.getSnapshot().terminalTabs.length, 0);
  assert.equal(controller.activeTerminalKey, null);
  const closed = calls.length;
  assert.equal(await controller.sendTerminalBytes(bytes), false);
  assert.equal(calls.length, closed);
});

test("local app targets preserve workspace names and require exact relative text", () => {
  assert.equal(localFileTarget("/repo/ends-in-\\", "Draft.txt"), "/repo/ends-in-\\/Draft.txt");
  assert.equal(localFileTarget("/", "a/b/c"), "/a/b/c");
  assert.equal(localFileTarget("C:\\", "folder/报告.txt"), "C:\\folder/报告.txt");
  assert.equal(localFileTarget("C:/repo", ".env"), "C:/repo/.env");
  assert.equal(localFileTarget("/repo", workspacePathText(workspacePathHex("a/�.md"))), "/repo/a/�.md");
  assert.equal(localFileTarget("/repo", workspacePathText("ff2f706c6f742e737667")), null);
  assert.equal(localFileTarget(undefined, "Draft.txt"), null);
  for (const path of ["", "../a", "notes/../other", "./file", "sub/./file", "sub//file", "/temp", "a\0b", "a/"]) {
    assert.equal(localFileTarget("/repo", path), null, path);
  }
  for (const path of ["..\\tmp", "D:/tmp", "file:alternate"]) assert.equal(localFileTarget("C:/", path), null, path);
});

test("local launcher remembers local choice, hides on SSH/empty catalog, and dispatches structured open-app", async () => {
  const doc = createMockDocument();
  const storageMap = new Map();
  let writes = 0;
  let refused = true;
  const storage = {
    getItem: key => storageMap.get(key) ?? null,
    setItem: (key, val) => { writes++; storageMap.set(key, String(val)); },
  };
  const calls = [];
  const localMux = {
    call: async (path, payload) => {
      calls.push({ path, payload });
      if (path === OPEN_TARGETS_API) {
        return [
          { id: "file-manager", label: "Explorer", category: "file_manager" },
          { id: "zed", label: "Zed", category: "editor" },
          { id: "vscode", label: "VS Code", category: "editor" },
        ];
      }
      if (path.endsWith("/settings-document/1/read")) return true;
      if (refused) throw Error("not installed");
      return null;
    },
  };
  let workspace = "/work/my repo";
  doc.body.getElementsByClassName = name => doc.body.walkElements().filter(el => el.className === name);
  const launcher = createLocalLauncher(doc.body, localMux, storage);
  const ctrl = launcher.button({
    workspace: () => workspace,
    path: "src/file.ts", name:"file.ts",
  });
  const peer = launcher.button({workspace: () => "/work/my repo",path:"peer.ts",name:"peer.ts"});
  doc.body.append(ctrl.element, peer.element);
  await launcher.load();
  assert.equal(calls.length, 1);
  assert.equal(ctrl.element.hidden, false);
  const primary = ctrl.element.find(el => el.dataset.action === "open-in-app");
  const peerPrimary = peer.element.find(el => el.dataset.action === "open-in-app");
  assert.ok(primary.textContent.includes("Zed"));
  assert.equal(primary.getAttribute("aria-label"), primary.textContent + " · file.ts");
  assert.equal(primary.title,primary.textContent + "\nsrc/file.ts");
  const chooseCode = () => {
    ctrl.element.find(el => el.dataset.action === "open-in-app-menu").click();
    const chosen = ctrl.element.find(el => el.dataset.openAppId === "vscode");
    ctrl.refresh();
    assert.equal(ctrl.element.find(el => el.dataset.openAppId === "vscode"), chosen);
    chosen.click();
  };
  chooseCode();
  peerPrimary.click();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(calls.length, 2);
  assert.equal(writes, 0);
  assert.ok(primary.textContent.includes("Zed"));
  refused = false;
  chooseCode();
  assert.equal(writes, 0);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(storageMap.get(OPEN_IN_APP_CHOICE_KEY), "vscode");
  assert.equal(writes, 1);
  assert.ok(peerPrimary.textContent.includes("VS Code"));
  assert.equal(peerPrimary.getAttribute("aria-label"), peerPrimary.textContent + " · peer.ts");
  const openCall = calls.at(-1);
  assert.equal(openCall.path, `${DIRECTORY_PICKER_API}/open-app/1/mutation`);
  assert.deepEqual(openCall.payload, {app_id:"vscode", path:"/work/my repo/src/file.ts"});
  chooseCode();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(writes, 1);

  const count = calls.length;
  primary.click();
  primary.click();
  assert.deepEqual(calls.slice(count), [openCall]);
  await new Promise(resolve => setImmediate(resolve));
  ctrl.element.find(el => el.dataset.action === "open-in-app-menu").click();
  const changed = ctrl.element.find(el => el.dataset.openAppId === "file-manager");
  workspace = "/work/next";
  changed.click();
  assert.equal(calls.length,count + 1);
  ctrl.element.find(el => el.dataset.action === "open-in-app-menu").click();
  const stale = ctrl.element.find(el => el.dataset.openAppId === "file-manager");
  workspace = undefined;
  ctrl.refresh();
  assert.equal(ctrl.element.hidden, true);
  assert.equal(primary.parentNode, null);
  primary.click();
  workspace = "/work/my repo";
  ctrl.refresh();
  assert.equal(primary.parentNode, ctrl.element);
  stale.click();
  ctrl.dispose();
  peer.dispose();
  workspace = "/work/my repo";
  primary.click();
  assert.equal(calls.length, count + 1);

  await Promise.all([launcher.loadSettings(), launcher.loadSettings()]);
  await Promise.all([launcher.openSettings(), launcher.openSettings()]);
  assert.deepEqual(calls.slice(count + 1), [
    {path:DIRECTORY_PICKER_API + "/settings-document/1/read", payload:null},
    {path:DIRECTORY_PICKER_API + "/open-settings/1/mutation", payload:null},
  ]);
  assert.equal(writes, 1);
  assert.equal(launcher.state.getSnapshot().choice, "vscode");
  let reads = 0;
  const empty = createLocalLauncher(doc.body, {call:async path => {
    reads++;
    return path.endsWith("/settings-document/1/read") ? false : [];
  }}, storage);
  const hiddenCtrl = empty.button({
    workspace: () => "/work/repo", path: "file.ts", name:"file.ts",
  });
  await empty.load();
  await empty.loadSettings();
  await empty.openSettings();
  assert.equal(reads, 2);
  assert.equal(hiddenCtrl.element.hidden, true);
  hiddenCtrl.dispose();
  empty.dispose();
  launcher.dispose();
});

test("open-in-app loads file-capable launchers and lazily caches verified app icons", async () => {
  const doc = createMockDocument();
  doc.body.getElementsByClassName = name => doc.body.walkElements().filter(el => el.className === name);
  const calls = [];
  const mux = {
    call: async (path, payload) => {
      calls.push({ path, payload });
      if (path === OPEN_TARGETS_API) {
        return [
          { id: "system-default", label: "Default App", category: "system_default" },
          { id: "vscode", label: "VS Code", category: "editor", has_icon: true },
          { id: "alacritty", label: "Alacritty", category: "terminal" },
          { id: "file-manager", label: "Explorer", category: "file_manager" },
        ];
      }
      if (path === `${DIRECTORY_PICKER_API}/app-icon/1/read`) {
        assert.equal(payload, "vscode");
        return { content_type: "image/svg+xml", data_base64: "PHN2Zy8+" };
      }
      return null;
    },
  };
  const launcher = createLocalLauncher(doc.body, mux, null);
  const fileBtn = launcher.button({
    workspace: () => "/work/repo",
    path: "notes.md", name:"notes.md",
  });
  doc.body.append(fileBtn.element);
  await launcher.load();
  await new Promise(resolve => setImmediate(resolve));

  assert.equal(calls.length,1);
  assert.deepEqual(calls[0],{path:OPEN_TARGETS_API,payload:null});
  const menu = fileBtn.element.find(el => el.dataset.action === "open-in-app-menu");
  menu.click();
  assert.equal(doc.activeElement?.dataset.openAppId, "system-default");
  assert.equal(fileBtn.element.find(el => el.dataset.openAppId === "alacritty"), null);
  assert.equal(fileBtn.element.find(el => el.dataset.openAppId === "file-manager").getAttribute("role"), "menuitem");
  const editor = fileBtn.element.find(el => el.dataset.openAppId === "vscode");
  editor.focus();
  let scans = 0;
  const scan = doc.body.getElementsByClassName;
  doc.body.getElementsByClassName = name => { scans++; return scan(name); };
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(editor.find(el => el.tagName === "IMG")?.src, "data:image/svg+xml;base64,PHN2Zy8+");
  assert.equal(doc.activeElement,editor);
  assert.equal(scans,0,"an icon arrival cannot refresh every file action");
  menu.click();
  menu.click();
  assert.equal(fileBtn.element.find(el => el.tagName === "IMG").src, "data:image/svg+xml;base64,PHN2Zy8+");
  assert.deepEqual(calls.slice(1), [{path:`${DIRECTORY_PICKER_API}/app-icon/1/read`,payload:"vscode"}]);
  fileBtn.element.find(el => el.dataset.openAppId === "file-manager").click();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(calls.at(-1),{path:`${DIRECTORY_PICKER_API}/open-app/1/mutation`,
    payload:{app_id:"file-manager",path:"/work/repo/notes.md"}});
  assert.equal(launcher.state.getSnapshot().choice,null);
  assert.deepEqual(launcher.state.getSnapshot().apps.map(app => app.id),["vscode","alacritty","file-manager"]);
  fileBtn.dispose();
  launcher.dispose();
});

test("the Host can retire the preferred app without replaying a launch or changing the preference", async () => {
  const doc = createMockDocument();
  doc.body.getElementsByClassName = name => doc.body.walkElements().filter(el => el.className === name);
  const editor = {id:"zed", label:"Zed", category:"editor"};
  const manager = {id:"file-manager", label:"Explorer", category:"file_manager"};
  let reads = 0, launches = 0, writes = 0;
  const launcher = createLocalLauncher(doc.body, {async call(path, payload) {
    if (path === OPEN_TARGETS_API) {
      assert.equal(payload, null);
      return ++reads === 1 ? [manager, editor] : [manager];
    }
    assert.equal(path, DIRECTORY_PICKER_API + "/open-app/1/mutation");
    assert.equal(payload.app_id, "zed");
    if (++launches === 1) throw new MuxCallError("outcome_unknown", "Connection lost");
    throw new MuxCallError("domain", "App unavailable", {kind:"desktop_unavailable"});
  }}, {getItem:() => "zed", setItem:() => { writes++; }});
  const file = launcher.button({workspace:() => "/repo", path:"note.txt", name:"note.txt"});
  doc.body.append(file.element);
  await launcher.load();
  const primary = file.element.find(el => el.dataset.action === "open-in-app");
  assert.match(primary.textContent, /Zed/);
  assert.equal(await launcher.launch("/repo", editor, true), "openIn.unknown");
  assert.equal(reads, 1);
  assert.equal(await launcher.launch("/repo", editor, true), "openIn.unavailable");
  await launcher.load();
  assert.equal(reads, 2);
  assert.equal(launches, 2);
  assert.equal(writes, 0);
  assert.equal(launcher.state.getSnapshot().choice, "zed");
  assert.deepEqual(launcher.state.getSnapshot().apps, [manager]);
  assert.doesNotMatch(primary.textContent, /Zed/);
  assert.equal(file.element.find(el => el.dataset.action === "open-in-app-menu")?.parentNode, undefined);
  file.dispose();
  launcher.dispose();
});

test("open-in-app never suggests directory-only terminals for files", async () => {
  const doc = createMockDocument();
  doc.body.getElementsByClassName = name => doc.body.walkElements().filter(el => el.className === name);
  let reads = 0;
  const launcher = createLocalLauncher(doc.body, { call:async () => {
    reads++;
    return [{id:"kitty",label:"Kitty",category:"terminal"}];
  }}, null);
  const file = launcher.button({workspace:() => "/repo",path:"readme",name:"readme"});
  doc.body.append(file.element);
  await launcher.load();
  assert.equal(reads,1);
  assert(file.element.hidden);
  assert.deepEqual(launcher.state.getSnapshot().apps.map(app => app.id),["kitty"]);
  file.dispose();
  launcher.dispose();
});

test("WorkbenchController terminal skips redundant resize RPCs and serializes concurrent resize and input sequences", async () => {
  const ops = [];
  let inFlight = false;
  let overlapDetected = false;
  let releaseFirstResize = null;
  const dragStarted = Promise.withResolvers(), dragRelease = Promise.withResolvers();
  let receive;
  const fakeMux = {
    onStatusChange: () => () => {},
    subscribe(path, _payload, handlers) {
      if (path.includes("session/terminal-output/")) receive = handlers.onItem;
      return () => {};
    },
    async call(path, payload) {
      if (path.includes(`${SESSION_API}/session/conversation-history/16/read`)) {
        return {
          target: payload.target,
          body: { entries: [], durable_control_seq: 0, durable_seq: 0, running: false },
          coordinates: { location: { kind: "local" }, path: "/workspace" },
        };
      }
      if (path.includes(`${SESSION_API}/session/terminal-shells/1/read`)) {
        return {
          target: payload.target,
          body: {
            location: { kind: "local" },
            sandbox: "workspace-write",
            program: "/bin/bash",
            arguments: [],
            cwd: "/workspace",
            shells: [{ id: "bash", label: "Bash", program: "/bin/bash", arguments: [], is_default: true }],
            bindings: [],
          },
        };
      }
      if (path.includes(`${SESSION_API}/session/terminal/5/mutation`)) {
        const input = payload.input;
        if (input.type === "create") {
          return {
            target: payload.target,
            body: {
              type: "attached",
              value: {
                id: "att-1",
                stream_epoch: 1,
                terminal: {
                  id: "pty-1",
                  sandbox: "workspace-write",
                  size: input.size,
                  phase: { state: "running" },
                  controller: "att-1",
                  controller_epoch: 1,
                },
              },
            },
          };
        }
        if (input.type === "operate" && input.operation.type === "resize") {
          if (inFlight) overlapDetected = true;
          inFlight = true;
          ops.push({ kind: "resize", size: input.operation.size });
          if (ops.length === 1) await new Promise(resolve => { releaseFirstResize = resolve; });
          if (input.operation.size.columns === 102) {
            inFlight = false;
            throw new MuxCallError("domain", "busy", {code:"terminal",error:{type:"capacity"}});
          }
          if (input.operation.size.columns === 100) {
            dragStarted.resolve();
            await dragRelease.promise;
          }
          inFlight = false;
          return {
            target: payload.target,
            body: {
              type: "terminal",
              value: { id: "pty-1", size: input.operation.size },
            },
          };
        }
        if (input.type === "close_key") {
          return { target: payload.target, body: { type: "done" } };
        }
      }
      if (path.includes(`${SESSION_API}/session/terminal-input/2/mutation`)) {
        if (inFlight) overlapDetected = true;
        inFlight = true;
        const op = decodeTerminalInput(payload);
        ops.push({ kind: "input", sequence: op.sequence, text: new TextDecoder().decode(Uint8Array.from(op.bytes)) });
        await new Promise(resolve => setTimeout(resolve, 5));
        inFlight = false;
        return {
          target: op.target,
          body: {
            type: "input",
            value: { epoch: op.epoch, sequence: op.sequence, result: { state: "accepted", bytes: op.bytes.length } },
          },
        };
      }
      return {};
    },
  };

  const controller = new WorkbenchController(fakeMux);
  await controller.selectSession("sess_serial");
  assert.equal(await controller.openTerminal(84, 38), true);

  // Redundant resize matching initial server dimensions sends 0 RPCs.
  await controller.resizeTerminal(84, 38);
  assert.equal(ops.length, 0);

  // Overlapping resize + two rapid inputs execute strictly serially with contiguous sequence 1, 2.
  const resizePromise = controller.resizeTerminal(96, 40);
  const input1 = controller.sendTerminalBytes(new TextEncoder().encode("echo 1\r"));
  const input2 = controller.sendTerminalBytes(new TextEncoder().encode("echo 2\r"));
  while (!releaseFirstResize) {
    await new Promise(resolve => setTimeout(resolve, 2));
  }
  releaseFirstResize();
  await Promise.all([resizePromise, input1, input2]);

  assert.equal(overlapDetected, false);
  assert.deepEqual(ops, [
    { kind: "resize", size: { columns: 96, rows: 40 } },
    { kind: "input", sequence: 1, text: "echo 1\r" },
    { kind: "input", sequence: 2, text: "echo 2\r" },
  ]);
  // A delayed page still uses the old grid. It cannot supersede the resize receipt.
  const text = new TextEncoder().encode("old grid\r\n");
  receive({target:"sess_serial",body:{
    terminal:{id:"pty-1",size:{columns:84,rows:38}}, attachment:"att-1",
    stream_epoch:1,cursor:0,next_cursor:text.length,
  }},text);
  assert.equal(controller.getActiveTerminalScreen().cols,84);
  await controller.resizeTerminal(84,38);
  assert.deepEqual(ops.at(-1),{kind:"resize",size:{columns:84,rows:38}});

  await controller.sendTerminalBytes(new Uint8Array(65537).fill(97));
  assert.deepEqual(ops.slice(-2).map(op => [op.sequence,op.text.length]), [[3,65536],[4,1]]);

  const dragOut = controller.resizeTerminal(100,38);
  await dragStarted.promise;
  const dragBack = controller.resizeTerminal(84,38);
  dragRelease.resolve();
  await Promise.all([dragOut,dragBack]);
  assert.deepEqual(ops.slice(-2).map(op=>op.size?.columns), [100,84]);
  assert.equal(controller.getActiveTerminalScreen().cols,84);

  await Promise.all([
    controller.resizeTerminal(90,38),
    controller.sendTerminalBytes(new TextEncoder().encode("stty size\r")),
    controller.resizeTerminal(92,38),
    controller.resizeTerminal(94,38),
  ]);
  assert.deepEqual(ops.slice(-3).map(op=>op.size?.columns ?? op.text), [90,"stty size\r",94]);
  await controller.resizeTerminal(102,38);
  assert.equal(controller.getActiveTerminalScreen().cols,94);
  await controller.closeTerminalTab(controller.activeTerminalKey);
});

test("terminal appearance overrides repaint existing indexed cells and reset to the current defaults", async () => {
  const screen = new Vt100Screen(24,3);
  screen.writeText("\x1b[31mA\x1b[38;5;200mB\x1b[0mC");
  const viewport = createTerminalViewport({doc:createMockDocument(), ...terminalLabels});
  viewport.setScreen(screen,true);
  await Promise.resolve();
  const run = text => viewport.element.walkElements().find(el => el.tagName === "SPAN" && el.textContent === text);
  const original = run("B").className;
  assert.match(run("A").className,/rsi-term-ink-1/);
  screen.setAppearance({title:"Docs",palette:{1:[10,20,30],200:[255,0,0]},background:[10,10,10],cursor:[22,23,24]});
  viewport.schedulePaint();
  await Promise.resolve();
  assert.equal(screen.shellTitle,"Docs");
  assert.match(screen.viewportClass,/rsi-term-bg-rgb/);
  assert.match(screen.viewportClass,/rsi-term-cursor-rgb/);
  assert.match(run("A").className,/rsi-term-fg-rgb/);
  assert.match(run("B").className,/tf0f tf1f/);
  assert.throws(() => screen.setAppearance({title:"Injected\nTitle"}),/Invalid terminal/);
  assert.throws(() => screen.setAppearance({cursor:[123,50,256]}),/Invalid terminal/);
  assert.equal(screen.shellTitle,"Docs");
  screen.setAppearance({});
  viewport.schedulePaint();
  await Promise.resolve();
  assert.equal(run("B").className,original);
  assert.equal(screen.viewportClass,"rsi-terminal-view");
  assert.equal(screen.shellTitle,undefined);
  viewport.dispose();
});

test("Agent terminal notices race the catalog without duplicating attachments or leaking across Sessions", async () => {
  const {controller, calls, streams} = terminalSession({
    catalog:() => [savedShell("one")],
    attach: id => id,
  });
  const notices = [{key:"saved-one",id:"one",shell:"bash",title:"Build"}];
  await controller.selectSession("target");
  await controller.observeAgentTerminals("other", notices);
  assert.equal(calls.length,0);
  await Promise.all([controller.observeAgentTerminals("target",notices),
    controller.loadTerminalTabs(),controller.observeAgentTerminals("target",notices)]);
  assert.equal(controller.store.getSnapshot().terminalTabs.length,1);
  assert.equal(calls.filter(x=>x==="attach").length,1);
  assert.equal(streams.size,1);
  controller.dispose();
});

test("DECCKM, SGR drag, alternate screen and scrollback share only the active writer's terminal modes", async () => {
  const screen = new Vt100Screen(12, 2);
  const doc = createMockDocument();
  const writes = [];
  const view = createTerminalViewport({doc,...terminalLabels,onInput: bytes => writes.push(new TextDecoder().decode(bytes))});
  const root = view.element.find(el=>el.className==="rsi-terminal-view");
  const probe = view.element.find(el=>el.className==="rsi-term-probe");
  root.getBoundingClientRect = () => ({left:10,top:10,width:120,height:32});
  probe.getBoundingClientRect = () => ({width:100,height:16});
  root.scrollLeft = root.scrollTop = 0;
  root.setPointerCapture = () => {};
  const send = (type, event) => root.listeners.get(type)[0]({
    type,button:0,buttons:1,clientX:20,clientY:27,...event,preventDefault(){},
  });
  screen.writeText("zero\r\none\r\ntwo\r\nthree");
  view.setScreen(screen,false);
  send("wheel",{deltaY:-1,deltaMode:1});
  await Promise.resolve();
  assert.equal(screen.historyOffset,1);
  assert.match(root.textContent,/onetwo/);
  screen.writeText("\r\nfour");
  view.schedulePaint();
  await Promise.resolve();
  assert.match(root.textContent,/onetwo/);
  send("keydown",{key:"ArrowLeft"});
  assert.equal(screen.historyOffset,0);
  screen.writeText("\x1b[?1;1002;1006h");
  send("keydown",{key:"ArrowUp"});
  send("pointerdown",{});
  send("pointermove",{clientX:33});
  send("pointermove",{clientX:34});
  send("pointerup",{clientX:33,buttons:0});
  send("pointermove",{buttons:0});
  send("wheel",{deltaY:30,altKey:true});
  send("pointerdown",{shiftKey:true});
  view.setScreen(screen,true);
  send("pointerdown",{});
  assert.deepEqual(writes,["\x1b[D","\x1bOA","\x1b[<0;2;2M","\x1b[<32;3;2M","\x1b[<0;3;2m","\x1b[<73;2;2M"]);
  screen.writeText("\x1b[?1049h");
  assert.equal(screen.scrollHistory(1),false);
  screen.reset();
  assert.equal(screen.applicationCursor,false);
  assert.equal(screen.mouseTracking,0);
  view.dispose();
});
