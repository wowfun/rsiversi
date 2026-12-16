import assert from "node:assert/strict";
import test from "node:test";
import { DESKTOP_BRIDGE_PROTOCOL, DesktopBridgeClient } from "../src/kernel/desktop-bridge.ts";
import {
  MAX_SANDBOX_MESSAGES_PER_SEC,
  MAX_SANDBOX_PORT_FRAME_BYTES,
  SandboxFramePool,
  exceedsUtf8ByteLimit,
  mountSandboxEsmSurface,
} from "../src/kernel/plugin-sandbox-host.ts";

function makeFakeSandboxEnvironment() {
  const winListeners = new Map();
  const win = {
    addEventListener(type, fn) {
      const arr = winListeners.get(type) ?? [];
      arr.push(fn);
      winListeners.set(type, arr);
    },
    removeEventListener(type, fn) {
      const arr = winListeners.get(type) ?? [];
      winListeners.set(
        type,
        arr.filter(f => f !== fn),
      );
    },
    dispatchMessage(ev) {
      for (const fn of [...(winListeners.get("message") ?? [])]) {
        fn(ev);
      }
    },
    get listenerCount() {
      return (winListeners.get("message") ?? []).length;
    },
  };

  const createEl = tag => {
    const tagUpper = String(tag).toUpperCase();
    const childSentMessages = [];
    const contentWindow =
      tagUpper === "IFRAME"
        ? {
            sent: childSentMessages,
            postMessage(data, targetOrigin, transfer) {
              childSentMessages.push({ data, targetOrigin, transfer });
            },
          }
        : null;
    const el = {
      tagName: tagUpper,
      className: "",
      textContent: "",
      src: "",
      hidden: false,
      disabled: false,
      dataset: {},
      attributes: new Map(),
      listeners: new Map(),
      children: [],
      parentElement: null,
      ownerDocument: null,
      contentWindow,
      setAttribute(k, v) {
        this.attributes.set(k, String(v));
      },
      getAttribute(k) {
        return this.attributes.get(k) ?? null;
      },
      addEventListener(type, fn) {
        const arr = this.listeners.get(type) ?? [];
        arr.push(fn);
        this.listeners.set(type, arr);
      },
      removeEventListener(type, fn) {
        const arr = this.listeners.get(type) ?? [];
        this.listeners.set(
          type,
          arr.filter(f => f !== fn),
        );
      },
      dispatch(type, ev = {}) {
        for (const fn of [...(this.listeners.get(type) ?? [])]) {
          fn({ preventDefault() {}, ...ev });
        }
      },
      appendChild(child) {
        if (child.parentElement) child.remove();
        child.parentElement = this;
        this.children.push(child);
        return child;
      },
      append(...nodes) {
        for (const n of nodes) this.appendChild(n);
      },
      remove() {
        if (!this.parentElement) return;
        const idx = this.parentElement.children.indexOf(this);
        if (idx >= 0) this.parentElement.children.splice(idx, 1);
        this.parentElement = null;
      },
      replaceChildren(...nodes) {
        for (const c of this.children) c.parentElement = null;
        this.children = [];
        this.append(...nodes);
      },
      click() {
        if (this.disabled) return;
        this.dispatch("click");
      },
    };
    return el;
  };

  const doc = {
    createElement(tag) {
      const el = createEl(tag);
      el.ownerDocument = doc;
      return el;
    },
  };
  return { doc, win };
}

function findAll(node, predicate, out = []) {
  if (predicate(node)) out.push(node);
  for (const child of node.children ?? []) {
    findAll(child, predicate, out);
  }
  return out;
}

const DEFAULT_LABELS = {
  capacityReached: "Tab limit of 4 active sandbox surfaces reached.",
  initTimeout: "Surface did not initialize",
  navigationBlocked: "Surface terminated: unexpected navigation blocked",
  retryMount: "Retry Mount",
  closeSurface: "Close",
  confirmReadPrompt: p => `Allow read (${p})?`,
  allowRead: "Allow Read",
  denyRead: "Deny",
};

function completeHandshake(win, iframe) {
  const url = new URL(iframe.src, "http://127.0.0.1:8787");
  assert.equal(url.search, "", "sandbox iframe src must use URL fragment so HttpServer asset GET succeeds");
  const params = new URLSearchParams(url.hash.startsWith("#") ? url.hash.slice(1) : url.search);
  const instanceId = params.get("instance");
  const nonce = params.get("nonce");
  iframe.dispatch("load");
  win.dispatchMessage({
    source: iframe.contentWindow,
    origin: "null",
    data: { type: "rsi.sandbox.hello", version: 1, instanceId, nonce },
  });
  assert.equal(iframe.contentWindow.sent.length, 1);
  const initMsg = iframe.contentWindow.sent[0];
  assert.equal(initMsg.data.type, "rsi.sandbox.init");
  assert.equal(initMsg.data.instanceId, instanceId);
  assert.equal(initMsg.data.nonce, nonce);
  const port2 = initMsg.transfer[0];
  assert.ok(port2);
  return { instanceId, nonce, port2 };
}

test("DesktopBridgeClient enforces top-frame __RSI_DESKTOP_INVOKE__ closure and refuses child-frame desktop claims", async () => {
  const origWindow = globalThis.window;
  const invokedPayloads = [];
  try {
    const topObj = {};
    globalThis.window = Object.assign(topObj, {
      top: topObj,
      __RSI_DESKTOP_INVOKE__: async payload => {
        invokedPayloads.push(JSON.parse(payload));
        return { ok: true };
      },
      addEventListener() {},
      removeEventListener() {},
    });
    const topBridge = new DesktopBridgeClient();
    assert.equal(topBridge.isDesktop, true);
    await topBridge.copyText("top-frame-secret-ok");
    assert.equal(invokedPayloads.length, 1);
    assert.deepEqual(invokedPayloads[0].protocol, DESKTOP_BRIDGE_PROTOCOL);
    assert.equal(invokedPayloads[0].operation.kind, "clipboard");

    // Raw Tauri internals WITHOUT the injected top-frame closure must NOT claim Desktop authority!
    globalThis.window = Object.assign({}, {
      __TAURI_INTERNALS__: { invoke: async () => ({ ok: true }) },
    });
    assert.equal(new DesktopBridgeClient().isDesktop, false);

    // Simulate a child frame (`window !== window.top`): must NEVER claim Desktop authority!
    globalThis.window = {
      top: topObj,
      __RSI_DESKTOP_INVOKE__: async () => {
        throw new Error("must never be called from child frame");
      },
    };
    const childBridge = new DesktopBridgeClient();
    assert.equal(childBridge.isDesktop, false);
  } finally {
    globalThis.window = origWindow;
  }
});

test("SandboxFrameHost enforces zero-TextEncoder UTF-8 bounds, <=4 active frame pool, 15s timeout + retry, navigation kill, >64KiB/rate/capability kills, and one-time workspace_read_text confirmation", async t => {
  const { doc, win } = makeFakeSandboxEnvironment();
  const pool = new SandboxFramePool(4);
  const readCalls = [];

  const makeCallbacks = () => ({
    isActionValid: () => true,
    prefillPrompt: () => {},
    openDiff: async () => {},
    copyText: async () => {},
    readWorkspaceText: async path => {
      readCalls.push(path);
      return { path, text: `content:${path}`, truncated: false };
    },
    onCloseRequest: () => {},
  });

  // 1. Zero-allocation UTF-8 byte-limit checks (ASCII, 3-byte CJK, 4-byte emoji surrogates, exact 64 KiB boundary)
  assert.equal(exceedsUtf8ByteLimit("a".repeat(MAX_SANDBOX_PORT_FRAME_BYTES), MAX_SANDBOX_PORT_FRAME_BYTES), false);
  assert.equal(exceedsUtf8ByteLimit("a".repeat(MAX_SANDBOX_PORT_FRAME_BYTES + 1), MAX_SANDBOX_PORT_FRAME_BYTES), true);
  assert.equal(exceedsUtf8ByteLimit("界".repeat(21_845) + "a", MAX_SANDBOX_PORT_FRAME_BYTES), false);
  assert.equal(exceedsUtf8ByteLimit("界".repeat(21_845) + "ab", MAX_SANDBOX_PORT_FRAME_BYTES), true);
  assert.equal(exceedsUtf8ByteLimit("🦀".repeat(16_384), MAX_SANDBOX_PORT_FRAME_BYTES), false);
  assert.equal(exceedsUtf8ByteLimit("🦀".repeat(16_384) + "a", MAX_SANDBOX_PORT_FRAME_BYTES), true);

  for (const text of ["\ud800", "\udc00", "\ud800\ud800\udc00", "Aü中🌿"]) {
    const size = Buffer.byteLength(text);
    assert.equal(exceedsUtf8ByteLimit(text, size), false);
    assert.equal(exceedsUtf8ByteLimit(text, size - 1), true);
  }

  let textEncoderCalls = 0;
  const origEncode = TextEncoder.prototype.encode;
  TextEncoder.prototype.encode = function (...args) {
    textEncoderCalls += 1;
    return origEncode.apply(this, args);
  };
  try {
  // 2. Child-first single-use handshake + one-time `workspace_read_text` confirmation (`P1-2` & `P1-4`)
  const c1 = doc.createElement("div");
  const m1 = mountSandboxEsmSurface({
    doc,
    win,
    container: c1,
    pool,
    requireReadConfirmation: true,
    spec: {
      revision: 1,
      title: "Inspector 1",
      moduleJs: "export function render() {}",
      capabilities: ["workspace_read_text"],
      theme: "dark",
    },
    callbacks: makeCallbacks(),
    labels: DEFAULT_LABELS,
  });
  const iframe1 = findAll(c1, n => n.tagName === "IFRAME")[0];
  assert.equal(iframe1.getAttribute("sandbox"), "allow-scripts");
  assert.equal(iframe1.getAttribute("referrerpolicy"), "no-referrer");

  // Wrong origin or wrong nonce hello must be ignored!
  win.dispatchMessage({
    source: iframe1.contentWindow,
    origin: "http://127.0.0.1:8787",
    data: { type: "rsi.sandbox.hello", version: 1, instanceId: "x", nonce: "y" },
  });
  assert.equal(iframe1.contentWindow.sent.length, 0);

  const { instanceId, nonce, port2 } = completeHandshake(win, iframe1);
  // Duplicate hello after single-use consumption must be ignored (listener already removed)!
  assert.equal(win.listenerCount, 0);
  win.dispatchMessage({
    source: iframe1.contentWindow,
    origin: "null",
    data: { type: "rsi.sandbox.hello", version: 1, instanceId, nonce },
  });
  assert.equal(iframe1.contentWindow.sent.length, 1);

  const portReplies = [];
  port2.onmessage = ev => {
    portReplies.push(JSON.parse(ev.data));
  };
  await t.waitFor(() => assert.ok(portReplies.length));
  assert.equal(portReplies[0]?.type, "mount");

  port2.postMessage(JSON.stringify({ type: "ready", revision: 1 }));
  await t.waitFor(() => assert.ok(iframe1.dataset.sandboxReady === "true"));
  assert.equal(iframe1.dataset.sandboxReady, "true");

  // Request workspace_read_text -> pauses at operator confirmation! Deny first, then Allow!
  port2.postMessage(
    JSON.stringify({
      type: "rpc",
      id: 1,
      method: "workspace_read_text",
      params: { path: "README.md" },
    }),
  );
  await t.waitFor(() => assert.ok(findAll(c1, n => n.dataset?.action === "deny-sandbox-read").length));
  assert.equal(readCalls.length, 0, "must not read workspace file before operator confirmation");
  const denyBtn = findAll(c1, n => n.dataset?.action === "deny-sandbox-read")[0];
  const oldAllow = findAll(c1, n => n.dataset?.action === "confirm-sandbox-read")[0];
  assert.ok(denyBtn);
  denyBtn.click();
  await t.waitFor(() => assert.ok(portReplies.some(m => m.id === 1)));
  const deniedReply = portReplies.find(m => m.type === "rpc_result" && m.id === 1);
  assert.equal(deniedReply.ok, false);
  assert.equal(deniedReply.error.code, "permission_denied");

  // Second request -> operator clicks Allow Read -> resolves AND subsequent read on same mount needs no second prompt!
  port2.postMessage(
    JSON.stringify({
      type: "rpc",
      id: 2,
      method: "workspace_read_text",
      params: { path: "README.md" },
    }),
  );
  await t.waitFor(() => assert.ok(findAll(c1, n => n.dataset?.action === "confirm-sandbox-read").length));
  const allowBtn = findAll(c1, n => n.dataset?.action === "confirm-sandbox-read")[0];
  oldAllow.click();
  denyBtn.click();
  assert.equal(findAll(c1, n => n.dataset?.action === "confirm-sandbox-read")[0], allowBtn,
    "neither button of the rejected prompt can settle its replacement");
  allowBtn.click();
  await t.waitFor(() => assert.ok(portReplies.some(m => m.id === 2)));
  const okReply2 = portReplies.find(m => m.type === "rpc_result" && m.id === 2);
  assert.equal(okReply2.ok, true);
  assert.equal(okReply2.result.text, "content:README.md");

  port2.postMessage(
    JSON.stringify({
      type: "rpc",
      id: 3,
      method: "workspace_read_text",
      params: { path: "Cargo.toml" },
    }),
  );
  await t.waitFor(() => assert.ok(portReplies.some(m => m.id === 3)));
  const okReply3 = portReplies.find(m => m.type === "rpc_result" && m.id === 3);
  assert.equal(okReply3.ok, true);
  assert.deepEqual(readCalls, ["README.md", "Cargo.toml"]);

  iframe1.dispatch("load");
  const diagnostic = findAll(c1, n => n.dataset?.action === "retry-sandbox")[0];
  diagnostic.click();
  const retried = findAll(c1, n => n.tagName === "IFRAME")[0];
  const renewed = completeHandshake(win, retried).port2;
  iframe1.dispatch("load");
  assert.equal(findAll(c1, n => n.tagName === "IFRAME")[0], retried);
  const replies = [];
  renewed.onmessage = event => replies.push(JSON.parse(event.data));
  for (const id of [4, 5]) {
    renewed.postMessage(JSON.stringify({ type: "rpc", id, method: "workspace_read_text", params: {path: "src/" + id} }));
  }
  renewed.postMessage(JSON.stringify({type: "ready"}));
  await t.waitFor(() => assert.equal(retried.dataset.sandboxReady, "true"));
  const deny = findAll(c1, n => n.dataset?.action === "deny-sandbox-read");
  assert.equal(deny.length, 1, "a fresh mount needs one new decision for concurrent reads");
  deny[0].click();
  await t.waitFor(() => assert.equal(replies.filter(m => m.error?.code === "permission_denied").length, 2));
  assert.deepEqual(readCalls, ["README.md", "Cargo.toml"]);
  renewed.close();

  // 3. Per-tab <= 4 active frame cap + Retry Mount once slot frees (`P1-3`)
  const extraMounts = [];
  for (let i = 2; i <= 4; i += 1) {
    const ci = doc.createElement("div");
    extraMounts.push(
      mountSandboxEsmSurface({
        doc,
        win,
        container: ci,
        pool,
        requireReadConfirmation: true,
        spec: {
          revision: 1,
          title: `Frame ${i}`,
          moduleJs: "export function render() {}",
          capabilities: [],
          theme: "light",
        },
        callbacks: makeCallbacks(),
        labels: DEFAULT_LABELS,
      }),
    );
  }
  assert.equal(pool.activeCount, 4);

  const c5 = doc.createElement("div");
  const m5 = mountSandboxEsmSurface({
    doc,
    win,
    container: c5,
    pool,
    requireReadConfirmation: true,
    spec: {
      revision: 1,
      title: "Frame 5 Overflow",
      moduleJs: "export function render() {}",
      capabilities: [],
      theme: "light",
    },
    callbacks: makeCallbacks(),
    labels: DEFAULT_LABELS,
  });
  assert.equal(findAll(c5, n => n.dataset?.sandboxState === "capacity_exceeded").length, 1);
  extraMounts.pop().dispose();
  assert.equal(pool.activeCount, 3);
  const retry = findAll(c5, n => n.dataset?.action === "retry-sandbox")[0];
  retry.click();
  const replacement = findAll(c5, n => n.tagName === "IFRAME")[0];
  retry.click();
  assert.equal(findAll(c5, n => n.tagName === "IFRAME")[0], replacement,
    "retry belongs to a single diagnostic");
  assert.equal(findAll(c5, n => n.tagName === "IFRAME").length, 1);
  assert.equal(pool.activeCount, 4);
  m5.dispose();
  for (const em of extraMounts) em.dispose();
  m1.dispose();
  port2.close();
  assert.equal(pool.activeCount, 0);

  // 4. Async init timeout -> Retry Mount (`P1-2` / `P1-3`)
  const cTimeout = doc.createElement("div");
  const mTimeout = mountSandboxEsmSurface({
    doc,
    win,
    container: cTimeout,
    pool,
    requireReadConfirmation: true,
    initTimeoutMs: 25,
    spec: {
      revision: 1,
      title: "Slow Surface",
      moduleJs: "export function render() {}",
      capabilities: [],
      theme: "light",
    },
    callbacks: makeCallbacks(),
    labels: DEFAULT_LABELS,
  });
  await new Promise(r => setTimeout(r, 45));
  assert.equal(findAll(cTimeout, n => n.dataset?.sandboxState === "init_timeout").length, 1);
  assert.equal(pool.activeCount, 0, "timed-out frame must release its pool slot immediately");
  mTimeout.dispose();

  // 5. Post-bootstrap navigation `load` #2 watchdog kill (`P1-4`)
  const cNav = doc.createElement("div");
  const mNav = mountSandboxEsmSurface({
    doc,
    win,
    container: cNav,
    pool,
    requireReadConfirmation: true,
    spec: {
      revision: 1,
      title: "Self Navigating",
      moduleJs: "export function render() {}",
      capabilities: [],
      theme: "light",
    },
    callbacks: makeCallbacks(),
    labels: DEFAULT_LABELS,
  });
  const navIframe = findAll(cNav, n => n.tagName === "IFRAME")[0];
  const { port2: navPort } = completeHandshake(win, navIframe);
  navIframe.dispatch("load"); // Second load event -> self-navigation!
  assert.equal(findAll(cNav, n => n.tagName === "IFRAME").length, 0);
  assert.equal(findAll(cNav, n => n.dataset?.sandboxState === "navigation_blocked").length, 1);
  navPort.close();
  mNav.dispose();

  // 6. Oversized >64 KiB frame, undeclared capability, and >32 msg/s rate limit kills!
  const cOver = doc.createElement("div");
  const mOver = mountSandboxEsmSurface({
    doc,
    win,
    container: cOver,
    pool,
    requireReadConfirmation: true,
    spec: {
      revision: 1,
      title: "Oversized",
      moduleJs: "export function render() {}",
      capabilities: [],
      theme: "light",
    },
    callbacks: makeCallbacks(),
    labels: DEFAULT_LABELS,
  });
  const { port2: overPort } = completeHandshake(
    win,
    findAll(cOver, n => n.tagName === "IFRAME")[0],
  );
  overPort.postMessage("x".repeat(MAX_SANDBOX_PORT_FRAME_BYTES + 10));
  await new Promise(r => setTimeout(r, 15));
  assert.equal(findAll(cOver, n => n.dataset?.sandboxState === "oversized_frame").length, 1);
  overPort.close();
  mOver.dispose();

  const cUndec = doc.createElement("div");
  const mUndec = mountSandboxEsmSurface({
    doc,
    win,
    container: cUndec,
    pool,
    requireReadConfirmation: true,
    spec: {
      revision: 1,
      title: "Undeclared",
      moduleJs: "export function render() {}",
      capabilities: [],
      theme: "light",
    },
    callbacks: makeCallbacks(),
    labels: DEFAULT_LABELS,
  });
  const { port2: undecPort } = completeHandshake(
    win,
    findAll(cUndec, n => n.tagName === "IFRAME")[0],
  );
  undecPort.postMessage(JSON.stringify({ type: "rpc", id: 1, method: "copy_text", params: { text: "x" } }));
  await new Promise(r => setTimeout(r, 15));
  assert.equal(
    findAll(cUndec, n => n.dataset?.sandboxState === "undeclared_capability").length,
    1,
  );
  undecPort.close();
  mUndec.dispose();

  const cRate = doc.createElement("div");
  const mRate = mountSandboxEsmSurface({
    doc,
    win,
    container: cRate,
    pool,
    requireReadConfirmation: true,
    spec: {
      revision: 1,
      title: "Flood",
      moduleJs: "export function render() {}",
      capabilities: [],
      theme: "light",
    },
    callbacks: makeCallbacks(),
    labels: DEFAULT_LABELS,
  });
  const { port2: ratePort } = completeHandshake(
    win,
    findAll(cRate, n => n.tagName === "IFRAME")[0],
  );
  for (let i = 0; i < MAX_SANDBOX_MESSAGES_PER_SEC + 5; i += 1) {
    ratePort.postMessage(JSON.stringify({ type: "ready", revision: 1 }));
  }
  await new Promise(r => setTimeout(r, 20));
  assert.equal(findAll(cRate, n => n.dataset?.sandboxState === "rate_limited").length, 1);
  ratePort.close();
  mRate.dispose();
  assert.equal(textEncoderCalls, 0, "SandboxFrameHost must never call TextEncoder.encode on MessagePort frames");
  } finally {
    TextEncoder.prototype.encode = origEncode;
  }
});
