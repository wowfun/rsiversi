import assert from "node:assert/strict";
import test from "node:test";
import { setLocale } from "../src/kernel/i18n.ts";
import { MuxCallError } from "../src/kernel/mux-client.ts";
import { CONFIG_API } from "../src/kernel/wire-contracts.ts";
import { previewProfileLeaf } from "../src/models/plugin-catalog.ts";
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
  replaceWith(next) {
    if (!this.parentNode) return;
    const idx = this.parentNode.children.indexOf(this);
    if (idx >= 0) {
      if (next.parentNode) next.remove();
      next.parentNode = this.parentNode;
      this.parentNode.children[idx] = next;
      this.parentNode = null;
    }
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
  focus() {
    this.ownerDocument.activeElement = this;
  }
  click() {
    if (this.disabled) return;
    for (const fn of this.listeners.get("click") ?? []) {
      fn.call(this, { target: this, preventDefault() {} });
    }
  }
  querySelector(selector) {
    const actionMatch = /^\[data-action="([^"]+)"\]$/.exec(selector);
    if (actionMatch) return this.find(el => el.dataset.action === actionMatch[1]);
    if (selector === "footer.rsi-enhancement-actions") {
      return this.find(el => el.tagName === "FOOTER" && el.className.includes("rsi-enhancement-actions"));
    }
    return null;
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

function validPreview(target, enabled, hostEpoch = "1".repeat(32), digest = "c".repeat(64)) {
  return {
    host_epoch: hostEpoch,
    target,
    plugin: "rsi.deploy-check",
    digest,
    previous_version: "v1",
    previous_enabled: !enabled,
    enabled,
    effective_enabled: enabled,
  };
}

function readyItem(id, target, proposedEnabled = true, guidanceSteps = []) {
  return {
    id,
    category: "builtin",
    availability: {
      compiled: true,
      platform_supported: true,
      requires_node_runtime: false,
      missing_runtime_config: false,
    },
    package: null,
    configuration: {
      status: "ready",
      editable_leaf_mode: "single_leaf",
      target,
      proposed_enabled: proposedEnabled,
      blocking_reasons: [],
      next_action: "preview_leaf_edit",
      guidance_steps: guidanceSteps,
    },
    runtime: {
      desired_enabled: !proposedEnabled,
      observed_state: proposedEnabled ? "disabled" : "active",
      restart_required: false,
      session_pinned_note: true,
    },
  };
}

test("Official Enhancements UI separates 4 dimensions, fixes copy command, consolidates Core banner, and uses headings", async () => {
  setLocale("en");
  const doc = makeDoc();
  const panel = doc.createElement("section");
  doc.body.append(panel);

  const mux = {
    async call(path) {
      if (path === `/api/v2/${CONFIG_API}/enhancements/catalog/1/read`) {
        return {
          host_epoch: "1".repeat(32),
          edition: "core",
          compiled_capabilities: [],
          selected_profile: null,
          profile_writable: false,
          package_authority: "owner",
          package_unavailable_reason: null,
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
                guidance_steps: ["configure_node_runtime_path"],
              },
              runtime: {
                desired_enabled: false,
                observed_state: "disabled",
                restart_required: false,
                session_pinned_note: false,
              },
            },
            {
              id: "browser",
              category: "builtin",
              availability: {
                compiled: false,
                platform_supported: true,
                requires_node_runtime: false,
                missing_runtime_config: false,
              },
              package: null,
              configuration: {
                status: "blocked",
                editable_leaf_mode: "none",
                target: null,
                proposed_enabled: null,
                blocking_reasons: ["edition.not_compiled"],
                next_action: "upgrade_to_full",
                guidance_steps: ["rebuild_full_edition"],
              },
              runtime: {
                desired_enabled: false,
                observed_state: "absent",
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
                leased_digests: ["a".repeat(64)],
                leased_digests_truncated: false,
                stale_lease_present: true,
              },
              configuration: {
                status: "guided",
                editable_leaf_mode: "package_only",
                target: null,
                proposed_enabled: null,
                blocking_reasons: [],
                next_action: "manage_package",
                guidance_steps: ["stale_package_lease:web"],
              },
              runtime: {
                desired_enabled: true,
                observed_state: "unknown",
                restart_required: false,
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
  const view = mountPluginEnhancements(panel, mux, {
    openProfile: () => { openedProfile += 1; },
    openDiscover: () => { openedDiscover += 1; },
  });
  await flush();

  // Cards use proper h3 headings (#23).
  assert.equal(panel.findAll(el => el.tagName === "H3").length, 3);

  // Core upgrade instructions are consolidated in ONE top banner (#22).
  const coreBanner = panel.find(el => el.dataset.banner === "core-upgrade");
  assert.ok(coreBanner && !coreBanner.hidden);
  const browserCard = panel.find(el => el.dataset.enhancementId === "browser");
  assert.equal(browserCard.find(el => el.tagName === "CODE"), null);

  // Copy profile command uses valid `rsi profile host copy` grammar (#22).
  const nodeCard = panel.find(el => el.dataset.enhancementId === "node-runtime");
  assert.match(nodeCard.find(el=>el.tagName==="H3").textContent,/Shared Node/);
  assert.equal(nodeCard.find(el=>el.textContent.includes("PATH")),null);
  assert.equal(nodeCard.findAll(el=>el.textContent.includes("rsi profile host copy")).length,1);
  const copyCode = nodeCard.find(el => el.tagName === "CODE");
  assert.equal(copyCode.textContent, "rsi profile host copy standard my-profile");
  nodeCard.find(el => el.dataset.action === "open-profile-node-runtime").click();
  assert.equal(openedProfile, 1);

  // Local `web` package shows `local` provenance + `staleLease` (never `signed` or `install_package_cli` when already selected).
  const webCard = panel.find(el => el.dataset.enhancementId === "web");
  assert.ok(webCard.find(el => el.dataset.provenance === "local"));
  assert.equal(webCard.find(el => el.dataset.provenance === "signed"), null);
  assert.ok(webCard.find(el => el.dataset.staleLease === "true"));
  assert.equal(webCard.find(el => el.tagName === "CODE"), null);
  webCard.find(el => el.dataset.action === "open-market-web").click();
  assert.equal(openedDiscover, 1);

  view.dispose();
});

test("Package store unavailable renders coherent notice without claiming Not installed", async () => {
  setLocale("en");
  const doc = makeDoc();
  const panel = doc.createElement("section");
  doc.body.append(panel);

  const mux = {
    async call() {
      return {
        host_epoch: "1".repeat(32),
        edition: "full",
        compiled_capabilities: [],
        selected_profile: "custom",
        profile_writable: true,
        package_authority: "unavailable",
        package_unavailable_reason: "package_store.busy",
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
              blocking_reasons: ["package_store.busy"],
              next_action: "none",
              guidance_steps: [],
            },
            runtime: { desired_enabled: null, observed_state: "unknown", restart_required: false, session_pinned_note: false },
          },
        ],
      };
    },
  };

  const view = mountPluginEnhancements(panel, mux, { openProfile() {}, openDiscover() {} });
  await flush();
  const unavailableBanner = panel.find(el => el.dataset.fence === "package-store-unavailable");
  assert.ok(unavailableBanner && !unavailableBanner.hidden);
  assert.equal(panel.find(el => el.textContent === "Not installed"), null);
  view.dispose();
});

test("Preview during a delayed manual Refresh never permanently disables Refresh (#18) and moves/restores focus (#23)", async () => {
  setLocale("en");
  const doc = makeDoc();
  const panel = doc.createElement("section");
  doc.body.append(panel);

  const target = { root: "a".repeat(64), profile: "custom", leaf: "deploy-check" };
  let catalogCount = 0;
  let releaseSecondCatalog;
  const mux = {
    async call(path, _input, signal) {
      if (path.endsWith("/enhancements/catalog/1/read")) {
        catalogCount += 1;
        if (catalogCount === 2) {
          await new Promise((resolve, reject) => {
            releaseSecondCatalog = resolve;
            signal?.addEventListener("abort", () => reject(new Error("aborted")));
          });
        }
        return {
          host_epoch: "1".repeat(32),
          edition: "full",
          compiled_capabilities: ["deploy-check"],
          selected_profile: "custom",
          profile_writable: true,
          package_authority: "owner",
          package_unavailable_reason: null,
          restart_required: false,
          items: [readyItem("deploy-check", target, true, ["select_preset:deploy-check"])],
        };
      }
      if (path.endsWith("/profile-leaves/preview/4/read")) {
        return validPreview(target, true);
      }
      throw new Error(`unexpected: ${path}`);
    },
  };

  const view = mountPluginEnhancements(panel, mux, { openProfile() {}, openDiscover() {} });
  await flush();

  const cardBefore = panel.find(el => el.dataset.enhancementId === "deploy-check");
  const refreshBtn = panel.find(el => el.dataset.action === "refresh-enhancements");
  assert.equal(refreshBtn.disabled, false);

  // Ready row still surfaces post-toggle guidance under collapsible details (#22).
  assert.ok(cardBefore.find(el => el.dataset.guidanceStep === "select_preset:deploy-check"));

  // Start delayed manual refresh, then click Preview while refresh is still in flight.
  refreshBtn.click();
  assert.equal(refreshBtn.disabled, true);
  cardBefore.find(el => el.dataset.action === "preview-enhancement-deploy-check").click();
  await flush();

  // Review opened, card element stayed stable, and focus moved to Confirm Save (#23).
  assert.equal(panel.find(el => el.dataset.enhancementId === "deploy-check"), cardBefore);
  const commitBtn = cardBefore.find(el => el.dataset.action === "commit-enhancement-deploy-check");
  assert.ok(commitBtn);
  assert.equal(doc.activeElement, commitBtn);

  // Delayed refresh settles cleanly without stranding Refresh disabled!
  releaseSecondCatalog();
  await flush();
  assert.equal(refreshBtn.disabled, false);

  // Cancelling review returns focus to Preview button (#23).
  cardBefore.find(el => el.dataset.action === "cancel-enhancement-deploy-check").click();
  const previewBtnAfter = cardBefore.find(el => el.dataset.action === "preview-enhancement-deploy-check");
  assert.equal(doc.activeElement, previewBtnAfter);

  view.dispose();
});

test("In-flight commit disables competing previews, and refresh with changed epoch invalidates stale review (#19)", async () => {
  setLocale("en");
  const doc = makeDoc();
  const panel = doc.createElement("section");
  doc.body.append(panel);

  const dcTarget = { root: "a".repeat(64), profile: "custom", leaf: "deploy-check" };
  const sshTarget = { root: "a".repeat(64), profile: "custom", leaf: "rsi.ssh-targets" };
  let epoch = "1".repeat(32);
  let releaseCommit;

  const mux = {
    async call(path, input) {
      if (path.endsWith("/enhancements/catalog/1/read")) {
        return {
          host_epoch: epoch,
          edition: "full",
          compiled_capabilities: ["deploy-check", "ssh"],
          selected_profile: "custom",
          profile_writable: true,
          package_authority: "owner",
          package_unavailable_reason: null,
          restart_required: false,
          items: [readyItem("deploy-check", dcTarget, true), readyItem("ssh", sshTarget, true)],
        };
      }
      if (path.endsWith("/profile-leaves/preview/4/read")) {
        return validPreview(input.target, input.change.enabled, epoch);
      }
      if (path.endsWith("/profile-leaves/commit/4/mutation")) {
        await new Promise(resolve => { releaseCommit = resolve; });
        return {
          preview: validPreview(input.target, input.change.enabled, input.host_epoch, input.digest),
          outcome: { state: "saved", version: "v2", directory_synced: true, application: "applied" },
        };
      }
      throw new Error(`unexpected: ${path}`);
    },
  };

  const view = mountPluginEnhancements(panel, mux, { openProfile() {}, openDiscover() {} });
  await flush();

  // Open SSH preview, then change Host epoch and refresh -> stale SSH review MUST be invalidated!
  panel.find(el => el.dataset.action === "preview-enhancement-ssh").click();
  await flush();
  assert.ok(panel.find(el => el.dataset.reviewItem === "ssh"));

  epoch = "2".repeat(32);
  panel.find(el => el.dataset.action === "refresh-enhancements").click();
  await flush();
  assert.equal(panel.find(el => el.dataset.reviewItem === "ssh"), null);

  // Open Deploy Check preview, click Save, verify SSH preview is disabled while Deploy Check commits.
  panel.find(el => el.dataset.action === "preview-enhancement-deploy-check").click();
  await flush();
  panel.find(el => el.dataset.action === "commit-enhancement-deploy-check").click();
  assert.equal(panel.find(el => el.dataset.action === "preview-enhancement-ssh").disabled, true);

  releaseCommit();
  await flush();
  assert.equal(panel.find(el => el.dataset.action === "preview-enhancement-ssh").disabled, false);

  view.dispose();
});

test("Uncertain write (lost reply or missing receipt) blocks retry across failed refresh until fresh read succeeds (#20, #21)", async () => {
  setLocale("en");
  const doc = makeDoc();
  const panel = doc.createElement("section");
  doc.body.append(panel);

  const target = { root: "a".repeat(64), profile: "custom", leaf: "deploy-check" };
  let failNextCatalog = false;
  let commitMode = "missing-receipt";
  const calls = [];

  const mux = {
    async call(path, input) {
      calls.push([path, input]);
      if (path.endsWith("/enhancements/catalog/1/read")) {
        if (failNextCatalog) {
          failNextCatalog = false;
          throw new MuxCallError("api", "transient");
        }
        return {
          host_epoch: "1".repeat(32),
          edition: "full",
          compiled_capabilities: ["deploy-check"],
          selected_profile: "custom",
          profile_writable: true,
          package_authority: "owner",
          package_unavailable_reason: null,
          restart_required: false,
          items: [readyItem("deploy-check", target, true)],
        };
      }
      if (path.endsWith("/profile-leaves/preview/4/read")) {
        return validPreview(target, true);
      }
      if (path.endsWith("/profile-leaves/commit/4/mutation")) {
        if (commitMode === "missing-receipt") {
          // Synthetic saved outcome MISSING echoed preview -> MUST decode as unknown (#21)!
          return { outcome: { state: "saved", version: "v2", directory_synced: true, application: "applied" } };
        }
        if (commitMode === "outer-conflict") {
          throw new MuxCallError("domain", "Domain operation failed: conflict", { kind: "conflict" });
        }
        throw new MuxCallError("outcome_unknown", "transport lost");
      }
      throw new Error(`unexpected: ${path}`);
    },
  };

  const view = mountPluginEnhancements(panel, mux, { openProfile() {}, openDiscover() {} });
  await flush();

  // 1. Missing echoed preview -> treated as unknown, reconciliation locks Preview button!
  panel.find(el => el.dataset.action === "preview-enhancement-deploy-check").click();
  await flush();
  panel.find(el => el.dataset.action === "commit-enhancement-deploy-check").click();
  await flush();

  assert.equal(panel.find(el => el.dataset.action === "preview-enhancement-deploy-check"), null);
  const reconcileBtn = panel.find(el => el.dataset.action === "reconcile-enhancement-deploy-check");
  assert.ok(reconcileBtn);

  // 2. Failed Refresh preserves uncertainty lock (#20).
  failNextCatalog = true;
  reconcileBtn.click();
  await flush();
  assert.ok(panel.find(el => el.dataset.action === "reconcile-enhancement-deploy-check"));

  // 3. Successful Refresh clears uncertainty lock.
  panel.find(el => el.dataset.action === "reconcile-enhancement-deploy-check").click();
  await flush();
  assert.ok(panel.find(el => el.dataset.action === "preview-enhancement-deploy-check"));

  // 4. Outer MuxCallError("domain", { kind: "conflict" }) shows friendly localized conflict and refreshes (#20).
  commitMode = "outer-conflict";
  const readsBeforeConflict = calls.filter(([p]) => p.endsWith("/enhancements/catalog/1/read")).length;
  panel.find(el => el.dataset.action === "preview-enhancement-deploy-check").click();
  await flush();
  panel.find(el => el.dataset.action === "commit-enhancement-deploy-check").click();
  await flush();
  const notice = panel.find(el => el.className === "rsi-enhancements-notice");
  assert.match(notice.textContent, /Profile source changed after preview/);
  const readsAfterConflict = calls.filter(([p]) => p.endsWith("/enhancements/catalog/1/read")).length;
  assert.equal(readsAfterConflict, readsBeforeConflict + 1);

  view.dispose();
});

test("previewProfileLeaf rejects mismatched target, enabled, epoch, or digest (#21)", async () => {
  setLocale("en");
  const target = { root: "a".repeat(64), profile: "custom", leaf: "deploy-check" };
  const badCases = [
    { ...validPreview(target, true), target: { ...target, leaf: "wrong-leaf" } },
    { ...validPreview(target, true), enabled: false },
    { ...validPreview(target, true, "9".repeat(32)) },
    { ...validPreview(target, true), digest: "not-hex" },
  ];
  for (const bad of badCases) {
    const mux = { async call() { return bad; } };
    await assert.rejects(
      () => previewProfileLeaf(mux, target, true, new AbortController().signal, "1".repeat(32)),
      /did not match/,
    );
  }
});
