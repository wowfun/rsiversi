import assert from "node:assert/strict";
import test from "node:test";
import { setLocale } from "../src/kernel/i18n.ts";
import { MuxCallError } from "../src/kernel/mux-client.ts";
import { SlotRegistry } from "../src/kernel/slots.ts";
import { createStore } from "../src/kernel/store.ts";
import { SetupController } from "../src/models/setup-store.ts";
import { createModelsSettingsController } from "../src/plugins/models-settings.ts";
import { lazySection } from "../src/plugins/settings-view.ts";
import { openEditWorkspace } from "../src/plugins/workspace-dialogs.ts";
import { createSearchableModelPicker } from "../src/features/composer/model-selection.ts";

globalThis.CSS ??= { escape: value => String(value).replace(/["\\]/g, "\\$&") };

function createTestDom() {
  class TestNode {
    constructor(doc, tag) {
      this.ownerDocument = doc;
      this.tagName = tag.toUpperCase();
      this.children = [];
      this.parentNode = null;
      this.attrs = new Map();
      this.dataset = {};
      this.style = { setProperty() {}, removeProperty() {} };
      this.listeners = new Map();
      this.className = "";
      this.id = "";
      this.hidden = false;
      this.disabled = false;
      this.readOnly = false;
      this.checked = false;
      this.selected = false;
      this.open = false;
      this.value = "";
      this.title = "";
      this.type = "";
      this.placeholder = "";
      this.tabIndex = 0;
      this._text = "";
      this.scrollIntoView = () => {};
      this.classList = {
        add: (...cls) => {
          const set = new Set((this.className || "").split(/\s+/).filter(Boolean));
          for (const c of cls) set.add(c);
          this.className = [...set].join(" ");
        },
        remove: (...cls) => {
          const set = new Set((this.className || "").split(/\s+/).filter(Boolean));
          for (const c of cls) set.delete(c);
          this.className = [...set].join(" ");
        },
        toggle: (c, force) => {
          const set = new Set((this.className || "").split(/\s+/).filter(Boolean));
          const on = force === undefined ? !set.has(c) : Boolean(force);
          if (on) set.add(c); else set.delete(c);
          this.className = [...set].join(" ");
        },
        contains: c => (this.className || "").split(/\s+/).includes(c),
      };
    }
    get isConnected() {
      let cur = this;
      while (cur.parentNode) cur = cur.parentNode;
      return cur === this.ownerDocument.body;
    }
    get childNodes() { return this.children; }
    get childElementCount() { return this.children.filter(c => c instanceof TestNode).length; }
    get firstChild() { return this.children[0] ?? null; }
    get textContent() {
      if (!this.children.length) return this._text;
      return this.children.map(c => c.textContent ?? "").join("");
    }
    set textContent(v) {
      this.children = [];
      this._text = String(v ?? "");
    }
    append(...nodes) {
      for (const n of nodes) {
        if (n == null) continue;
        if (typeof n === "string") {
          this.children.push({ textContent: n, parentNode: this });
        } else {
          if (n.parentNode) n.remove?.();
          n.parentNode = this;
          this.children.push(n);
        }
      }
    }
    prepend(...nodes) {
      const added = [];
      for (const n of nodes) {
        if (n == null) continue;
        if (typeof n === "string") {
          added.push({ textContent: n, parentNode: this });
        } else {
          if (n.parentNode) n.remove?.();
          n.parentNode = this;
          added.push(n);
        }
      }
      this.children.unshift(...added);
    }
    appendChild(n) { this.append(n); return n; }
    before(node) { this.insertSibling(node, 0); }
    after(node) { this.insertSibling(node, 1); }
    insertSibling(node, offset) {
      node.remove();
      const siblings = this.parentNode.children;
      siblings.splice(siblings.indexOf(this) + offset, 0, node);
      node.parentNode = this.parentNode;
    }
    replaceChildren(...nodes) {
      for (const c of this.children) if (c && typeof c === "object") c.parentNode = null;
      this.children = [];
      this._text = "";
      this.append(...nodes);
    }
    remove() {
      if (!this.parentNode) return;
      const idx = this.parentNode.children.indexOf(this);
      if (idx >= 0) this.parentNode.children.splice(idx, 1);
      this.parentNode = null;
    }
    setAttribute(k, v) { this.attrs.set(k, String(v)); if (k === "id") this.id = String(v); }
    hasAttribute(k) { return this.getAttribute(k) !== null; }
    getAttribute(k) { return k === "id" ? (this.id || null) : (this.attrs.get(k) ?? null); }
    removeAttribute(k) { this.attrs.delete(k); if (k === "id") this.id = ""; }
    addEventListener(type, fn, opts) {
      const list = this.listeners.get(type) ?? [];
      list.push(fn);
      this.listeners.set(type, list);
      if (opts?.signal) {
        opts.signal.addEventListener("abort", () => {
          const arr = this.listeners.get(type);
          if (arr) {
            const i = arr.indexOf(fn);
            if (i >= 0) arr.splice(i, 1);
          }
        }, { once: true });
      }
    }
    dispatchEvent(event) {
      event.target ??= this;
      event.preventDefault ??= () => { event.defaultPrevented = true; };
      event.stopPropagation ??= () => {};
      const list = [...(this.listeners.get(event.type) ?? [])];
      for (const fn of list) fn(event);
      if (event.type === "click" && typeof this.onclick === "function") this.onclick(event);
      if (event.type === "input" && typeof this.oninput === "function") this.oninput(event);
      if (event.type === "keydown" && typeof this.onkeydown === "function") this.onkeydown(event);
    }
    click() {
      if (this.disabled) return;
      this.dispatchEvent({ type: "click" });
    }
    focus() { this.ownerDocument.activeElement = this; }
    select() {}
    scrollIntoView() {}
    checkVisibility() { return !this.hidden; }
    showModal() { this.open = true; }
    close() {
      if (!this.open) return;
      this.open = false;
      this.dispatchEvent({ type: "close" });
    }
    contains(target) {
      if (target === this) return true;
      for (const c of this.children) {
        if (c instanceof TestNode && c.contains(target)) return true;
      }
      return false;
    }
    _matches(sel) {
      const s = sel.trim();
      if (s.includes(" ")) {
        const parts = s.split(/\s+/);
        if (!this._matches(parts[parts.length - 1])) return false;
        let p = this.parentNode;
        for (let i = parts.length - 2; i >= 0; i--) {
          while (p && !(p instanceof TestNode && p._matches(parts[i]))) p = p?.parentNode;
          if (!p) return false;
          p = p.parentNode;
        }
        return true;
      }
      if (s.startsWith("#")) return this.id === s.slice(1);
      if (s.startsWith(".")) return this.classList.contains(s.slice(1));
      const attrMatch = s.match(/^([a-z0-9]*)?\[([^=\]]+)(?:="([^"]*)")?\]$/i);
      if (attrMatch) {
        const [, tag, attr, val] = attrMatch;
        if (tag && this.tagName !== tag.toUpperCase()) return false;
        let actual;
        if (attr.startsWith("data-")) {
          const camel = attr.slice(5).replace(/-([a-z])/g, (_, ch) => ch.toUpperCase());
          actual = this.dataset[camel];
        } else if (attr === "type") actual = this.type;
        else actual = this.getAttribute(attr);
        return val === undefined ? actual !== undefined && actual !== null : actual === val;
      }
      return this.tagName === s.toUpperCase();
    }
    querySelectorAll(sel) {
      const out = [];
      const walk = node => {
        for (const c of node.children) {
          if (c instanceof TestNode) {
            if (c._matches(sel)) out.push(c);
            walk(c);
          }
        }
      };
      walk(this);
      return out;
    }
    querySelector(sel) { return this.querySelectorAll(sel)[0] ?? null; }
  }

  const doc = {
    activeElement: null,
    createElement: tag => new TestNode(doc, tag),
    createElementNS: (_ns, tag) => new TestNode(doc, tag),
    createTextNode: text => ({ textContent: String(text), parentNode: null }),
    hasFocus: () => true,
  };
  doc.body = new TestNode(doc, "body");
  doc.activeElement = doc.body;
  return { doc, root: doc.body };
}

test("Settings shares editor imports across visits and only mounts live placements", async () => {
  const {doc} = createTestDom();
  const pending = Promise.withResolvers();
  const visits = [];
  let loads = 0;
  const open = lazySection(() => {
    loads++;
    return pending.promise;
  }, (module, host) => {
    assert.equal(module, "editor");
    visits.push(host);
    return () => visits.push("released");
  });
  const first = doc.createElement("div"), second = doc.createElement("div"), third = doc.createElement("div");
  const active = {isActionValid:() => true};
  let live = true;
  const leave = open(first, {isActionValid:() => live});
  assert.equal(first.ariaBusy, "true");
  live = false;
  leave();
  const close = open(second, active);
  assert.equal(loads, 1);
  pending.resolve("editor");
  await new Promise(setImmediate);
  assert.deepEqual(visits,[second]);
  assert.equal(second.ariaBusy, null);
  close();
  const closeThird = open(third, active);
  assert.equal(loads, 1);
  assert.notEqual(third.ariaBusy, "true");
  assert.deepEqual(visits, [second, "released", third]);
  closeThird();
  assert.equal(visits.at(-1), "released");
});

test("Settings can retry a failed import on the next visit", async () => {
  const {doc} = createTestDom();
  let loads = 0;
  const open = lazySection(async () => {
    if (++loads === 1) throw Error("failed");
    return "ready";
  }, (module, host) => { host.textContent = module; });
  const first = doc.createElement("div"), second = doc.createElement("div");
  const current = {isActionValid:() => true};
  open(first, current);
  await new Promise(setImmediate);
  assert.equal(first.ariaBusy, null);
  assert.ok(first.textContent);
  open(second, current);
  await new Promise(setImmediate);
  assert.equal(second.textContent, "ready");
  assert.equal(loads, 2);
});

test("the first Models editor shares the pending page status read and leaves failed status unknown", async () => {
  setLocale("en");
  const { doc, root } = createTestDom();
  const panel = doc.createElement("div");
  root.append(panel);
  const checks = [];
  const pending = Promise.withResolvers();
  const personal = Promise.withResolvers();
  let signal;
  const setup = new SetupController({async call(path, req, current) {
    if (path.includes("configuration/status")) return {allowed:true};
    if (path.includes("models/list")) return {models:[],has_more:false};
    if (path.includes("settings/read")) return null;
    if (path.includes("providers/read")) return {desired_revision:"1", applied_revision:"1", deployments:[], applying:false, diagnostic:null};
    if (path.includes("provider-credentials/status")) {
      checks.push(req);
      if (req[0].slot !== "default") {
        signal = current;
        return personal.promise;
      }
      return pending.promise;
    }
    throw Error(path);
  }});
  let dispose;
  const rerender = () => {
    dispose?.(false);
    panel.replaceChildren();
    dispose = editor.render(panel);
  };
  const editor = createModelsSettingsController(doc, {setup}, new SlotRegistry(), {}, {
    rerender, focusSelectedTab() {}, dialogHost:() => root,
  });
  rerender();
  const page = setup.refreshProviderSettings();
  await new Promise(setImmediate);
  const address = [{provider:"deepseek",slot:"default"}];
  assert.ok(panel.querySelector("#rsi-prov-secret"));
  const editorBeforeStatus = panel.querySelector('[data-section="provider-editor"]');
  assert.ok(editorBeforeStatus);
  assert.deepEqual(checks,[address]);
  pending.reject(Error("offline"));
  await page;
  assert.ok(panel.querySelector('[data-section="provider-editor"]') === editorBeforeStatus);
  assert.deepEqual(checks,[address]);
  assert.equal(panel.querySelector("#rsi-prov-key-hint").textContent,"");
  assert.doesNotMatch(panel.querySelector("#rsi-prov-secret").placeholder,/DEEPSEEK_API_KEY/);
  const discovery = () => panel.querySelector('[data-action="discover-models"]');
  assert.ok(discovery().hidden);
  setup.store.setState(s => ({...s,credentialByKey:{"deepseek:default":{
    availability:{kind:"missing"},editable:true,
  }}}));
  assert.match(panel.querySelector("#rsi-prov-key-hint").textContent,/DEEPSEEK_API_KEY/);
  assert.doesNotMatch(panel.querySelector("#rsi-prov-secret").placeholder,/DEEPSEEK_API_KEY/);
  setup.store.setState(s => ({...s,credentialByKey:{"deepseek:default":{
    availability:{kind:"configured",source:{kind:"environment",variable:"HOST_KEY"}},editable:true,
  }}}));
  assert.match(panel.querySelector("#rsi-prov-key-hint").textContent,/HOST_KEY/);
  assert.match(panel.querySelector("#rsi-prov-secret").placeholder,/HOST_KEY/);
  const keyInput = panel.querySelector("#rsi-prov-secret");
  const hint = panel.querySelector("#rsi-prov-key-hint");
  keyInput.value = "draft-key";
  keyInput.dispatchEvent({type:"input"});
  assert.ok(hint.hidden);
  assert.ok(!keyInput.hasAttribute("aria-describedby"));
  keyInput.value = "";
  keyInput.dispatchEvent({type:"input"});
  assert.equal(hint.hidden,false);
  assert.match(hint.textContent,/HOST_KEY/);
  assert.equal(keyInput.getAttribute("aria-describedby"),hint.id);
  const changeSlot = value => {
    const slot = panel.querySelector("#rsi-prov-slot");
    slot.value = value;
    slot.dispatchEvent({type:"input"});
    slot.dispatchEvent({type:"change"});
  };
  changeSlot("personal");
  rerender();
  assert.equal(signal.aborted,false);
  personal.resolve([{availability:{kind:"configured",source:{kind:"environment",variable:"MY_KEY"}},editable:true}]);
  await new Promise(setImmediate);
  assert.match(panel.querySelector("#rsi-prov-key-hint").textContent,/MY_KEY/);
  assert.match(panel.querySelector("#rsi-prov-secret").placeholder,/MY_KEY/);
  assert.ok(!discovery().hidden);
  assert.deepEqual(checks,[address,[{provider:"deepseek",slot:"personal"}]]);
  for (const name of ["invalid/slot", "密码", "x".repeat(257)]) changeSlot(name);
  assert.equal(checks.length, 2);
  const longest = "A_.-" + "x".repeat(252);
  changeSlot(" " + longest + " ");
  assert.deepEqual(checks.at(-1), [{provider:"deepseek",slot:longest}]);
  changeSlot("  ");
  assert.equal(panel.querySelector("#rsi-prov-slot").value, "default");
  assert.equal(checks.length, 3);
  changeSlot("other");
  assert.ok(discovery().hidden);
  assert.doesNotMatch(panel.querySelector("#rsi-prov-secret").placeholder,/MY_KEY|HOST_KEY|DEEPSEEK_API_KEY/);
  const previous = signal;
  changeSlot("new");
  assert.equal(previous.aborted,true);
  dispose(true);
  assert.equal(signal.aborted,true);
  panel.replaceChildren();
  setup.store.setState(s => ({...s,receipts:[]}));
  assert.equal(panel.childElementCount,0);
});

function mountFirstSetup({doc, root}) {
  const setup = new SetupController({});
  setup.store.setState(s => ({...s, allowed:true, providersSnapshot:{desired_revision:"1",deployments:[]},
    credentialByKey:{"deepseek:default":undefined}}));
  const editor = createModelsSettingsController(doc, {setup}, new SlotRegistry(), {}, {
    rerender() {}, focusSelectedTab() {}, dialogHost:() => root,
  });
  return editor.render(root);
}

test("DeepSeek setup shows catalog hints only for the default endpoint and leaves display names editable", () => {
  const {doc, root} = createTestDom();
  const dispose = mountFirstSetup({doc, root});
  const labels = () => root.querySelectorAll(".rsi-models-summary-name").filter(el => !el.hidden).map(el => el.textContent);
  assert.equal(root.querySelector(".rsi-models-editor-title").textContent,"DeepSeek API");
  assert.equal(root.querySelector(".rsi-models-editor-route").textContent,"deepseek");
  assert.deepEqual(labels(),["DeepSeek-V4.1-Flash","DeepSeek-V4-Pro"]);
  const toggle = () => root.querySelector('[data-action="toggle-model-row-0"]').click();
  toggle();
  const input = root.querySelector("#rsi-model-name-0");
  assert.equal(input.value,"");
  input.value = "My Flash";
  input.dispatchEvent({type:"input"});
  toggle();
  assert.deepEqual(labels(),["My Flash","DeepSeek-V4-Pro"]);
  const endpoint = root.querySelector("#rsi-prov-endpoint");
  endpoint.value = "https://example.invalid";
  endpoint.dispatchEvent({type:"input"});
  assert.deepEqual(labels(),["My Flash"]);
  endpoint.value = "https://api.deepseek.com/";
  endpoint.dispatchEvent({type:"input"});
  assert.deepEqual(labels(),["My Flash","DeepSeek-V4-Pro"]);
  dispose(true);
});

test("Models retires replaced reasoning controls and moves focus with live protocol mappings", () => {
  setLocale("en");
  const { doc, root } = createTestDom();
  const dispose = mountFirstSetup({doc, root});
  const action = name => root.querySelector(`[data-action="${name}"]`);
  action("toggle-model-row-0").click();
  const toggle = () => root.querySelector('[data-model-reasoning-switch="0"]');
  toggle().click();
  const levels = () => root.querySelectorAll("[data-reasoning-level-index]");
  const off = () => root.querySelector('[data-deepseek-fixed-mapping="off"]');
  const retired = off();
  assert.equal(retired.value,"none · /responses");
  const remove = action("remove-reasoning-level-0-1");
  const before = levels().length;
  remove.click();
  remove.click();
  assert.equal(levels().length,before - 1);
  assert.equal(doc.activeElement,levels()[1].querySelector("select"));
  const protocol = root.querySelector("#rsi-prov-protocol");
  protocol.value = "chat-completions";
  protocol.dispatchEvent({type:"change"});
  assert.match(off().value,/chat\/completions$/);
  assert.equal(retired.value,"none · /responses");
  action("add-reasoning-level-0").click();
  assert.equal(doc.activeElement,levels().at(-1).querySelector("select"));
  for (let i = before; i > 0; i--) action("remove-reasoning-level-0-0").click();
  assert.equal(doc.activeElement,action("add-reasoning-level-0"));
  action("reset-model-options-0").click();
  assert.equal(doc.activeElement,toggle());
  dispose(true);
});

test("Models skips unchanged Apply and retries refused writes for keys and unapplied routes", async () => {
  setLocale("en");
  const { doc, root } = createTestDom();
  const panel = doc.createElement("div");
  const dialogHost = doc.createElement("div");
  root.append(panel, dialogHost);

  const writes = [];
  const setup = new SetupController({
    async call(path) {
      if (path.endsWith("/mutation")) writes.push(path);
      if (path.includes("providers/replace/1/mutation")) {
        throw new MuxCallError("domain", "Provider endpoint rejected", { code: "invalid" });
      }
      if (path.includes("provider-credentials/status/3/read")) return [];
      throw new Error(`unexpected call: ${path}`);
    },
  });
  setup.store.setState(s => ({
    ...s,
    allowed: true,
    loading: false,
    providersSnapshot: {
      desired_revision: "1",
      applied_revision: "1",
      applying: false,
      diagnostic: null,
      deployments: [
        {
          provider: "deepseek",
          config: {
            deployment: "deepseek",
            endpoint: "https://api.deepseek.com",
            protocol: "responses",
            credential: { owner: "rsi.ai.provider.deepseek", slot: "default" },
            language_models: {
              "deepseek-flash": {
                context_window_tokens: 128000,
                default_output_reserve_tokens: 4096,
                max_output_reserve_tokens: 8192,
              },
            },
          },
        },
      ],
    },
  }));

  const slots = new SlotRegistry();
  const controller = { setup };
  let disposeRender;
  const rerender = () => {
    disposeRender?.(false);
    panel.replaceChildren();
    disposeRender = modelsCtrl.render(panel);
  };
  const modelsCtrl = createModelsSettingsController(doc, controller, slots, {}, {
    rerender,
    focusSelectedTab: () => {},
    dialogHost: () => dialogHost,
  });
  rerender();

  const edit = () => panel.querySelector('[data-action="edit-provider-deepseek"]');
  const save = () => panel.querySelector('[data-action="save-provider"]').click();
  edit().click();
  save();
  await new Promise(setImmediate);
  assert.deepEqual(writes, []);
  assert.equal(doc.activeElement, edit());
  assert.equal(setup.store.getSnapshot().receipts.length,0);

  edit().click();
  const input = panel.querySelector("#rsi-prov-secret");
  input.value = "typed-key";
  input.dispatchEvent({type:"input"});
  save();
  await new Promise(setImmediate);
  assert.equal(writes.length,1);
  assert.match(writes[0],/providers\/replace/);

  const saveBtnAfter = panel.querySelector('[data-action="save-provider"]');
  assert.ok(saveBtnAfter, "editor must stay open after refused save");
  assert.equal(saveBtnAfter.disabled, false, "Apply button must be re-enabled after refused save");
  assert.equal(saveBtnAfter.textContent, "Apply", "label must return from Applying… to Apply");
  setup.store.setState(s => ({...s, providersSnapshot:{
    ...s.providersSnapshot, applied_revision:"0", diagnostic:"retry",
  }}));
  assert.equal(panel.querySelector('[data-action="save-provider"]'), saveBtnAfter);
  save();
  await new Promise(setImmediate);
  assert.deepEqual(writes,[writes[0],writes[0]]);
  disposeRender?.(true);
});

test("findings #28 and #30: discovery survives store rebuilds, unlocks tabs, keeps toggle focus, and adopts into live rows", async () => {
  setLocale("en");
  const { doc, root } = createTestDom();
  const panel = doc.createElement("div");
  const dialogHost = doc.createElement("div");
  root.append(panel, dialogHost);

  let resolveDiscover;
  let discoverRequest;
  const setup = new SetupController({
    async call(path, payload) {
      if (path.includes("providers/discover/2/read")) {
        discoverRequest = payload.request;
        return await new Promise(resolve => { resolveDiscover = resolve; });
      }
      if (path.includes("provider-credentials/status/3/read")) return [];
      throw new Error(`unexpected call: ${path}`);
    },
  });
  setup.store.setState(s => ({
    ...s,
    allowed: true,
    loading: false,
    providersSnapshot: {
      desired_revision: "1",
      applied_revision: "1",
      applying: false,
      diagnostic: null,
      deployments: [
        {
          provider: "deepseek",
          config: {
            deployment: "deepseek",
            endpoint: "https://api.deepseek.com",
            protocol: "responses",
            credential: { owner: "rsi.ai.provider.deepseek", slot: "default" },
            language_models: {
              "deepseek-flash": {
                context_window_tokens: 128000,
                default_output_reserve_tokens: 4096,
                max_output_reserve_tokens: 8192,
              },
            },
          },
        },
      ],
    },
  }));

  const slots = new SlotRegistry();
  const controller = { setup };
  let disposeRender;
  const rerender = () => {
    disposeRender?.(false);
    panel.replaceChildren();
    disposeRender = modelsCtrl.render(panel);
  };
  const modelsCtrl = createModelsSettingsController(doc, controller, slots, {}, {
    rerender,
    focusSelectedTab: () => {},
    dialogHost: () => dialogHost,
  });
  rerender();

  // Open Add provider card (Catalog mode) and click Discover.
  panel.querySelector('[data-action="add-provider"]').click();
  panel.querySelector('[data-action="discover-models"]').click();
  await new Promise(r => setTimeout(r, 5));
  assert.ok(resolveDiscover, "discovery request must be in flight");
  assert.equal(panel.querySelector("#rsi-add-mode-catalog").disabled, true);
  assert.equal(panel.querySelector("#rsi-add-mode-custom").disabled, true);

  // Simulate an unrelated store rebuild while discovery is pending.
  setup.store.setState(s => ({ ...s, receipts: [] }));
  assert.equal(panel.querySelector("#rsi-add-mode-catalog").disabled, true);

  // Resolve discovery after the rebuild.
  resolveDiscover({
    request: discoverRequest,
    models: [
      { id: "m1", name: "Model One", context_window_tokens: 128000, max_output_tokens: 8192 },
      { id: "m2", name: "Model Two", context_window_tokens: 256000, max_output_tokens: 16384 },
    ],
  });
  await new Promise(r => setTimeout(r, 15));

  // Tabs on the LIVE rebuilt DOM must be unlocked!
  assert.equal(panel.querySelector("#rsi-add-mode-catalog").disabled, false, "Catalog tab must unlock after rebuild");
  assert.equal(panel.querySelector("#rsi-add-mode-custom").disabled, false, "Custom tab must unlock after rebuild");

  // Finding #30: toggling a candidate checkbox must keep DOM node & keyboard focus intact!
  const checkboxes = dialogHost.querySelectorAll('input[type="checkbox"]');
  assert.equal(checkboxes.length, 2);
  const [firstCb, secondCb] = checkboxes;
  firstCb.checked = true;
  firstCb.dispatchEvent({ type: "change" });
  secondCb.focus();
  secondCb.checked = true;
  secondCb.dispatchEvent({ type: "change" });
  assert.equal(doc.activeElement, secondCb, "toggling a candidate must preserve keyboard focus");
  assert.equal(dialogHost.querySelectorAll('input[type="checkbox"]')[1], secondCb, "rows must update in place without rebuilding");

  // Adopt both m1 and m2 -> LIVE panel rows must reflect m1 and m2 immediately!
  dialogHost.querySelector('[data-action="adopt-discovered-models"]').click();
  const visibleModelIds = panel.querySelectorAll(".rsi-models-summary-id").map(el => el.textContent);
  assert.ok(visibleModelIds.includes("m1") && visibleModelIds.includes("m2"), `live rows must include adopted models, got ${JSON.stringify(visibleModelIds)}`);
  disposeRender?.(true);
});

test("finding #31: pressing Tab in model search does not select the highlighted model", () => {
  setLocale("en");
  const { doc } = createTestDom();
  const selected = [];
  const picker = createSearchableModelPicker({
    doc,
    onSelect: ref => selected.push(ref),
  });
  picker.update(
    [
      { deployment: "lab", model: "alpha" },
      { deployment: "lab", model: "beta" },
      { deployment: "lab", model: "gamma" },
      { deployment: "lab", model: "delta" },
      { deployment: "lab", model: "epsilon" },
      { deployment: "lab", model: "zeta" },
    ],
    null,
  );

  picker.searchInput.dispatchEvent({ type: "keydown", key: "ArrowDown" });
  const tabEvent = { type: "keydown", key: "Tab", shiftKey: false, defaultPrevented: false };
  picker.searchInput.dispatchEvent(tabEvent);
  assert.equal(selected.length, 0, "Tab must never commit the highlighted model");
  assert.equal(tabEvent.defaultPrevented, false, "Tab must not be prevented");

  // Enter still commits the highlighted model.
  picker.searchInput.dispatchEvent({ type: "keydown", key: "Enter" });
  assert.equal(selected.length, 1);
  assert.equal(selected[0].model, "beta");
});

test("findings #41 and #44: workspace rename prefills raw stored name, delegates uniqueness to Host, and localizes invalid_input", async () => {
  setLocale("en");
  const { doc, root } = createTestDom();
  const renames = [];
  let nextError = null;
  const sshWs = {
    id: "ws-ssh",
    extraPaths: [],
    name: "api",
    path: "/srv/api",
    location: { kind: "ssh", target: "box" },
  };
  const sameNameWs = {
    id: "ws-other",
    name: "proj",
    path: "/home/u/proj",
    location: { kind: "local" },
  };
  const controller = {
    store: createStore({ workspaces: [sshWs, sameNameWs] }),
    async checkWorkspaceFolders() { return {statuses:["ok"], inside_installation_directory:[]}; },
    async updateWorkspace(id, {name}) {
      if (nextError) throw nextError;
      renames.push([id, name]);
    },
  };

  openEditWorkspace(root, controller, sshWs, () => false, () => {});
  const dialog = root.querySelector("dialog");
  assert.ok(dialog);
  const input = dialog.querySelector("input");
  const saveBtn = dialog.querySelector(".rsi-btn-primary");

  // Finding #41: seeded with raw stored name "api", NOT composite "api · box", and Save starts disabled.
  assert.equal(input.value, "api");
  assert.equal(saveBtn.disabled, true);
  input.dispatchEvent({ type: "keydown", key: "Enter" });
  assert.deepEqual(renames, [], "Enter without changing the stored name must not send a rename");

  // Finding #44: renaming to another workspace's existing name ("proj") is allowed client-side (Host decides).
  input.value = "proj";
  input.dispatchEvent({ type: "input" });
  assert.equal(saveBtn.disabled, false, "client must not block duplicate names allowed by Host");

  // Host invalid_input surfaces localized error and re-enables form.
  nextError = new MuxCallError("domain", "Domain operation failed: invalid_input", { code: "invalid_input" });
  saveBtn.click();
  await new Promise(r => setTimeout(r, 10));
  const alert = dialog.querySelector('[role="alert"]');
  assert.match(alert.textContent, /1–256 bytes/);
  assert.equal(saveBtn.disabled, false);

  // Successful rename sends exact trimmed name and closes dialog.
  nextError = null;
  saveBtn.click();
  await new Promise(r => setTimeout(r, 10));
  assert.deepEqual(renames, [["ws-ssh", "proj"]]);
  assert.equal(dialog.open, false);
});

test("remote workspace edits follow saved fields until edited and only check refused folder drafts", async () => {
  setLocale("en");
  const { root } = createTestDom();
  const workspace = { id:"one", name:"Alpha", path:"/alpha", extraPaths:[], environmentRevision:1, location:{kind:"ssh",target:"remote"} };
  const store = createStore({ workspaces:[workspace] });
  const checked = [];
  let failure = new MuxCallError("disconnected", "Disconnected");
  const controller = {
    store,
    async checkWorkspaceFolders(_id, paths) { checked.push(paths); return {statuses:paths.map(() => "ok"), inside_installation_directory:[]}; },
    async updateWorkspace() { throw failure; },
  };
  openEditWorkspace(root, controller, workspace, () => false, choose => choose("/draft"));
  const dialog = root.querySelector("dialog");
  const input = dialog.querySelector("input");
  store.setState({workspaces:[{...workspace, name:"Beta", path:"/beta", environmentRevision:2}]});
  assert.equal(input.value,"Beta");
  assert.match(dialog.querySelector("ol").textContent,/beta/);
  input.value = "Mine";
  input.dispatchEvent({type:"input"});
  dialog.querySelector(".rsi-add-folder").click();
  store.setState({workspaces:[{...workspace, name:"Gamma", path:"/gamma", environmentRevision:3}]});
  assert.equal(input.value,"Mine");
  assert.match(dialog.querySelector("ol").textContent,/draft/);
  const save = dialog.querySelector(".rsi-btn-primary");
  await save.onclick();
  assert.equal(dialog.querySelector('[role="alert"]').textContent,"Disconnected");
  assert.deepEqual(checked,[["/alpha"],["/beta"],["/gamma"]]);
  failure = new MuxCallError("domain", "Folder rejected", {code:"invalid_input"});
  await save.onclick();
  assert.deepEqual(checked.at(-1),["/beta","/draft"]);
  dialog.close();
  store.setState({workspaces:[workspace]});
  assert.equal(checked.length,4);
});
