import assert from "node:assert/strict";
import test from "node:test";
import { pluginDockKey } from "../src/kernel/dockkit.ts";
import { SESSION_SURFACES_API, WorkbenchController } from "../src/models/session-store.ts";
import { SESSION_SURFACE_PLUGIN_ID } from "../src/plugins/session-surfaces-view.ts";
import { mountWorkbenchApp } from "../src/plugins/workbench-view.ts";

function makeFakeDocument() {
  const createEl = tag => {
    const el = {
      tagName: String(tag).toUpperCase(),
      className: "",
      id: "",
      title: "",
      textContent: "",
      value: "",
      type: "",
      name: "",
      rows: 0,
      disabled: false,
      selected: false,
      hidden: false,
      open: false,
      dataset: {},
      attributes: new Map(),
      listeners: new Map(),
      children: [],
      parentElement: null,
      ownerDocument: null,
      scrollHeight: 0,
      scrollTop: 0,
      clientHeight: 0,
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
        for (const fn of this.listeners.get(type) ?? []) {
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
      insertBefore(node, ref) {
        if (node.parentElement) node.remove();
        node.parentElement = this;
        const idx = ref ? this.children.indexOf(ref) : -1;
        if (idx >= 0) this.children.splice(idx, 0, node);
        else this.children.push(node);
        return node;
      },
      replaceWith(nextNode) {
        if (!this.parentElement) return;
        const parent = this.parentElement;
        const idx = parent.children.indexOf(this);
        if (nextNode.parentElement) nextNode.remove();
        nextNode.parentElement = parent;
        if (idx >= 0) parent.children.splice(idx, 1, nextNode);
        this.parentElement = null;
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
      querySelector() {
        return null;
      },
      get firstChild() {
        return this.children[0] ?? null;
      },
      get nextSibling() {
        if (!this.parentElement) return null;
        const idx = this.parentElement.children.indexOf(this);
        return idx >= 0 ? (this.parentElement.children[idx + 1] ?? null) : null;
      },
      focus() {},
      click() {
        if (this.disabled) return;
        this.dispatch("click");
      },
      requestSubmit() {
        this.dispatch("submit");
      },
    };
    return el;
  };

  const doc = {
    documentElement: { lang: "en" },
    createElement(tag) {
      const el = createEl(tag);
      el.ownerDocument = doc;
      return el;
    },
    createTextNode(text) {
      const tn = createEl("#text");
      tn.textContent = String(text);
      tn.ownerDocument = doc;
      return tn;
    },
  };
  const root = doc.createElement("div");
  return { doc, root };
}

function findAll(node, predicate, out = []) {
  if (predicate(node)) out.push(node);
  for (const child of node.children ?? []) {
    findAll(child, predicate, out);
  }
  return out;
}

test("Declarative SessionSurfaces live observation, action interpolation, revision replace, close dismiss, and cold history non-resurrection", async () => {
  const { root } = makeFakeDocument();
  const subscriptions = new Map();
  const calls = [];
  const copiedTexts = [];

  const mockMux = {
    connected: true,
    hostEpoch: "epoch_test",
    onStatusChange() {
      return () => {};
    },
    async connect() {},
    close() {},
    async ensureHostEpoch() {
      return "epoch_test";
    },
    async callRaw() {
      return { jsonBytes: new Uint8Array([1, 2, 3]) };
    },
    async call(path, req) {
      calls.push({ path, req });
      if (path.endsWith("/session/history/7/read")) {
        if (req?.target?.session_id === "sess_cold") {
          return {
            durable_seq: 4,
            facts: [
              {
                seq: 1,
                body: {
                  type: "tool_intent",
                  turn_id: "turn_hist",
                  effect_id: "eff_decl",
                  name: "ui_mount",
                  arguments: {
                    surface_id: "hist_card",
                    slot: "transcript_card",
                    kind: "declarative",
                    view: {
                      title: "Archived Summary",
                      elements: [
                        { kind: "text", text: "Saved read-only snapshot" },
                        { kind: "button", action: "run", label: "Archived Action", value: null },
                      ],
                    },
                    actions: {
                      run: { kind: "prefill_prompt", template: "should never fire" },
                    },
                  },
                },
              },
              {
                seq: 2,
                body: {
                  type: "tool_result",
                  turn_id: "turn_hist",
                  effect_id: "eff_decl",
                  result: { content: [{ type: "text", text: "{\"published\":true}" }], is_error: false },
                },
              },
              {
                seq: 3,
                body: {
                  type: "tool_intent",
                  turn_id: "turn_hist",
                  effect_id: "eff_sbx",
                  name: "ui_mount",
                  arguments: {
                    surface_id: "hist_sbx",
                    slot: "right_dock_tab",
                    kind: "sandbox_esm",
                    title: "Historical Chart",
                    module_js: "export function render() {}",
                  },
                },
              },
              {
                seq: 4,
                body: {
                  type: "tool_result",
                  turn_id: "turn_hist",
                  effect_id: "eff_sbx",
                  result: { content: [{ type: "text", text: "{\"published\":true}" }], is_error: false },
                },
              },
            ],
          };
        }
        return { durable_seq: 0, facts: [] };
      }
      return {};
    },
    subscribe(path, req, handlers) {
      subscriptions.set(path, { req, handlers });
      return () => {
        subscriptions.delete(path);
      };
    },
  };

  const mockBridge = {
    isDesktop: false,
    bindLifecycle() {
      return () => {};
    },
    onBeforeClose() {
      return () => {};
    },
    async copyText(text) {
      copiedTexts.push(text);
    },
    async exportCancel() {},
  };

  const controller = new WorkbenchController(mockMux);
  const app = mountWorkbenchApp(root, { controller, bridge: mockBridge });

  const headerKeyA = "a".repeat(64);
  await controller.selectSession("sess_live", headerKeyA);

  const observePath = `/api/v2/${SESSION_SURFACES_API}/session-surfaces/observe/1/stream`;
  const surfaceSub = subscriptions.get(observePath);
  assert.ok(surfaceSub, "must subscribe to canonical /stream path for session-surfaces/observe/1");
  assert.equal(surfaceSub.req.session_id, "sess_live");

  // Push live right_dock_tab + transcript_card declarative surfaces!
  surfaceSub.handlers.onItem({
    session_id: "sess_live",
    sequence: 1,
    surfaces: [
      {
        surface_id: "triage_dock",
        revision: 1,
        slot: "right_dock_tab",
        payload: {
          kind: "declarative",
          view: {
            title: "Release Checklist",
            elements: [
              { kind: "field", label: "Branch", value: "main" },
              {
                kind: "input",
                name: "target_file",
                label: "Target Path",
                value: "src/lib.rs",
                multiline: false,
              },
              { kind: "button", action: "prefill", label: "Draft Fix", value: null },
              { kind: "button", action: "copy", label: "Copy Path", value: null },
              { kind: "button", action: "diff", label: "Inspect Diff", value: null },
            ],
          },
          actions: {
            prefill: { kind: "prefill_prompt", template: "Please audit {target_file} carefully" },
            copy: { kind: "copy_text", text: "file:{target_file}" },
            diff: { kind: "open_diff", path: "crates/rsi/core/src/lib.rs" },
          },
        },
      },
      {
        surface_id: "quick_summary",
        revision: 1,
        slot: "transcript_card",
        payload: {
          kind: "declarative",
          view: {
            title: "Build Status",
            elements: [
              { kind: "text", text: "All deterministic checks green." },
              { kind: "code", text: "cargo test --locked" },
            ],
          },
          actions: {},
        },
      },
    ],
  });

  // Verify right_dock_tab auto-opened its isolated peer tab!
  assert.deepEqual(app.dock.store.getSnapshot().rightTab, {
    kind: "plugin",
    key: pluginDockKey(SESSION_SURFACE_PLUGIN_ID, "triage_dock"),
  });

  // Update the input field and fire prefill_prompt + copy_text + open_diff!
  const targetInput = findAll(
    root,
    n => n.tagName === "INPUT" && n.name === "target_file",
  )[0];
  assert.ok(targetInput);
  targetInput.value = "crates/rsi/session-surfaces/src/lib.rs";
  targetInput.dispatch("input");

  const prefillBtn = findAll(root, n => n.dataset?.surfaceAction === "prefill")[0];
  assert.ok(prefillBtn);
  prefillBtn.click();

  const promptTextarea = findAll(root, n => n.tagName === "TEXTAREA" && n.name === "prompt")[0];
  assert.equal(
    promptTextarea.value,
    "Please audit crates/rsi/session-surfaces/src/lib.rs carefully",
  );

  const copyBtn = findAll(root, n => n.dataset?.surfaceAction === "copy")[0];
  copyBtn.click();
  await Promise.resolve();
  assert.deepEqual(copiedTexts, ["file:crates/rsi/session-surfaces/src/lib.rs"]);

  const diffBtn = findAll(root, n => n.dataset?.surfaceAction === "diff")[0];
  diffBtn.click();
  assert.deepEqual(app.dock.store.getSnapshot().rightTab, { kind: "builtin", tab: "review" });

  // Verify transcript_card rendered above composer and outer Host Close dismisses rev 1,
  // while rev 2 re-mounts cleanly!
  let stripCards = findAll(root, n => n.dataset?.surfaceId === "quick_summary");
  assert.equal(stripCards.length, 1);
  const closeStripBtn = findAll(stripCards[0], n => n.dataset?.action === "close-surface")[0];
  closeStripBtn.click();
  assert.equal(findAll(root, n => n.dataset?.surfaceId === "quick_summary").length, 0);

  surfaceSub.handlers.onItem({
    session_id: "sess_live",
    sequence: 2,
    surfaces: [
      {
        surface_id: "quick_summary",
        revision: 2,
        slot: "transcript_card",
        payload: {
          kind: "declarative",
          view: {
            title: "Build Status Updated",
            elements: [{ kind: "text", text: "Revision 2 active." }],
          },
          actions: {},
        },
      },
    ],
  });
  stripCards = findAll(root, n => n.dataset?.surfaceId === "quick_summary");
  assert.equal(stripCards.length, 1);
  assert.equal(stripCards[0].dataset.surfaceRevision, "2");

  // Switch to cold historical session: liveSurfaces MUST reset to empty, never auto-spawning
  // live surfaces or iframes from history!
  await controller.selectSession("sess_cold", "b".repeat(64));
  assert.equal(controller.store.getSnapshot().liveSurfaces.length, 0);
  assert.equal(findAll(root, n => n.dataset?.surfaceId === "quick_summary").length, 0);
  assert.equal(findAll(root, n => n.tagName === "IFRAME").length, 0);

  // Switch to Trajectory mode: historical declarative UiView renders read-only (disabled buttons),
  // and historical sandbox_esm renders inert placeholder without iframe!
  controller.store.setState(s => ({ ...s, viewMode: "trajectory" }));
  const histDecl = findAll(root, n => n.dataset?.historicalSurfaceId === "hist_card")[0];
  assert.ok(histDecl);
  const histBtn = findAll(histDecl, n => n.dataset?.surfaceAction === "run")[0];
  assert.equal(histBtn.disabled, true);
  histBtn.click();
  assert.notEqual(promptTextarea.value, "should never fire");

  const histSbx = findAll(root, n => n.dataset?.historicalSurfaceId === "hist_sbx")[0];
  assert.ok(histSbx);
  assert.equal(histSbx.dataset.historicalSurfaceKind, "sandbox_esm");
  assert.equal(findAll(root, n => n.tagName === "IFRAME").length, 0);

  app.dispose();
});

test("Draft session surface stream NotFound re-subscribes automatically once submitPrompt materializes durable session", async () => {
  let materialized = false;
  const surfaceSubscriptions = [];
  const encoder = new TextEncoder();

  const mockMux = {
    connected: true,
    hostEpoch: "epoch_draft",
    deviceId: "dev_1",
    onStatusChange() {
      return () => {};
    },
    async connect() {},
    close() {},
    async callRaw(path) {
      if (path.includes("/session/attach/")) {
        return {
          jsonBytes: encoder.encode(JSON.stringify({ session_id: "sess_draft_1" })),
          binaryBytes: new Uint8Array(0),
        };
      }
      return { jsonBytes: new Uint8Array(0), binaryBytes: new Uint8Array(0) };
    },
    async call(path) {
      if (path.includes("/session/submit/")) {
        materialized = true;
        return {};
      }
      if (path.includes("/session/history/")) {
        return { body: { facts: [], durable_fact_seq: 0 } };
      }
      return {};
    },
    subscribe(path, payload, handlers) {
      if (path === `/api/v2/${SESSION_SURFACES_API}/session-surfaces/observe/1/stream`) {
        const rec = { payload, handlers, closed: false };
        surfaceSubscriptions.push(rec);
        if (!materialized) {
          handlers.onError?.(new Error("session_not_found"));
        }
        return () => {
          rec.closed = true;
        };
      }
      return () => {};
    },
  };

  const controller = new WorkbenchController(mockMux);
  await controller.selectSession("sess_draft_1", null);
  assert.equal(surfaceSubscriptions.length, 1);

  await controller.submitPrompt("Mount a live checklist");
  assert.equal(surfaceSubscriptions.length, 2);

  surfaceSubscriptions[1].handlers.onItem({
    session_id: "sess_draft_1",
    sequence: 1,
    surfaces: [
      {
        surface_id: "first_turn_card",
        revision: 1,
        slot: "transcript_card",
        payload: {
          kind: "declarative",
          view: { title: "First Turn Surface", elements: [{ kind: "text", text: "Mounted!" }] },
          actions: {},
        },
      },
    ],
  });
  assert.equal(controller.store.getSnapshot().liveSurfaces.length, 1);
  assert.equal(controller.store.getSnapshot().liveSurfaces[0].surface_id, "first_turn_card");
  controller.dispose();
});
