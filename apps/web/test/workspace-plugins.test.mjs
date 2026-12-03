import assert from "node:assert/strict";
import test from "node:test";
import { MuxCallError } from "../src/kernel/mux-client.ts";
import {
  SESSION_SURFACES_API,
  WORKSPACE_PLUGINS_API,
  WorkbenchController,
} from "../src/models/session-store.ts";
import { mountWorkbenchApp } from "../src/plugins/workbench-view.ts";

function makeFakeDocument() {
  const createEl = tag => {
    const el = {
      tagName: String(tag).toUpperCase(),
      className: "",
      id: "",
      htmlFor: "",
      title: "",
      textContent: "",
      value: "",
      type: "",
      name: "",
      rows: 0,
      checked: false,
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
      activeElement: null,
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
      querySelectorAll() {
        return [];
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
    activeElement: null,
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

test("Workspace plugins mount session-lessly, survive intra-workspace session switches, unmount across workspaces, graduate live surfaces, and gate drifted ContentSha256", async () => {
  const { root } = makeFakeDocument();
  const wsA = "1".repeat(64);
  const wsB = "2".repeat(64);
  const shaV1 = "a".repeat(64);
  const shaDrifted = "b".repeat(64);

  let pluginDriftedOnDisk = false;
  let pluginApprovedSha = shaV1;
  const graduateCalls = [];
  const approvalCalls = [];
  const subscriptions = new Map();

  const mockMux = {
    connected: true,
    hostEpoch: "epoch_ws",
    onStatusChange() {
      return () => {};
    },
    async connect() {},
    close() {},
    async ensureHostEpoch() {
      return "epoch_ws";
    },
    async callRaw() {
      return { jsonBytes: new Uint8Array([1]) };
    },
    async call(path, req) {
      if (path.endsWith("/workspace/list/6/read")) {
        return {
          records: [
            { id: wsA, coordinates: { location: { kind: "local" }, path: "/repo/a" }, name: "Repo A" },
            { id: wsB, coordinates: { location: { kind: "local" }, path: "/repo/b" }, name: "Repo B" },
          ],
        };
      }
      if (path === `/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/list/1/read`) {
        if (req.workspace_id === wsA) {
          return {
            workspace_id: wsA,
            supported_location: true,
            plugins: [
              {
                plugin_id: "saved_triage",
                title: "Saved Triage Card",
                slot: "transcript_card",
                kind: "declarative",
                content_sha256: shaV1,
                declared_capabilities: [],
                // Simulate list seeing "approved" right before a mid-flight edit caught by delivery-time `load/1`!
                approval_state: "approved",
              },
            ],
          };
        }
        return { workspace_id: wsB, supported_location: true, plugins: [] };
      }
      if (path === `/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/load/1/read`) {
        const actualSha = pluginDriftedOnDisk ? shaDrifted : shaV1;
        if (actualSha !== pluginApprovedSha) {
          throw new MuxCallError("domain", "approval_required", {
            code: "approval_required",
            content_sha256: actualSha,
          });
        }
        return {
          workspace_id: wsA,
          plugin_id: "saved_triage",
          content_sha256: actualSha,
          slot: "transcript_card",
          payload: {
            kind: "declarative",
            view: {
              title: "Saved Triage Card",
              elements: [
                { kind: "text", text: "Graduated workspace plugin" },
                { kind: "button", action: "prefill", label: "Prefill Triage", value: null },
                { kind: "button", action: "diff", label: "Session Diff", value: null },
              ],
            },
            actions: {
              prefill: { kind: "prefill_prompt", template: "Run saved triage" },
              diff: { kind: "open_diff", path: "README.md" },
            },
          },
        };
      }
      if (path === `/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/graduate/1/mutation`) {
        graduateCalls.push(req);
        return {
          workspace_id: wsA,
          plugin_id: req.plugin_id,
          content_sha256: shaV1,
          slot: "transcript_card",
        };
      }
      if (path === `/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/set-approval/1/mutation`) {
        approvalCalls.push(req);
        pluginApprovedSha = req.expected_content_sha256;
        return {
          workspace_id: req.workspace_id,
          plugin_id: req.plugin_id,
          content_sha256: req.expected_content_sha256,
          enabled: req.enabled,
        };
      }
      if (path.endsWith("/session/history/7/read")) {
        return { durable_seq: 0, facts: [] };
      }
      return {};
    },
    subscribe(path, req, handlers) {
      subscriptions.set(path, { req, handlers });
      return () => subscriptions.delete(path);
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
    async copyText() {},
    async exportCancel() {},
  };

  const controller = new WorkbenchController(mockMux);
  controller.setup.store.setState(s => ({ ...s, allowed: true }));
  const app = mountWorkbenchApp(root, { controller, bridge: mockBridge });

  await controller.refreshWorkspaces();
  await new Promise(r => setTimeout(r, 20));

  // 1. Session-less workspace (`activeSessionId === null`): approved workspace plugin mounts!
  assert.equal(controller.store.getSnapshot().activeSessionId, null);
  let wsCards = findAll(
    root,
    n => n.dataset?.surfaceSource === "workspace" && n.dataset?.surfaceId === "saved_triage",
  );
  assert.equal(wsCards.length, 1);

  // `prefill_prompt` works session-lessly, while `open_diff` surfaces `noActiveSession` error!
  findAll(wsCards[0], n => n.dataset?.surfaceAction === "prefill")[0].click();
  const promptInput = findAll(root, n => n.tagName === "TEXTAREA" && n.name === "prompt")[0];
  assert.equal(promptInput.value, "Run saved triage");

  findAll(wsCards[0], n => n.dataset?.surfaceAction === "diff")[0].click();
  await Promise.resolve();
  assert.match(String(controller.store.getSnapshot().lastError), /session/i);

  // 2. Survives session switches within the same WorkspaceId (`wsA`)!
  const cardBeforeSessionSwitch = wsCards[0];
  await controller.selectSession("sess_1", "e".repeat(64));
  await controller.selectSession("sess_2", "f".repeat(64));
  wsCards = findAll(
    root,
    n => n.dataset?.surfaceSource === "workspace" && n.dataset?.surfaceId === "saved_triage",
  );
  assert.equal(wsCards.length, 1);
  assert.equal(wsCards[0], cardBeforeSessionSwitch, "workspace plugin card stays mounted across intra-workspace session switches");

  // 3. Live Session surface exposes `Save to .rsi/plugins/` button and calls `graduate/1`!
  const surfSub = subscriptions.get(
    `/api/v2/${SESSION_SURFACES_API}/session-surfaces/observe/1/stream`,
  );
  surfSub.handlers.onItem({
    session_id: "sess_2",
    sequence: 1,
    surfaces: [
      {
        surface_id: "Agent-Card.1",
        revision: 1,
        slot: "transcript_card",
        payload: {
          kind: "declarative",
          view: { title: "Ephemeral Card", elements: [{ kind: "text", text: "Live" }] },
          actions: {},
        },
      },
    ],
  });
  const gradBtn = findAll(root, n => n.dataset?.action === "graduate-surface")[0];
  assert.ok(gradBtn);
  gradBtn.click();
  await new Promise(r => setTimeout(r, 20));
  assert.equal(graduateCalls.length, 1);
  assert.equal(graduateCalls[0].surface_id, "Agent-Card.1");
  assert.equal(graduateCalls[0].plugin_id, "agent-card.1");

  // 4. Switching to Workspace B unmounts Workspace A's plugin immediately!
  controller.selectWorkspace(wsB);
  await new Promise(r => setTimeout(r, 20));
  assert.equal(
    findAll(root, n => n.dataset?.surfaceSource === "workspace").length,
    0,
  );

  // 5. Simulate on-disk drift before switching back to Workspace A:
  //    `load/1` returns `approval_required`, unmounting it until owner approves `shaDrifted`!
  pluginDriftedOnDisk = true;
  controller.selectWorkspace(wsA);
  await new Promise(r => setTimeout(r, 20));
  assert.equal(
    findAll(root, n => n.dataset?.surfaceSource === "workspace").length,
    0,
    "drifted plugin must not mount before owner re-approves new ContentSha256",
  );
  assert.equal(controller.store.getSnapshot().workspacePlugins[0]?.approval_state, "approval_required");
  assert.equal(controller.store.getSnapshot().workspacePlugins[0]?.content_sha256, shaDrifted);

  await controller.setWorkspacePluginApproval("saved_triage", shaDrifted, true);
  assert.equal(approvalCalls.length, 1);
  assert.equal(
    findAll(root, n => n.dataset?.surfaceSource === "workspace").length,
    1,
    "re-approved plugin mounts cleanly",
  );

  app.dispose();
});
