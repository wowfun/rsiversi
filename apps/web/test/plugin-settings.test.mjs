import assert from "node:assert/strict";
import test from "node:test";
import { SetupController } from "../src/models/setup-store.ts";
import { setLocale } from "../src/kernel/i18n.ts";
import { SlotRegistry } from "../src/kernel/slots.ts";
import { mountPluginSettings } from "../src/plugins/plugin-settings.ts";

class FakeElement {
  constructor(tag, doc) {
    this.tagName = tag.toUpperCase();
    this.ownerDocument = doc;
    this.children = [];
    this.parentNode = null;
    this.className = "";
    this.textContent = "";
    this.type = "";
    this.name = "";
    this.id = "";
    this.value = "";
    this.min = "";
    this.max = "";
    this.inputMode = "";
    this.htmlFor = "";
    this.label = "";
    this.required = false;
    this.checked = false;
    this.selected = false;
    this.disabled = false;
    this.hidden = false;
    this.open = false;
    this.tabIndex = 0;
    this.autocomplete = "";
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
  get valueAsNumber() {
    return this.value === "" ? Number.NaN : Number(this.value);
  }
  get childElementCount() {
    return this.children.length;
  }
  get lastChild() {
    return this.children[this.children.length - 1] ?? null;
  }
  append(...nodes) {
    for (const node of nodes) {
      if (typeof node === "string") continue;
      if (node.parentNode) node.remove();
      node.parentNode = this;
      this.children.push(node);
      if (this.tagName === "SELECT" && node.tagName === "OPTION" && node.selected) {
        this.value = node.value;
      }
      if (this.tagName === "SELECT" && node.tagName === "OPTGROUP") {
        for (const opt of node.children) {
          if (opt.selected) this.value = opt.value;
        }
      }
    }
  }
  prepend(...nodes) {
    for (let i = nodes.length - 1; i >= 0; i--) {
      const node = nodes[i];
      if (typeof node === "string") continue;
      if (node.parentNode) node.remove();
      node.parentNode = this;
      this.children.unshift(node);
    }
  }
  replaceChildren(...nodes) {
    for (const child of this.children) child.parentNode = null;
    this.children = [];
    if (this.tagName === "SELECT") this.value = "";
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
  dispatchEvent(ev) {
    const event = { target: this, preventDefault() {}, ...ev };
    let cur = this;
    while (cur) {
      for (const fn of cur.listeners.get(event.type) ?? []) fn.call(cur, event);
      cur = cur.parentNode;
    }
  }
  click() {
    if (this.disabled) return;
    this.dispatchEvent({ type: "click" });
  }
  focus() {
    this.ownerDocument.activeElement = this;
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
    createElementNS(_ns, tag) {
      return new FakeElement(tag, doc);
    },
  };
  doc.body = new FakeElement("body", doc);
  return doc;
}

const flush = () => new Promise(resolve => setTimeout(resolve, 10));

test("closing a Shell form retires its pending save and keeps the controls locked", async () => {
  setLocale("en");
  const doc = makeDoc();
  const host = doc.createElement("div");
  doc.body.append(host);
  const value = {timeout_ms: 8000, output_bytes: 65536};
  const version = {scope_id: "s", revision: "2"};
  const reply = Promise.withResolvers();
  const calls = [];
  const mux = {
    async call(path) {
      calls.push(path);
      return path.endsWith("/settings/describe/3/read")
        ? {namespace: "rsi.shell", value, version, overridden: [], writable: true}
        : reply.promise;
    },
  };
  const view = mountPluginSettings(host, "shell", {mux}, new SlotRegistry());
  await flush();
  const input = host.find(el => el.name === "timeout_ms");
  const form = host.find(el => el.tagName === "FORM");
  input.value = "9500";
  input.dispatchEvent({ type: "input" });
  form.dispatchEvent({ type: "submit" });
  assert.equal(input.disabled, true);
  view.dispose();
  reply.resolve({scope_id: "s", revision: "3", value: {...value, timeout_ms: 9500}});
  await flush();
  assert.equal(input.disabled, true);
  assert.equal(calls.length, 2);
});

test("shell settings shows Overridden badge and resets one field without disturbing other overrides", async () => {
  setLocale("en");
  const doc = makeDoc();
  const host = doc.createElement("div");
  doc.body.append(host);
  const calls = [];
  let rev = "3";
  let state = { timeout_ms: 8000, output_bytes: 8101 };
  let overridden = ["output_bytes", "timeout_ms"];
  const mux = {
    async call(path, input) {
      calls.push([path, input]);
      if (path.endsWith("/settings/describe/3/read")) {
        return {
          namespace: input.namespace,
          version: { scope_id: "s1", revision: rev },
          value: structuredClone(state),
          overridden: [...overridden],
          writable: true,
        };
      }
      if (path.endsWith("/settings/reset_field/1/mutation")) {
        assert.equal(input.expected.revision, rev);
        rev = String(Number(rev) + 1);
        overridden = overridden.filter(k => k !== input.field);
        if (input.field === "timeout_ms") state.timeout_ms = 120000;
        if (input.field === "output_bytes") state.output_bytes = 65536;
        return { scope_id: "s1", revision: rev, value: { ...state } };
      }
      throw new Error("unexpected path " + path);
    },
  };

  const view = mountPluginSettings(host, "shell", {mux}, new SlotRegistry());
  await flush();

  assert.equal(calls.length, 1);
  assert.match(calls[0][0], /settings\/describe\/3\/read$/);
  const timeoutBadge = host.find(el => el.dataset.overriddenField === "timeout_ms");
  const outputBadge = host.find(el => el.dataset.overriddenField === "output_bytes");
  const timeoutReset = host.find(el => el.dataset.action === "reset-field-timeout_ms");
  const timeoutInput = host.find(el => el.name === "timeout_ms");
  const outputInput = host.find(el => el.name === "output_bytes");

  assert.equal(timeoutBadge.hidden, false);
  assert.equal(outputBadge.hidden, false);
  assert.equal(timeoutReset.hidden, false);
  assert.equal(timeoutInput.value, "8000");

  // Unsaved edit on output_bytes stays intact when resetting timeout_ms.
  outputInput.value = "9999";
  outputInput.dispatchEvent({ type: "input" });

  timeoutReset.click();
  await flush();

  assert.equal(timeoutInput.value, "120000");
  assert.equal(timeoutBadge.hidden, true);
  assert.equal(timeoutReset.hidden, true);
  assert.equal(outputBadge.hidden, false);
  assert.equal(outputInput.value, "9999");
  assert.ok(calls.some(([p, body]) => p.endsWith("/settings/reset_field/1/mutation") && body.field === "timeout_ms"));
  view.dispose();
});

test("subagent settings saves default_model and allowed_models and resets them cleanly when returned to inherit", async () => {
  setLocale("en");
  const doc = makeDoc();
  const host = doc.createElement("div");
  doc.body.append(host);
  let rev = "1";
  let state = { max_depth: 8, max_live: 4095 };
  let overridden = [];
  const calls = [];
  const mux = {
    async call(path, input) {
      calls.push([path, input]);
      if (path.endsWith("/models/list/1/read")) {
        return {
          models: [
            { deployment: "deepseek", model: "deepseek-flash" },
            { deployment: "openai", model: "gpt-5-mini" },
          ],
          has_more: false,
        };
      }
      if (path.endsWith("/settings/describe/3/read")) {
        return {
          namespace: "rsi.subagent",
          version: { scope_id: "sub1", revision: rev },
          value: structuredClone(state),
          overridden: [...overridden],
          writable: true,
        };
      }
      if (path.endsWith("/settings/set_fields/2/mutation")) {
        assert.equal(input.expected.revision, rev);
        rev = String(Number(rev) + 1);
        state = { ...state, ...input.fields };
        for (const k of Object.keys(input.fields)) {
          if (!overridden.includes(k)) overridden.push(k);
        }
        return { scope_id: "sub1", revision: rev, value: structuredClone(state) };
      }
      if (path.endsWith("/settings/reset_field/1/mutation")) {
        assert.equal(input.expected.revision, rev);
        rev = String(Number(rev) + 1);
        delete state[input.field];
        overridden = overridden.filter(k => k !== input.field);
        return { scope_id: "sub1", revision: rev, value: structuredClone(state) };
      }
      throw new Error("unexpected path " + path);
    },
  };

  const view = mountPluginSettings(host, "subagent", {mux,setup:new SetupController(mux)}, new SlotRegistry());
  await flush();

  const defaultSelect = host.find(el => el.name === "default_model");
  const policySelect = host.find(el => el.name === "allowed_models_mode");
  const form = host.find(el => el.tagName === "FORM");
  const saveBtn = host.find(el => el.type === "submit");

  // Select default model + allowlist with one model.
  defaultSelect.value = "deepseek\0deepseek-flash";
  defaultSelect.dispatchEvent({ type: "change" });
  policySelect.value = "allowlist";
  policySelect.dispatchEvent({ type: "change" });
  // Empty allowlist must block save.
  assert.equal(saveBtn.disabled, true);

  const flashCb = host.find(el => el.dataset.subagentModel === "deepseek/deepseek-flash");
  assert.ok(flashCb);
  flashCb.checked = true;
  flashCb.dispatchEvent({ type: "change" });
  assert.equal(saveBtn.disabled, false);

  form.dispatchEvent({ type: "submit" });
  await flush();

  assert.deepEqual(state.default_model, { deployment: "deepseek", model: "deepseek-flash" });
  assert.deepEqual(state.allowed_models, [{ deployment: "deepseek", model: "deepseek-flash" }]);
  assert.equal(host.find(el => el.dataset.overriddenField === "default_model").hidden, false);
  assert.equal(host.find(el => el.dataset.overriddenField === "allowed_models").hidden, false);

  // Returning both to Inherit resets both fields via reset_field so unused keys stay absent.
  defaultSelect.value = "";
  defaultSelect.dispatchEvent({ type: "change" });
  policySelect.value = "inherit";
  policySelect.dispatchEvent({ type: "change" });
  assert.equal(saveBtn.disabled, false);
  form.dispatchEvent({ type: "submit" });
  await flush();

  assert.equal("default_model" in state, false);
  assert.equal("allowed_models" in state, false);
  assert.equal(host.find(el => el.dataset.overriddenField === "default_model").hidden, true);
  assert.equal(host.find(el => el.dataset.overriddenField === "allowed_models").hidden, true);
  view.dispose();
});

test("web search settings loads retrieval/providers/1 dynamically, retries after error, and resets toggles", async () => {
  setLocale("en");
  const doc = makeDoc();
  const host = doc.createElement("div");
  doc.body.append(host);
  let providerCalls = 0;
  let rev = "2";
  const state = { web_fetch: true, web_search: false };
  let overridden = ["web_fetch"];
  const mux = {
    async call(path, input) {
      if (path.endsWith("/retrieval/providers/1/read")) {
        providerCalls++;
        if (providerCalls === 1) throw new Error("temporary");
        return {
          search: [{ id: "exa", title: "Exa Search", description: "Exa API search", requires_credential: true }],
          fetch: [{ id: "local", title: "Local HTTP/S Fetch", description: "Direct fetch", requires_credential: false }],
        };
      }
      if (path.endsWith("/settings/describe/3/read")) {
        return {
          namespace: "rsi.retrieval",
          version: { scope_id: "r1", revision: rev },
          value: structuredClone(state),
          overridden: [...overridden],
          writable: true,
        };
      }
      if (path.endsWith("/settings/reset_field/1/mutation")) {
        rev = String(Number(rev) + 1);
        state[input.field] = false;
        overridden = overridden.filter(k => k !== input.field);
        return { scope_id: "r1", revision: rev, value: { ...state } };
      }
      throw new Error("unexpected path " + path);
    },
  };

  const view = mountPluginSettings(host, "search", {mux}, new SlotRegistry());
  await flush();

  const retryBtn = host.find(el => el.dataset.action === "retry-retrieval-providers");
  assert.ok(retryBtn, "must render retry button when provider discovery fails");
  const search = host.find(el => el.name === "web_search");
  const enable = search.find(el => el.value === "true");
  assert.equal(enable.disabled, true, "a failed read cannot offer a provider");
  const account = host.find(el => el.tagName === "SUMMARY");
  assert.equal(account.textContent, "Exa API key");
  const fetch = host.find(el => el.name === "web_fetch");
  fetch.value = "false";
  fetch.dispatchEvent({type:"change"});
  retryBtn.focus();
  retryBtn.click();
  await flush();

  assert.equal(providerCalls, 2);
  assert(doc.activeElement === search, "the retiring Retry button must not leave focus behind");
  assert.equal(fetch.value, "false", "discovery must not reset the draft");
  assert(host.find(el => el.tagName === "SUMMARY") === account);
  const hint = host.find(el => el.dataset.retrievalProvider === "exa");
  assert.equal(search.getAttribute("aria-describedby"), hint.id);
  const explanation = hint.textContent;
  assert.match(explanation, /If this Host has no Exa API key.*send search queries to Exa.*choose Exa Search/);
  assert.equal(enable.disabled, false);
  assert.ok(host.find(el => el.dataset.retrievalProvider === "local"));
  search.value = "true";
  search.dispatchEvent({ type: "change" });
  assert.match(hint.textContent, /send search queries to Exa using the API key/);
  const discard = host.find(el => el.dataset.action === "discard-plugin-settings");
  assert.equal(discard.hidden, false);
  discard.click();
  assert.equal(search.value, "false");
  assert.equal(hint.textContent, explanation);
  assert.equal(fetch.value, "true");
  assert.equal(discard.hidden, true);
  assert.equal(providerCalls, 2);

  const resetFetch = host.find(el => el.dataset.action === "reset-field-web_fetch");
  assert.equal(resetFetch.hidden, false);
  resetFetch.click();
  await flush();
  assert.equal(host.find(el => el.name === "web_fetch").value, "false");
  assert.equal(resetFetch.hidden, true);
  view.dispose();
});
