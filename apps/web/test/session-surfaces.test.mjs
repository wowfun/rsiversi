import assert from "node:assert/strict";
import test from "node:test";
import { createStore } from "../src/kernel/store.ts";
import { createGoalBar } from "../src/plugins/goal-bar.ts";
import { createDockStore } from "../src/kernel/dockkit.ts";
import { setLocale } from "../src/kernel/i18n.ts";
import { SESSION_SURFACES_API, WorkbenchController } from "../src/models/session-store.ts";
import {
  executeSurfaceAction,
  interpolateSurfaceTemplate,
} from "../src/plugins/session-surfaces-view.ts";

test("an empty Goal projection leaves the dock unmounted until a goal or editor is shown", () => {
  const idle = () => assert.fail("an idle Goal created a view or activation stream");
  const bar = createGoalBar({createElement:idle}, {subscribe:idle}, {register:idle}, idle);
  const first = createStore(null);
  bar.bind({target:"first", goal:first});
  bar.localize();
  bar.bind({target:"second", goal:createStore(null)});
  first.setState({value:{id:"retired", phase:"active"}});
  bar.dispose();
});

test("interpolateSurfaceTemplate and executeSurfaceAction interpolate bounded fields and gate diff review on active session", async () => {
  setLocale("en");
  const fields = new Map([
    ["target_file", "crates/rsi/session-surfaces/src/lib.rs"],
    ["unused", "ignored"],
  ]);
  assert.equal(
    interpolateSurfaceTemplate("Audit {target_file} ({missing})", fields),
    "Audit crates/rsi/session-surfaces/src/lib.rs ()",
  );
  const huge = new Map([["blob", "x".repeat(80_000)]]);
  assert.equal(interpolateSurfaceTemplate("{blob}", huge).length, 65_536);

  const copied = [];
  const diffCalls = [];
  const controller = new WorkbenchController({
    connected: false,
    hostEpoch: "ep",
    onStatusChange: () => () => {},
    connect: async () => {},
    close: () => {},
    call: async (path, req) => {
      diffCalls.push({ path, req });
      return {};
    },
    subscribe: () => () => {},
  });
  const dock = createDockStore(1440);
  const bridge = {
    isDesktop: false,
    bindLifecycle: () => () => {},
    onBeforeClose: () => () => {},
    copyText: async text => {
      copied.push(text);
    },
    exportCancel: async () => {},
  };

  await executeSurfaceAction(
    { kind: "prefill_prompt", template: "Fix {target_file}" },
    fields,
    { controller, dock, bridge },
  );
  assert.equal(
    controller.store.getSnapshot().composerPrefill?.text,
    "Fix crates/rsi/session-surfaces/src/lib.rs",
  );

  await executeSurfaceAction(
    { kind: "copy_text", text: "path:{target_file}" },
    fields,
    { controller, dock, bridge },
  );
  assert.deepEqual(copied, ["path:crates/rsi/session-surfaces/src/lib.rs"]);

  // Without an active session, `open_diff` surfaces a deterministic error without opening Review tab
  await executeSurfaceAction(
    { kind: "open_diff", path: "README.md" },
    fields,
    { controller, dock, bridge },
  );
  assert.match(String(controller.store.getSnapshot().lastError), /session/i);

  controller.store.setState(s => ({ ...s, activeSessionId: "sess_1", lastError: null }));
  await executeSurfaceAction(
    { kind: "open_diff", path: "README.md" },
    fields,
    { controller, dock, bridge },
  );
  assert.deepEqual(dock.store.getSnapshot().rightTab, { kind: "builtin", tab: "review" });
  controller.dispose();
});

test("WorkbenchController tracks live SessionSurfaces over observe/1, resets on cold historical sessions while projecting historicalSurface summaries, and re-subscribes after draft materialization", async () => {
  let materialized = false;
  const surfaceSubscriptions = [];

  const mockMux = {
    connected: true,
    hostEpoch: "epoch_surf",
    deviceId: "dev_1",
    onStatusChange() {
      return () => {};
    },
    async connect() {},
    close() {},
    async call(path, req) {
      if (path.includes("/session/submit/")) {
        materialized = true;
        return {};
      }
      if (path.includes("/session/conversation-history/")) {
        const target = req.target;
        if (target === "sess_cold") {
          return {target, body:{
            durable_control_seq: 0,
            durable_seq: 4,
            running: false,
            entries: [
              {
                id: "tool-2",
                role: "tool",
                turn_id: "turn_hist",
                effect_id: "eff_decl",
                fact_seq: 2,
                text: "",
                tool_name: "ui_mount",
                tool_result: { content: [{ type: "text", text: "{\"published\":true}" }], is_error: false },
                historical_surface: {
                  kind: "declarative",
                  surfaceId: "hist_card",
                  view: {
                    title: "Archived Summary",
                    elements: [{ kind: "text", text: "Saved read-only snapshot" }],
                  },
                },
              },
              {
                id: "tool-4",
                role: "tool",
                turn_id: "turn_hist",
                effect_id: "eff_sbx",
                fact_seq: 4,
                text: "",
                tool_name: "ui_mount",
                tool_result: { content: [{ type: "text", text: "{\"published\":true}" }], is_error: false },
                historical_surface: {
                  kind: "sandbox_esm",
                  surfaceId: "hist_sbx",
                  title: "Historical Chart",
                },
              },
            ],
          }};
        }
        return { target, body: { entries: [], durable_control_seq: 0, durable_seq: 0, running: false } };
      }
      return {};
    },
    subscribe(path, payload, handlers) {
      if (path === `/api/v2/${SESSION_SURFACES_API}/session-surfaces/observe/1/stream`) {
        const rec = { payload, handlers, closed: false };
        surfaceSubscriptions.push(rec);
        if (payload.session_id === "sess_draft_1" && !materialized) {
          queueMicrotask(() => handlers.onError?.(new Error("session_not_found")));
        }
        return () => {
          rec.closed = true;
        };
      }
      return () => {};
    },
  };

  const controller = new WorkbenchController(mockMux);

  // Draft session fails initial observe/1 with NotFound, then re-subscribes once submitPrompt materializes!
  await controller.selectSession("sess_draft_1");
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

  const handlers = surfaceSubscriptions[1].handlers;
  const current = controller.store.getSnapshot();
  handlers.onItem({session_id:"another", sequence:2, surfaces:[]});
  assert.equal(controller.store.getSnapshot(), current);
  handlers.onItem({session_id:"sess_draft_1", sequence:2, surfaces:"not an array"});
  assert.deepEqual(controller.store.getSnapshot().liveSurfaces, []);
  handlers.onItem({session_id:"sess_draft_1", sequence:3, surfaces:current.liveSurfaces});
  assert.deepEqual(controller.store.getSnapshot().liveSurfaces, current.liveSurfaces);
  handlers.onEnd();
  const ended = controller.store.getSnapshot();
  assert.deepEqual(ended.liveSurfaces, []);
  handlers.onItem({session_id:"sess_draft_1", sequence:3, surfaces:current.liveSurfaces});
  assert.equal(controller.store.getSnapshot(), ended);

  // Switching to a cold session clears liveSurfaces and projects read-only `historicalSurface` metadata onto tool entries!
  await controller.selectSession("sess_cold");
  assert.equal(controller.store.getSnapshot().liveSurfaces.length, 0);
  const toolEntries = controller.store
    .getSnapshot()
    .entries.filter(e => e.role === "tool" && e.historicalSurface);
  assert.equal(toolEntries.length, 2);
  assert.deepEqual(toolEntries[0].historicalSurface, {
    kind: "declarative",
    surfaceId: "hist_card",
    view: {
      title: "Archived Summary",
      elements: [{ kind: "text", text: "Saved read-only snapshot" }],
    },
  });
  assert.deepEqual(toolEntries[1].historicalSurface, {
    kind: "sandbox_esm",
    surfaceId: "hist_sbx",
    title: "Historical Chart",
  });

  controller.dispose();
});

test("closing or unmounting a focused surface restores keyboard focus and invalidates stale scope actions", async () => {
  setLocale("en");
  const { SlotRegistry } = await import("../src/kernel/slots.ts");
  const { createSessionSurfacesCoordinator } = await import("../src/plugins/session-surfaces-view.ts");
  const { SandboxFramePool } = await import("../src/kernel/plugin-sandbox-host.ts");

  let activeElement = null;
  let composerFocused = 0;
  const makeNode = tag => {
    const el = {
      tagName: String(tag).toUpperCase(),
      className: "",
      textContent: "",
      hidden: false,
      disabled: false,
      dataset: {},
      attributes: new Map(),
      listeners: new Map(),
      children: [],
      parentElement: null,
      ownerDocument: null,
      setAttribute(k, v) { this.attributes.set(k, String(v)); },
      getAttribute(k) { return this.attributes.get(k) ?? null; },
      addEventListener(type, fn) {
        const arr = this.listeners.get(type) ?? [];
        arr.push(fn);
        this.listeners.set(type, arr);
      },
      dispatch(type, ev = {}) {
        for (const fn of [...(this.listeners.get(type) ?? [])]) fn({ preventDefault() {}, ...ev });
      },
      appendChild(child) {
        if (child.parentElement) child.remove();
        child.parentElement = this;
        this.children.push(child);
        return child;
      },
      insertBefore(child, ref) {
        if (child.parentElement) child.remove();
        child.parentElement = this;
        const idx = ref ? this.children.indexOf(ref) : -1;
        if (idx >= 0) this.children.splice(idx, 0, child);
        else this.children.push(child);
        return child;
      },
      replaceWith(next) {
        this.parentElement.insertBefore(next, this);
        this.remove();
      },
      get childNodes() { return this.children; },
      append(...nodes) { for (const n of nodes) this.appendChild(n); },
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
      contains(target) {
        let cur = target;
        while (cur) {
          if (cur === this) return true;
          cur = cur.parentElement;
        }
        return false;
      },
      focus() { activeElement = this; },
      click() {
        if (this.disabled) return;
        this.onclick?.();
        this.dispatch("click");
      },
    };
    return el;
  };
  const composerEl = { focus() { composerFocused += 1; activeElement = composerEl; } };
  const doc = {
    get activeElement() { return activeElement; },
    createElement(tag) {
      const el = makeNode(tag);
      el.ownerDocument = doc;
      return el;
    },
    querySelector(sel) {
      return sel === '[data-composer-input]' ? composerEl : null;
    },
  };

  const prefilled = [];
  const controller = new WorkbenchController({
    connected: false,
    hostEpoch: "ep",
    onStatusChange: () => () => {},
    connect: async () => {},
    close: () => {},
    call: async () => ({}),
    subscribe: () => () => {},
  });
  controller.prefillPrompt = text => { prefilled.push(text); };
  controller.store.setState(s => ({
    ...s,
    activeSessionId: "sess_focus",
    liveSurfaces: [{
      surface_id: "card_focus",
      revision: 1,
      slot: "transcript_card",
      payload: {
        kind: "declarative",
        view: { title: "Focus Card", elements: [{ kind: "button", action: "go", label: "Run" }] },
        actions: { go: { kind: "prefill_prompt", template: "ran" } },
      },
    }],
  }));

  const slots = new SlotRegistry();
  slots.setActiveSession("sess_focus");
  const dock = createDockStore(1440);
  const cardsHost = doc.createElement("div");
  const origDoc = globalThis.document;
  globalThis.document = { documentElement: { dataset: { theme: "light" } } };
  let coordinator;
  try {
    coordinator = createSessionSurfacesCoordinator({
      doc,
      stripRoot: cardsHost,
      controller,
      slots,
      dock,
      bridge: { isDesktop: true, bindLifecycle: () => () => {}, onBeforeClose: () => () => {}, copyText: async () => {} },
      sandboxPool: new SandboxFramePool(4),
    });
    coordinator.sync();

    const findBtn = (node, pred) => {
      if (pred(node)) return node;
      for (const c of node.children ?? []) {
        const found = findBtn(c, pred);
        if (found) return found;
      }
      return null;
    };
    const runBtn = findBtn(cardsHost, n => n.dataset?.surfaceAction === "go");
    assert.ok(runBtn);
    const oldClose = findBtn(cardsHost, n => n.dataset?.action === "close-surface");
    controller.store.setState(s => ({
      ...s, liveSurfaces: [{...s.liveSurfaces[0], revision: 2}],
    }));
    coordinator.sync();
    const current = findBtn(cardsHost, n => n.dataset?.surfaceAction === "go");
    assert.notEqual(current, runBtn);
    runBtn.click();
    assert.deepEqual(prefilled, [], "the old revision cannot act in the same Session");
    oldClose.click();
    assert.equal(findBtn(cardsHost, n => n.dataset?.surfaceAction === "go"), current);
    current.click();
    assert.deepEqual(prefilled.splice(0), ["ran"]);
    current.focus();
    assert.equal(doc.activeElement, current);

    const workspacePlugin = {
      plugin_id: "workspace_card", content_sha256: "a".repeat(64), workspace_id: "workspace",
      slot: "transcript_card", payload: controller.store.getSnapshot().liveSurfaces[0].payload,
    };
    controller.store.setState(s => ({ ...s, activeWorkspaceId: "workspace", mountedWorkspacePlugins: [workspacePlugin] }));
    coordinator.sync();
    const workspaceCard = findBtn(cardsHost, n => n.dataset?.surfaceSource === "workspace");
    const workspaceRun = findBtn(workspaceCard, n => n.dataset?.surfaceAction === "go");
    workspaceRun.click();
    assert.deepEqual(prefilled.splice(0), ["ran"]);
    controller.store.setState(s => ({ ...s, mountedWorkspacePlugins: [] }));
    coordinator.sync();
    workspaceRun.click();
    assert.deepEqual(prefilled, [], "the removed plugin cannot act in the same workspace");

    slots.setActiveSession("sess_other");
    controller.store.setState(s => ({ ...s, activeSessionId: "sess_other", liveSurfaces: [] }));
    coordinator.sync();
    await Promise.resolve();
    assert.equal(composerFocused, 1, "unmounting a focused surface must return focus to composer/tab");
    assert.equal(doc.activeElement, composerEl);
    current.click();
    assert.deepEqual(prefilled, [], "stale button callback after session switch/unmount must be a no-op");
  } finally {
    coordinator?.dispose();
    controller.dispose();
    globalThis.document = origDoc;
  }
});

async function dockSurfaceProbe(state, check) {
  const { SlotRegistry } = await import("../src/kernel/slots.ts");
  const { createSessionSurfacesCoordinator } = await import("../src/plugins/session-surfaces-view.ts");
  const slots = new SlotRegistry();
  slots.setActiveSession(state.activeSessionId);
  const doc = { documentElement: { dataset: { theme: "light" } } };
  const previous = globalThis.document;
  globalThis.document = doc;
  const coordinator = createSessionSurfacesCoordinator({
    doc, stripRoot:{}, slots, dock:createDockStore(1440), bridge:{},
    controller:{store:{getSnapshot:() => state},setup:{store:{getSnapshot:() => ({allowed:true})}}},
  });
  try {
    check(coordinator.sync, id => slots.contributionsFor("sidebar.right.tab").find(item => item.id === id));
  } finally {
    coordinator.dispose();
    globalThis.document = previous;
  }
}

test("an approved stylesheet change replaces a workspace dock generation with the same module", async () => {
  let moduleReads = 0;
  const plugin = (digest, color) => ({
    workspace_id:"ws_notes", plugin_id:"notes", slot:"right_dock_tab", content_sha256:digest.repeat(64),
    payload:{kind:"sandbox_esm", title:"Notes", style_css:"p { color: " + color + "; }",
      get module_js() { moduleReads++; return "export default () => {}"; }},
  });
  const state = {activeWorkspaceId:"ws_notes", activeSessionId:null, liveSurfaces:[],
    mountedWorkspacePlugins:[plugin("a","green")]};
  await dockSurfaceProbe(state, (sync, entry) => {
    sync();
    const initial = entry("notes");
    assert.ok(initial);
    sync();
    assert.equal(entry("notes"), initial);
    state.mountedWorkspacePlugins = [plugin("b","blue")];
    sync();
    assert.notEqual(entry("notes").pluginGenerationId, initial.pluginGenerationId);
    assert.equal(moduleReads, 0);
  });
});

test("a Session dock compares module contents only across published revisions", async () => {
  let reads = 0;
  const surface = (revision, module) => ({
    surface_id:"review", slot:"right_dock_tab", revision, payload:{kind:"sandbox_esm",title:"Review",
      get module_js() { reads++; return module; }, props:{revision}, capabilities:[]},
  });
  const state = {activeWorkspaceId:null, activeSessionId:"reviewer", mountedWorkspacePlugins:[],
    liveSurfaces:[surface(1,"original")]};
  await dockSurfaceProbe(state, (sync, entry) => {
    sync();
    const initial = entry("review");
    assert.ok(initial);
    sync();
    assert.equal(reads, 0);
    state.liveSurfaces = [surface(2,"original")];
    sync();
    assert.equal(entry("review"), initial);
    const compared = reads;
    sync();
    assert.equal(reads, compared);
    state.liveSurfaces = [surface(3,"replacement")];
    sync();
    assert.notEqual(entry("review").pluginGenerationId, initial.pluginGenerationId);
  });
});
