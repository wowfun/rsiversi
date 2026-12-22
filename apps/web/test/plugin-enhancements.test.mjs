import assert from "node:assert/strict";
import test from "node:test";
import { setLocale } from "../src/kernel/i18n.ts";
import { MuxCallError } from "../src/kernel/mux-client.ts";
import { CONFIG_API, SetupController } from "../src/models/setup-store.ts";
import { mountPluginEnhancements } from "../src/plugins/plugin-enhancements.ts";

class FakeElement {
  constructor(tag, doc) {
    this.tagName = tag.toUpperCase();
    this.ownerDocument = doc;
    this.children = [];
    this.parentNode = null;
    this.className = "";
    this.textContent = "";
    this.type = "";
    this.title = "";
    this.disabled = false;
    this.hidden = false;
    this.dataset = {};
    this.attrs = new Map();
    this.listeners = new Map();
  }
  get isConnected() {
    let cur = this;
    while (cur) {
      if (cur === this.ownerDocument.body) return true;
      cur = cur.parentNode;
    }
    return false;
  }
  append(...nodes) {
    for (const node of nodes) {
      if (typeof node === "string") continue;
      if (node.parentNode) node.remove();
      node.parentNode = this;
      this.children.push(node);
    }
  }
  replaceChildren(...nodes) {
    for (const child of this.children) child.parentNode = null;
    this.children = [];
    this.append(...nodes);
  }
  remove() {
    if (!this.parentNode) return;
    const idx = this.parentNode.children.indexOf(this);
    if (idx >= 0) this.parentNode.children.splice(idx, 1);
    this.parentNode = null;
  }
  setAttribute(name, value) {
    this.attrs.set(name, String(value));
  }
  getAttribute(name) {
    return this.attrs.get(name) ?? null;
  }
  addEventListener(type, fn) {
    if (!this.listeners.has(type)) this.listeners.set(type, new Set());
    this.listeners.get(type).add(fn);
  }
  click() {
    if (this.disabled) return;
    for (const fn of this.listeners.get("click") ?? []) fn.call(this, { target: this, preventDefault() {} });
  }
  findAll(pred) {
    const out = [];
    const walk = node => {
      if (pred(node)) out.push(node);
      for (const child of node.children) walk(child);
    };
    walk(this);
    return out;
  }
  find(pred) {
    return this.findAll(pred)[0] ?? null;
  }
}

function makeDoc() {
  const doc = {
    activeElement: null,
    createElement(tag) {
      return new FakeElement(tag, doc);
    },
  };
  doc.body = new FakeElement("body", doc);
  return doc;
}

const flush = () => new Promise(resolve => setTimeout(resolve, 15));

test("Official Enhancements UI separates 4 dimensions, enforces owner fence, and never badges local packages as signed", async () => {
  setLocale("en");
  const doc = makeDoc();
  const panel = doc.createElement("section");
  doc.body.append(panel);

  const calls = [];
  const mux = {
    async call(path, input) {
      calls.push([path, input]);
      if (path === `/api/v2/${CONFIG_API}/enhancements/catalog/1/read`) {
        return {
          host_epoch: "1".repeat(32),
          edition: "core",
          compiled_capabilities: [],
          selected_profile: null,
          profile_writable: false,
          package_authority: "owner",
          restart_required: false,
          items: [
            {
              id: "node-runtime",
              category: "runtime",
              availability: {
                compiled: true,
                platform_supported: true,
                requires_node_runtime: true,
                missing_runtime_config: true,
              },
              package: null,
              configuration: {
                status: "blocked",
                editable_leaf_mode: "single_leaf",
                target: null,
                proposed_enabled: null,
                blocking_reasons: ["profile.read_only"],
                next_action: "copy_profile",
                guidance_steps: ["copy_writable_profile"],
              },
              runtime: {
                desired_enabled: false,
                observed_state: "disabled",
                restart_required: false,
                session_pinned_note: false,
              },
            },
            {
              id: "web",
              category: "package",
              availability: {
                compiled: true,
                platform_supported: true,
                requires_node_runtime: false,
                missing_runtime_config: false,
              },
              package: {
                name: "web",
                selected_digest: "b".repeat(64),
                provenance: { kind: "local" },
                running_digests: ["a".repeat(64)],
                pending_restart: true,
              },
              configuration: {
                status: "guided",
                editable_leaf_mode: "package_only",
                target: null,
                proposed_enabled: null,
                blocking_reasons: [],
                next_action: "manage_package",
                guidance_steps: ["install_package_cli:web", "restart_host_if_required"],
              },
              runtime: {
                desired_enabled: true,
                observed_state: "active",
                restart_required: true,
                session_pinned_note: false,
              },
            },
          ],
        };
      }
      throw new Error(`unexpected call: ${path}`);
    },
  };

  let openedProfile = 0;
  let openedDiscover = 0;
  const setup = new SetupController(mux);
  const view = mountPluginEnhancements(panel, setup, {
    openProfile: () => { openedProfile += 1; },
    openDiscover: () => { openedDiscover += 1; },
  });
  await flush();

  assert.equal(calls.length, 1);
  assert.equal(calls[0][0], `/api/v2/${CONFIG_API}/enhancements/catalog/1/read`);

  // Built-in read-only profile: no fake preview toggle; offers Open Host profile button.
  const nodeCard = panel.find(el => el.dataset.enhancementId === "node-runtime");
  assert.ok(nodeCard);
  assert.equal(nodeCard.find(el => el.dataset.action === "preview-enhancement-node-runtime"), null);
  assert.ok(nodeCard.find(el => el.dataset.blockingReason === "profile.read_only"));
  nodeCard.find(el => el.dataset.action === "open-profile-node-runtime").click();
  assert.equal(openedProfile, 1);

  // Local same-name `web` package: explicitly marked `local`, NEVER `signed`, and flags running older generation.
  const webCard = panel.find(el => el.dataset.enhancementId === "web");
  assert.ok(webCard);
  assert.ok(webCard.find(el => el.dataset.provenance === "local"));
  assert.equal(webCard.find(el => el.dataset.provenance === "signed"), null);
  assert.ok(webCard.find(el => el.dataset.pendingRestart === "true"));
  assert.equal(webCard.find(el => el.tagName === "INPUT"), null, "Web must not expose arbitrary local-dir install inputs");
  webCard.find(el => el.dataset.action === "open-market-web").click();
  assert.equal(openedDiscover, 1);

  view.dispose();
});

test("Non-owner device hides package state cleanly and unauthorized caller gets honest refusal", async () => {
  setLocale("en");
  const doc = makeDoc();
  const panel = doc.createElement("section");
  doc.body.append(panel);

  const nonOwnerMux = {
    async call() {
      return {
        host_epoch: "1".repeat(32),
        edition: "full",
        compiled_capabilities: ["lsp"],
        selected_profile: "custom",
        profile_writable: true,
        package_authority: "owner_only",
        restart_required: false,
        items: [
          {
            id: "web",
            category: "package",
            availability: { compiled: true, platform_supported: true, requires_node_runtime: false, missing_runtime_config: false },
            package: null,
            configuration: {
              status: "blocked",
              editable_leaf_mode: "package_only",
              target: null,
              proposed_enabled: null,
              blocking_reasons: ["package_market.owner_only"],
              next_action: "none",
              guidance_steps: [],
            },
            runtime: { desired_enabled: null, observed_state: "absent", restart_required: false, session_pinned_note: false },
          },
        ],
      };
    },
  };

  const view = mountPluginEnhancements(panel, new SetupController(nonOwnerMux), {
    openProfile() {},
    openDiscover() {},
  });
  await flush();

  const fence = panel.find(el => el.dataset.fence === "package-market-owner-only");
  assert.ok(fence && !fence.hidden);
  assert.equal(panel.find(el => el.dataset.selectedDigest), null);
  assert.equal(panel.find(el => el.dataset.action === "open-market-web"), null);
  view.dispose();

  // Unauthorized caller gets honest notice and zero catalog cards.
  const deniedPanel = doc.createElement("section");
  doc.body.append(deniedPanel);
  const deniedMux = {
    async call() {
      throw new MuxCallError("unauthorized", "denied");
    },
  };
  const deniedView = mountPluginEnhancements(deniedPanel, new SetupController(deniedMux), {
    openProfile() {},
    openDiscover() {},
  });
  await flush();
  assert.equal(deniedPanel.findAll(el => el.dataset.enhancementId).length, 0);
  const notice = deniedPanel.find(el => el.className === "rsi-enhancements-notice");
  assert.ok(notice && !notice.hidden && notice.dataset.state === "error");
  deniedView.dispose();
});

test("Single-leaf commit with lost reply (outcome_unknown) shows uncertain state and NEVER auto-retries writes", async () => {
  setLocale("en");
  const doc = makeDoc();
  const panel = doc.createElement("section");
  doc.body.append(panel);

  const calls = [];
  const target = { root: "a".repeat(64), profile: "custom", leaf: "deploy-check" };
  const mux = {
    async call(path, input) {
      calls.push([path, input]);
      if (path === `/api/v2/${CONFIG_API}/enhancements/catalog/1/read`) {
        return {
          host_epoch: "1".repeat(32),
          edition: "full",
          compiled_capabilities: ["deploy-check"],
          selected_profile: "custom",
          profile_writable: true,
          package_authority: "owner",
          restart_required: false,
          items: [
            {
              id: "deploy-check",
              category: "builtin",
              availability: { compiled: true, platform_supported: true, requires_node_runtime: false, missing_runtime_config: false },
              package: null,
              configuration: {
                status: "ready",
                editable_leaf_mode: "single_leaf",
                target,
                proposed_enabled: true,
                blocking_reasons: [],
                next_action: "preview_leaf_edit",
                guidance_steps: [],
              },
              runtime: { desired_enabled: false, observed_state: "disabled", restart_required: false, session_pinned_note: true },
            },
          ],
        };
      }
      if (path === `/api/v2/${CONFIG_API}/profile-leaves/preview/4/read`) {
        return {
          host_epoch: "1".repeat(32),
          target,
          plugin: "rsi.deploy-check",
          digest: "d".repeat(64),
          previous_version: "v1",
          previous_enabled: false,
          enabled: true,
          effective_enabled: true,
        };
      }
      if (path === `/api/v2/${CONFIG_API}/profile-leaves/commit/4/mutation`) {
        throw new MuxCallError("outcome_unknown", "connection dropped");
      }
      throw new Error(`unexpected call: ${path}`);
    },
  };

  const view = mountPluginEnhancements(panel, new SetupController(mux), {
    openProfile() {},
    openDiscover() {},
  });
  await flush();

  // Step 1: Preview
  panel.find(el => el.dataset.action === "preview-enhancement-deploy-check").click();
  await flush();
  assert.ok(panel.find(el => el.dataset.reviewItem === "deploy-check"));

  // Step 2: Confirm commit -> lost reply (`outcome_unknown`)
  panel.find(el => el.dataset.action === "commit-enhancement-deploy-check").click();
  await flush();

  const commitCalls = calls.filter(([p]) => p.endsWith("/profile-leaves/commit/4/mutation"));
  assert.equal(commitCalls.length, 1, "must NEVER auto-retry commit on outcome_unknown");
  assert.equal(panel.find(el => el.dataset.reviewItem === "deploy-check"), null, "review must close on uncertain reply");
  const notice = panel.find(el => el.className === "rsi-enhancements-notice");
  assert.ok(notice && !notice.hidden && notice.dataset.state === "unknown");

  view.dispose();
});
