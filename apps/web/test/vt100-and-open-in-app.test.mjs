import test from "node:test";
import assert from "node:assert/strict";

import {
  Vt100Screen,
  createTerminalViewport,
} from "../src/features/terminal/vt100.ts";
import {
  OPEN_IN_APP_CHOICE_KEY,
  createLocalLauncher,
  mountOpenInAppButton,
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
    this.style = new Proxy({}, {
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
  getBoundingClientRect() { return { width: 640, height: 432, top: 0, left: 0, right: 640, bottom: 432 }; }
  focus() {}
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
    defaultView: null,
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
  return doc;
}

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

test("Vt100Screen bounds scrollback to 1,000 lines and DOM projector emits zero inline style attributes (CSP safe)", () => {
  const screen = new Vt100Screen(80, 24, 1000);
  let bulk = "";
  for (let i = 0; i < 1500; i++) {
    bulk += `\x1b[38;2;255;120;40m\x1b[1;4mline-${i}\x1b[0m\r\n`;
  }
  screen.writeText(bulk);
  assert.equal(screen.scrollbackLength, 1000);
  assert.ok(screen.readVisibleText().includes("line-1499"));

  const doc = createMockDocument();
  const viewport = createTerminalViewport({ doc, screen });
  viewport.flush();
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

test("WorkbenchController terminal handles multi-tab create/rename/close, partial Accepted writes, non-replayed Unknown receipts, and Takeover", async () => {
  const calls = [];
  const streams = new Map();
  let nextTermSeq = 1;
  let inputCallCount = 0;

  const fakeMux = {
    connected: true,
    onStatusChange: () => () => {},
    close: () => {},
    subscribe: (path, payload, handlers) => {
      if (path.includes("terminal-output/4/stream")) {
        streams.set(payload.input.operation.terminal, { payload, handlers });
      }
      return () => {
        if (path.includes("terminal-output/4/stream")) {
          streams.delete(payload.input.operation.terminal);
        }
      };
    },
    call: async (path, payload) => {
      calls.push({ path, payload });
      if (path.includes("/session/conversation-history/")) {
        return {
          target: payload.target,
          body: { entries: [], durable_control_seq: 0, durable_seq: 0, has_more: false, running: false },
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
      if (path.includes(`${SESSION_API}/session/terminal/4/mutation`)) {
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
        if (input.type === "operate" && input.operation.type === "takeover") {
          return {
            target: payload.target,
            body: {
              type: "terminal",
              value: {
                id: input.operation.terminal,
                sandbox: "workspace-write",
                size: { rows: 24, columns: 80 },
                phase: { state: "running" },
                controller: input.operation.attachment,
                controller_epoch: 2,
              },
            },
          };
        }
      }
      if (path.includes(`${SESSION_API}/session/terminal-input/1/mutation`)) {
        inputCallCount++;
        const op = payload.input.operation;
        if (inputCallCount === 1) {
          return {
            target: payload.target,
            body: {
              type: "input",
              value: { epoch: op.epoch, sequence: op.sequence, result: { state: "accepted", bytes: 2 } },
            },
          };
        }
        if (inputCallCount === 2) {
          return {
            target: payload.target,
            body: {
              type: "input",
              value: { epoch: op.epoch, sequence: op.sequence, result: { state: "accepted", bytes: op.bytes.length } },
            },
          };
        }
        return {
          target: payload.target,
          body: {
            type: "input",
            value: { epoch: op.epoch, sequence: op.sequence, result: { state: "unknown" } },
          },
        };
      }
      return {};
    },
  };

  const controller = new WorkbenchController(fakeMux);
  await controller.selectSession("sess_multi");
  await controller.refreshTerminalCatalog();
  assert.equal(controller.store.getSnapshot().terminalCatalog?.shells.length, 2);

  assert.equal(await controller.openTerminal(80, 24, { shell: "bash", title: "Main" }), true);
  assert.equal(await controller.openTerminal(80, 24, { shell: "zsh", title: "Logs", createNew: true }), true);
  let snap = controller.store.getSnapshot();
  assert.equal(snap.terminalTabs.length, 2);
  const tab2Key = snap.activeTerminalKey;
  assert.equal(snap.terminalTabs[1].shell, "zsh");
  assert.equal(snap.terminalTabs[1].title, "Logs");

  assert.equal(await controller.renameTerminalTab(tab2Key, "  Server Logs  "), true);
  assert.equal(controller.store.getSnapshot().terminalTabs[1].title, "Server Logs");

  const ok = await controller.sendTerminalBytes(new TextEncoder().encode("hello\r"));
  assert.equal(ok, true);
  const inputCalls = calls.filter(c => c.path.includes("terminal-input/1/mutation"));
  assert.equal(inputCalls.length, 2);
  assert.equal(new TextDecoder().decode(Uint8Array.from(inputCalls[0].payload.input.operation.bytes)), "hello\r");
  assert.equal(new TextDecoder().decode(Uint8Array.from(inputCalls[1].payload.input.operation.bytes)), "llo\r");
  assert.equal(inputCalls[1].payload.input.operation.sequence, 2);

  const uncertain = await controller.sendTerminalBytes(new TextEncoder().encode("rm -rf\r"));
  assert.equal(uncertain, false);
  assert.equal(calls.filter(c => c.path.includes("terminal-input/1/mutation")).length, 3);
  assert.ok(controller.store.getSnapshot().terminalTabs[1].notice);

  const stream2 = streams.get("pty-2");
  stream2.handlers.onItem(
    { target: "sess_multi", body: { terminal: { id: "pty-2", controller: "other-att", controller_epoch: 1 }, attachment: "att-pty-2", stream_epoch: 1, reset: false, cursor: 0, next_cursor: 5 } },
    new Uint8Array(),
    new TextEncoder().encode("stale"),
  );
  assert.equal(controller.store.getSnapshot().terminalTabs[1].hasControl, false);
  stream2.handlers.onItem(
    { target: "sess_multi", body: { terminal: { id: "pty-2", controller: "other-att", controller_epoch: 1 }, attachment: "att-pty-2", stream_epoch: 2, reset: true, cursor: 0, next_cursor: 5 } },
    new Uint8Array(),
    new TextEncoder().encode("fresh"),
  );
  assert.equal(controller.getActiveTerminalScreen().readVisibleText(), "fresh");

  assert.equal(await controller.takeoverTerminal(), true);
  snap = controller.store.getSnapshot();
  assert.equal(snap.terminalTabs[1].hasControl, true);
  assert.equal(snap.terminalTabs[1].notice, null);

  await controller.closeTerminalTab(tab2Key);
  assert.equal(controller.store.getSnapshot().terminalTabs.length, 1);
  assert.equal(controller.store.getSnapshot().terminalOpen, true);
  await controller.closeTerminal();
  assert.equal(controller.store.getSnapshot().terminalTabs.length, 0);
  assert.equal(controller.store.getSnapshot().terminalOpen, false);
});

test("mountOpenInAppButton remembers local choice, hides on SSH/empty catalog, and dispatches structured open-app", async () => {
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
      if (path === `${DIRECTORY_PICKER_API}/apps/1/read`) {
        return [
          { id: "file-manager", label: "Explorer", category: "file_manager" },
          { id: "vscode", label: "VS Code", category: "editor" },
        ];
      }
      if (refused) throw Error("not installed");
      return null;
    },
  };
  let isLocal = true;
  const launcher = createLocalLauncher(localMux, storage);
  const ctrl = mountOpenInAppButton({
    doc, launcher,
    getTargetPath: () => isLocal ? "/work/my repo/file.ts" : null,
  });
  const peer = mountOpenInAppButton({doc, launcher, getTargetPath: () => "/work/my repo"});
  doc.body.append(ctrl.element, peer.element);
  await launcher.load();
  assert.equal(calls.length, 1);
  assert.equal(ctrl.element.hidden, false);
  const primary = ctrl.element.find(el => el.dataset.action === "open-in-app");
  const peerPrimary = peer.element.find(el => el.dataset.action === "open-in-app");
  assert.ok(primary.textContent.includes("Explorer"));
  assert.equal(primary.getAttribute("aria-label"), primary.textContent);
  const chooseCode = () => {
    ctrl.element.find(el => el.dataset.action === "open-in-app-menu").click();
    ctrl.element.find(el => el.dataset.openAppId === "vscode").click();
  };
  chooseCode();
  peer.openSelected();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(calls.length, 2);
  assert.equal(writes, 0);
  assert.ok(primary.textContent.includes("Explorer"));
  refused = false;
  chooseCode();
  assert.equal(writes, 0);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(storageMap.get(OPEN_IN_APP_CHOICE_KEY), "vscode");
  assert.equal(writes, 1);
  assert.ok(peerPrimary.textContent.includes("VS Code"));
  assert.equal(peerPrimary.getAttribute("aria-label"), peerPrimary.textContent);
  const openCall = calls.at(-1);
  assert.equal(openCall.path, `${DIRECTORY_PICKER_API}/open-app/1/mutation`);
  assert.deepEqual(openCall.payload, {app_id:"vscode", path:"/work/my repo/file.ts"});
  chooseCode();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(writes, 1);

  const count = calls.length;
  ctrl.openSelected();
  primary.click();
  assert.deepEqual(calls.slice(count), [openCall]);
  await new Promise(resolve => setImmediate(resolve));
  isLocal = false;
  ctrl.refresh();
  assert.equal(ctrl.element.hidden, true);
  assert.equal(primary.parentNode, null);
  ctrl.openSelected();
  isLocal = true;
  ctrl.refresh();
  assert.equal(primary.parentNode, ctrl.element);
  ctrl.dispose();
  peer.dispose();
  isLocal = true;
  ctrl.openSelected();
  assert.equal(calls.length, count + 1);

  const empty = createLocalLauncher({call:async () => []}, storage);
  const hiddenCtrl = mountOpenInAppButton({
    doc, launcher:empty, getTargetPath: () => "/work/repo",
  });
  await empty.load();
  assert.equal(hiddenCtrl.element.hidden, true);
  hiddenCtrl.dispose();
});

test("WorkbenchController terminal skips redundant resize RPCs and serializes concurrent resize and input sequences", async () => {
  const ops = [];
  let inFlight = false;
  let overlapDetected = false;
  let releaseFirstResize = null;

  const fakeMux = {
    onStatusChange: () => () => {},
    subscribe: () => () => {},
    async call(path, payload) {
      if (path.includes(`${SESSION_API}/session/conversation-history/3/read`)) {
        return {
          target: payload.target,
          body: { entries: [], durable_control_seq: 0, durable_seq: 0, has_more: false, running: false },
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
      if (path.includes(`${SESSION_API}/session/terminal/4/mutation`)) {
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
          await new Promise(resolve => { releaseFirstResize = resolve; });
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
      if (path.includes(`${SESSION_API}/session/terminal-input/1/mutation`)) {
        if (inFlight) overlapDetected = true;
        inFlight = true;
        const op = payload.input.operation;
        ops.push({ kind: "input", sequence: op.sequence, text: new TextDecoder().decode(Uint8Array.from(op.bytes)) });
        await new Promise(resolve => setTimeout(resolve, 5));
        inFlight = false;
        return {
          target: payload.target,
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
  await controller.closeTerminal();
});
