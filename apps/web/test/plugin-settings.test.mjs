import assert from "node:assert/strict";
import test from "node:test";
import { readHostPlugins } from "../src/models/plugin-catalog.ts";
import { SetupController } from "../src/models/setup-store.ts";
import { createStore } from "../src/kernel/store.ts";
import { setLocale } from "../src/kernel/i18n.ts";
import { SlotRegistry } from "../src/kernel/slots.ts";
import { mountPluginSettings } from "../src/plugins/plugin-settings.ts";
import { credentialEditor } from "../src/plugins/plugin-configuration.ts";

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
  get selectedOptions() {
    return this.findAll(el => el.tagName === "OPTION" && el.value === this.value);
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
  contains(element) {
    return Boolean(this.find(node => node === element));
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
  querySelector(tag) {
    return this.find(node => node.tagName === tag.toUpperCase());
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

test("Host plugin pages bind configuration links to the requested ordered inventory", async () => {
  const context = {target:{kind:"host"}};
  const observed = {plugin:"demo",state:"unloading"};
  const configured = {instance:"\ue000",desired_plugin:"demo",enabled:true,observed:null};
  const retiring = {instance:"\u{10000}",desired_plugin:null,enabled:false,observed};
  const page = {context,offset:32,total:34,next_offset:null,plugins:[configured,retiring]};
  const read = reply => readHostPlugins({call:async () => reply}, 32, new AbortController().signal);
  assert.deepEqual((await read(page)).plugins, page.plugins);
  const shrunk = {...page,total:1,plugins:[]};
  assert.deepEqual((await read(shrunk)).plugins, []);
  for (const change of [
    {context:{target:{kind:"session"}}}, {offset:0}, {total:35}, {total:33.5}, {next_offset:32},
    {plugins:[configured,configured]}, {plugins:[retiring,configured]},
  ]) await assert.rejects(read({...page,...change}));
  for (const change of [
    {instance:"\u{10000}\nb"}, {instance:"🚀".repeat(65)}, {enabled:"false"}, {desired_plugin:""},
    {enabled:true}, {observed:null}, {observed:{...observed,state:"invented"}},
  ]) await assert.rejects(read({...page,plugins:[configured,{...retiring,...change}]}));
});

test("retrieval key status binds to the selected owner and a successful save needs no follow-up read", async () => {
  setLocale("en");
  const doc = makeDoc();
  const calls = [];
  const controller = new AbortController();
  const mux = {
    async call(path, input) {
      calls.push([path.split("/").at(-3), input]);
      assert.match(path, /\/retrieval-credential\//);
      if (input.secret) return {removed: null};
      return {provider: calls.length === 1 ? "exa" : "deepseek", availability: {kind: "missing"}, editable: true};
    },
  };
  credentialEditor(doc.body, mux, controller.signal, "deepseek");
  await flush();
  assert.equal(doc.body.querySelector("input"), null, "mismatched status cannot expose controls");
  doc.body.querySelector("button").click();
  await flush();
  const secret = doc.body.querySelector("input");
  secret.value = "fixture";
  secret.dispatchEvent({type:"input"});
  secret.dispatchEvent({type:"keydown", key:"Enter", isComposing:true});
  assert.equal(calls.length, 2);
  secret.dispatchEvent({type:"keydown", key:"Enter"});
  assert.equal(secret.value, "");
  await flush();
  assert.equal(doc.body.querySelector("p").textContent, "Credential saved");
  assert.deepEqual(calls, [
    ["status", {provider: "deepseek"}],
    ["status", {provider: "deepseek"}],
    ["set", {provider: "deepseek", secret: "fixture"}],
  ]);
  controller.abort();
});

test("retrieval key controls reject invalid edit access and ambiguous write receipts without replay", async () => {
  setLocale("en");
  const doc = makeDoc();
  const calls = [];
  const status = {provider:"exa", availability:{kind:"missing"}, editable:true};
  const replies = [
    {...status, editable:"false"}, status, {removed:true},
    {...status,availability:{kind:"configured",source:{kind:"file"}}}, {removed:null}, status,
  ];
  const mux = {async call(path) {
    calls.push(path.split("/").at(-3));
    return replies.shift();
  }};
  const controller = new AbortController();
  credentialEditor(doc.body, mux, controller.signal, "exa");
  await flush();
  const retry = async () => {
    assert.equal(doc.body.querySelector("input"),null);
    doc.body.find(el => el.textContent === "Refresh").click();
    await flush();
  };
  await retry();
  const secret = doc.body.querySelector("input");
  secret.value = "fixture";
  secret.dispatchEvent({type:"input"});
  secret.dispatchEvent({type:"keydown",key:"Enter"});
  await flush();
  assert.equal(secret.value,"");
  assert.match(doc.body.querySelector("p").textContent,/Could not confirm/);
  await retry();
  doc.body.find(el => el.textContent === "Disconnect").click();
  doc.body.find(el => el.textContent === "Remove credential").click();
  await flush();
  assert.match(doc.body.querySelector("p").textContent,/Could not confirm/);
  await retry();
  assert.deepEqual(calls, ["status","status","set","status","unset","status"]);
  controller.abort();
});

test("closing a Shell form retires its pending save and keeps the controls locked", async () => {
  setLocale("en");
  const doc = makeDoc();
  const host = doc.createElement("div");
  doc.body.append(host);
  const value = {timeout_ms: 8000, output_bytes: 65536};
  const version = {scope_id: "s", revision: 2};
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
  reply.resolve({scope_id: "s", revision: 3, value: {...value, timeout_ms: 9500}});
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
  let rev = 3;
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
      if (path.endsWith("/settings/reset_fields/1/mutation")) {
        assert.equal(input.expected.revision, rev);
        rev++;
        overridden = overridden.filter(k => !input.fields.includes(k));
        if (input.fields.includes("timeout_ms")) state.timeout_ms = 120000;
        if (input.fields.includes("output_bytes")) state.output_bytes = 65536;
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

  timeoutReset.focus();
  timeoutReset.click();
  await flush();

  assert(doc.activeElement === timeoutInput, "A fast reset must move focus before the old control disappears");
  assert.equal(timeoutInput.value, "120000");
  assert.equal(timeoutBadge.hidden, true);
  assert.equal(timeoutReset.hidden, true);
  assert.equal(outputBadge.hidden, false);
  assert.equal(outputInput.value, "9999");
  assert.deepEqual(calls.filter(([path]) => path.endsWith("/settings/reset_fields/1/mutation"))
    .map(([, body]) => body.fields), [["timeout_ms"]]);
  view.dispose();
});

test("Subagent toggles live, keeps drafts, enforces the manual limit and preserves the automatic default", async () => {
  setLocale("en");
  const doc = makeDoc();
  const host = doc.createElement("div");
  doc.body.append(host);
  let rev = 1;
  let state = { max_depth: 8, max_live: 4095, enabled:false };
  let overridden = [];
  const calls = [];
  const mux = {
    async call(path, input) {
      calls.push([path, input]);
      if (path.endsWith("/models/list/1/read")) {
        return {
          models: [
            { deployment: "lab", model: "vendor/chat" },
            { deployment: "lab/vendor", model: "chat" },
          ],
          display_names: {lab:{"vendor/chat":"Fast chat"}},
          has_more: false,
        };
      }
      if (path.endsWith("/settings/describe/3/read")) {
        return {
          namespace: "rsi.subagent",
          metadata: {schema:{properties:{allowed_models:{maxItems:1}}}},
          version: { scope_id: "sub1", revision: rev },
          value: structuredClone(state),
          overridden: [...overridden],
          writable: true,
        };
      }
      if (path.endsWith("/settings/set_fields/2/mutation")) {
        assert.equal(input.expected.revision, rev);
        rev++;
        state = { ...state, ...input.fields };
        for (const k of Object.keys(input.fields)) {
          if (!overridden.includes(k)) overridden.push(k);
        }
        return { scope_id: "sub1", revision: rev, value: structuredClone(state) };
      }
      if (path.endsWith("/settings/reset_fields/1/mutation")) {
        assert.equal(input.expected.revision, rev);
        rev++;
        for (const field of input.fields) delete state[field];
        overridden = overridden.filter(k => !input.fields.includes(k));
        return { scope_id: "sub1", revision: rev, value: structuredClone(state) };
      }
      throw new Error("unexpected path " + path);
    },
  };

  const hostOwner = createStore(true);
  const view = mountPluginSettings(host, "subagent", {mux,setup:new SetupController(mux),hostOwner}, new SlotRegistry());
  await flush();

  const defaultSelect = host.find(el => el.name === "default_model");
  const master = host.find(el => el.name === "enabled");
  const parent = host.find(el => el.name === "allow_parent_model");
  const form = host.find(el => el.tagName === "FORM");
  const save = host.find(el => el.type === "submit");
  const limit = host.find(el => el.name === "max_live");
  const toggle = box => {
    box.checked = !box.checked;
    box.dispatchEvent({type:"change"});
  };
  const choose = value => {
    defaultSelect.value = value;
    defaultSelect.dispatchEvent({type:"change"});
  };
  const options = defaultSelect.findAll(el => el.tagName === "OPTION");
  assert.deepEqual(options.map(opt => opt.value),["","lab / vendor/chat","lab/vendor / chat"]);
  assert.equal(master.getAttribute("role"),"switch");
  assert.equal(master.checked,false);
  limit.value = "2";
  limit.dispatchEvent({type:"input"});
  toggle(master);
  await flush();
  assert.deepEqual(calls.at(-1)[1].fields,{enabled:true,allow_parent_model:false});
  assert.equal(limit.value,"2");
  assert.equal(parent.disabled,true);
  assert.equal(parent.checked,true);
  const allowed = host.find(el => el.dataset.subagentModel === "lab / vendor/chat");
  const other = host.find(el => el.dataset.subagentModel === "lab/vendor / chat");
  assert.notEqual(allowed,other);
  assert(allowed.parentNode.find(el => el.textContent === "Fast chat"));
  const group = allowed.parentNode.parentNode.parentNode;
  group.find(el => el.textContent === "Select all").click();
  assert(allowed.checked && !other.checked);
  group.find(el => el.textContent === "Clear").click();
  assert(!allowed.checked && !other.checked);
  toggle(allowed);
  toggle(other);
  assert.equal(save.disabled,true);
  assert.match(host.find(el => el.getAttribute("role") === "alert" && !el.hidden).textContent,/1/);
  toggle(other);
  choose(options[2].value);
  assert.equal(save.disabled,false);
  assert(other.checked && other.disabled);
  assert(!parent.checked && !parent.disabled);
  toggle(parent);

  toggle(master);
  await flush();
  assert.deepEqual(calls.at(-1)[1].fields,{enabled:false});
  assert.equal(state.default_model,undefined);
  toggle(master);
  await flush();
  assert.deepEqual(calls.at(-1)[1].fields,{enabled:true});
  assert.equal(defaultSelect.selectedOptions[0],options[2]);
  assert(parent.checked && allowed.checked);
  form.dispatchEvent({type:"submit"});
  await flush();
  assert.deepEqual(calls.at(-1)[1].fields,{
    max_live:2,default_model:{deployment:"lab/vendor",model:"chat"},
    allowed_models:[{deployment:"lab",model:"vendor/chat"}],allow_parent_model:true,
  });
  assert.equal(save.disabled,true);
  choose(options[1].value);
  assert(allowed.checked && allowed.disabled && !other.checked && !other.disabled);
  choose(options[2].value);
  assert(allowed.checked && !allowed.disabled);
  assert.equal(save.disabled,true);
  limit.value = "3";
  limit.dispatchEvent({type:"input"});
  form.dispatchEvent({type:"submit"});
  await flush();
  assert.deepEqual(calls.at(-1)[1].fields,{max_live:3});
  assert.equal(host.find(el => el.dataset.subagentModel === allowed.dataset.subagentModel),allowed);
  for (const field of ["default_model","allowed_models","allow_parent_model","enabled"]) {
    assert.equal(host.find(el => el.dataset.overriddenField === field).hidden,false);
  }

  hostOwner.setState(false);
  assert.equal(master.disabled,true);
  assert.equal(limit.disabled,true);
  hostOwner.setState(true);
  assert.equal(master.disabled,false);
  choose("");
  form.dispatchEvent({type:"submit"});
  await flush();
  assert.deepEqual(calls.at(-1)[1].fields,["default_model"]);
  assert.equal(parent.disabled,true);
  assert.equal(allowed.checked,true);
  host.find(el => el.dataset.action === "reset-field-allowed_models").click();
  await flush();
  assert.equal(state.allowed_models,undefined);
  assert.equal(host.find(el => el.dataset.overriddenField === "allowed_models").hidden,true);
  assert(!allowed.checked);
  const linked = host.find(el => el.dataset.action === "reset-field-allow_parent_model");
  assert.equal(linked.textContent,"Turn off and reset");
  linked.click();
  await flush();
  assert.deepEqual(calls.at(-1)[1].fields,["allow_parent_model","enabled"]);
  assert.equal(master.checked,false);
  assert.equal(state.max_live,3);
  view.dispose();
});

test("Subagent shares startup reads and only cancels a first catalog it started", async () => {
  const requests = [];
  const mux = {async call(path, _input, signal) {
    if (path.endsWith("/models/list/1/read")) {
      const page = Promise.withResolvers();
      requests.push({signal,...page});
      return page.promise;
    }
    if (path.endsWith("/settings/describe/3/read")) return {
      namespace:"rsi.subagent", version:{scope_id:"sub",revision:1}, writable:true,
      value:{max_depth:2,max_live:4},
    };
    throw Error(path);
  }};
  const open = setup => {
    const host = makeDoc().body;
    const view = mountPluginSettings(host, "subagent", {mux,setup,hostOwner:createStore(true)}, new SlotRegistry());
    const choices = () => host.find(el => el.name === "default_model")
      .findAll(el => el.tagName === "OPTION").map(el => el.value);
    return {choices,dispose:view.dispose};
  };
  const startup = new SetupController(mux);
  const first = startup.refreshConfiguredModels();
  open(startup).dispose();
  assert.equal(requests.length,1);
  assert(!requests[0].signal.aborted);
  requests.shift().resolve({models:[],has_more:false});
  await first;
  assert(startup.store.getSnapshot().catalogLoaded);

  const left = new SetupController(mux);
  open(left).dispose();
  assert(requests[0].signal.aborted);
  requests.shift().resolve({models:[],has_more:false});
  await flush();
  assert(!left.store.getSnapshot().catalogLoaded);

  const current = {deployment:"fresh",model:"chat"};
  const oldPage = {models:[{deployment:"retired",model:"old"}],has_more:false};
  for (const staleFirst of [true,false]) {
    const setup = new SetupController(mux);
    const view = open(setup);
    const stale = requests.shift();
    const changed = setup.refreshConfiguredModels();
    assert(stale.signal.aborted);
    if (staleFirst) {
      stale.resolve(oldPage);
      await flush();
      assert.deepEqual(view.choices(),[""]);
    }
    requests.shift().resolve({models:[current],has_more:false});
    await changed;
    const description = {model:current,profile:{}};
    setup.rememberDescription(description);
    if (!staleFirst) stale.resolve(oldPage);
    await flush();
    assert.deepEqual(view.choices(),["","fresh / chat"]);
    assert.deepEqual(setup.store.getSnapshot().configuredModels,[current]);
    assert.equal(setup.cachedDescription("fresh / chat"),description);
    assert.equal(requests.length,0);
    view.dispose();
  }
});

test("Subagent keeps saved routes reversible while a missing catalog is retried", async () => {
  setLocale("en");
  const doc = makeDoc();
  const saved = {deployment:"lab/vendor", model:"chat"};
  const other = {deployment:"lab", model:"vendor/chat"};
  let reads = 0;
  const mux = {async call(path) {
    if (path.endsWith("/models/list/1/read")) {
      if (!reads++) throw Error("offline");
      return {models:[saved], has_more:false};
    }
    if (path.endsWith("/settings/describe/3/read")) return {
      namespace:"rsi.subagent",version:{scope_id:"sub1",revision:1},writable:true,
      value:{enabled:true,max_depth:1,max_live:2,default_model:saved,allowed_models:[other]},
      overridden:["default_model","allowed_models"],
    };
    throw Error(path);
  }};
  const host = doc.body;
  const view = mountPluginSettings(host,"subagent",{mux,setup:new SetupController(mux),hostOwner:createStore(true)},new SlotRegistry());
  await flush();
  const select = host.find(el => el.name === "default_model");
  assert.equal(select.value,"lab/vendor / chat");
  assert.equal(select.selectedOptions[0].textContent,"lab/vendor / chat");
  assert(!host.find(el => el.textContent.includes("Currently unavailable")));
  const otherRoute = () => host.find(el => el.dataset.subagentModel === "lab / vendor/chat");
  otherRoute().checked = false;
  otherRoute().dispatchEvent({type:"change"});
  const hint = host.find(el => el.id === "rsi-pluginSettings-subagent-modelPolicy-hint");
  assert.doesNotMatch(hint.textContent,/saved list/);
  assert.equal(otherRoute().checked,false);
  const retry = host.find(el => el.dataset.action === "retry-subagent-models");
  retry.focus();
  retry.click();
  assert(doc.activeElement === select);
  otherRoute().focus();
  await flush();
  assert(doc.activeElement === otherRoute());
  retry.click();
  assert.equal(reads,2);
  assert.equal(select.selectedOptions.length,1);
  assert.equal(select.selectedOptions[0].textContent,"lab/vendor / chat");
  const locked = host.find(el => el.dataset.subagentModel === "lab/vendor / chat");
  assert(locked.checked && locked.disabled);
  assert.equal(otherRoute().checked,false);
  assert(host.find(el => el.textContent === "Currently unavailable"));
  otherRoute().checked = true;
  otherRoute().dispatchEvent({type:"change"});
  assert.match(hint.textContent,/saved list/);
  assert.equal(host.find(el => el.type === "submit").disabled,true);
  view.dispose();
});

test("web provider discovery does not imply Off while the settings read fails", async () => {
  setLocale("en");
  const host = makeDoc().body;
  let reads = 0;
  const mux = {async call(path) {
    if (path.endsWith("/retrieval/providers/2/read")) return {
      search:[{id:"exa",title:"Exa",description:"Search",credential:"exa"}],fetch:[],
    };
    if (path.endsWith("/settings/describe/3/read")) {
      if (!reads++) throw Error("offline");
      return {namespace:"rsi.retrieval",version:{scope_id:"s",revision:1},writable:true,
        value:{web_search:"exa",web_fetch:"disabled"},overridden:[]};
    }
    throw Error(path);
  }};
  const view = mountPluginSettings(host,"search",{mux},new SlotRegistry());
  await flush();
  const key = host.find(el => el.tagName === "SUMMARY");
  const search = host.find(el => el.name === "web_search");
  const hint = host.find(el => el.id === search.getAttribute("aria-describedby"));
  assert(key && search.disabled);
  assert.equal(hint.textContent,"");
  const reload = host.find(el => el.textContent === "Reload");
  reload.focus();
  reload.click();
  await flush();
  assert.equal(search.value,"exa");
  assert.match(hint.textContent,/send queries to Exa/);
  assert(key.isConnected && host.ownerDocument.activeElement === search);
  view.dispose();
});

test("web search publishes complete provider lists and keeps alternatives for an unavailable saved choice", async () => {
  setLocale("en");
  const doc = makeDoc();
  const host = doc.createElement("div");
  doc.body.append(host);
  const available = {id:"deepseek-search-api",title:"DeepSeek",description:"Search",credential:"deepseek"};
  const local = {id:"local",title:"Direct fetch",description:"Fetch",credential:null};
  let fetch = null;
  const view = mountPluginSettings(host, "search", {mux:{async call(path) {
    if (path.endsWith("/settings/describe/3/read")) return {
      namespace:"rsi.retrieval",version:{scope_id:"s",revision:1},writable:true,
      value:{web_search:"exa",web_fetch:"disabled"},
    };
    if (path.endsWith("/retrieval/providers/2/read")) return {search:[available],fetch};
    throw new Error("unexpected request " + path);
  }}}, new SlotRegistry());
  await flush();
  const search = host.find(el => el.name === "web_search");
  const values = () => search.children.map(el => el.value);
  for (const next of [[local,local],[{...local,title:"中".repeat(43)}],[local]]) {
    assert.deepEqual(values(),["disabled","exa"]);
    assert.doesNotMatch(search.lastChild.textContent,/unavailable/);
    const retry = host.find(el => el.dataset.action === "retry-retrieval-providers");
    assert(retry, "Invalid Fetch choices must leave both lists pending");
    fetch = next;
    retry.click();
    await flush();
  }
  assert.deepEqual(values(),["disabled",available.id,"exa"]);
  assert.equal(search.value,"exa");
  assert(search.lastChild.disabled);
  assert.match(search.lastChild.textContent,/Exa Search.*unavailable/);
  const hint = host.find(el => el.id === search.getAttribute("aria-describedby"));
  assert.match(hint.textContent,/available provider/);
  const fetchControl = host.find(el => el.name === "web_fetch");
  const fetchHint = host.find(el => el.id === fetchControl.getAttribute("aria-describedby"));
  assert.match(fetchHint.textContent,/public HTTP/);
  assert.doesNotMatch(fetchHint.textContent,/DeepSeek/);
  search.value = "disabled";
  search.dispatchEvent({type:"change"});
  assert.doesNotMatch(hint.textContent,/Exa/);
  search.value = available.id;
  search.dispatchEvent({type:"change"});
  assert.deepEqual(values(),["disabled",available.id]);
  assert.match(hint.textContent,/paid DeepSeek/);
  host.find(el => el.dataset.action === "discard-plugin-settings").click();
  assert.equal(search.value,"exa");
  assert.deepEqual(values(),["disabled",available.id,"exa"]);
  view.dispose();
});

test("web search distinguishes empty provider lists from a failed read and keeps Off available", async () => {
  setLocale("en");
  const host = makeDoc().body;
  const view = mountPluginSettings(host, "search", {mux:{async call(path) {
    if (path.endsWith("/settings/describe/3/read")) return {
      namespace:"rsi.retrieval",version:{scope_id:"s",revision:1},writable:true,
      value:{web_search:"exa",web_fetch:"disabled"},
    };
    if (path.endsWith("/retrieval/providers/2/read")) return {search:[],fetch:[]};
    throw new Error(path);
  }}}, new SlotRegistry());
  await flush();
  assert(!host.find(el => el.dataset.action === "retry-retrieval-providers"));
  for (const name of ["web_search","web_fetch"]) {
    const input = host.find(el => el.name === name);
    assert.match(host.find(el => el.id === input.getAttribute("aria-describedby")).textContent,/No providers/);
    assert.equal(input.children[0].value,"disabled");
    assert(!input.children[0].disabled);
  }
  assert.equal(host.find(el => el.name === "web_search").value,"exa");
  view.dispose();
});

test("web search settings preserve saved providers and drafts through failed discovery, retry, and individual resets", async () => {
  setLocale("en");
  const doc = makeDoc();
  const host = doc.createElement("div");
  doc.body.append(host);
  let providerCalls = 0;
  let rev = 2;
  const state = { web_fetch: "local", web_search: "disabled" };
  const writes = [];
  const reads = [];
  let overridden = ["web_fetch"];
  const mux = {
    async call(path, input) {
      if (path.includes("/retrieval-credential/")) reads.push(input.provider);
      if (path.endsWith("/retrieval/providers/2/read")) {
        providerCalls++;
        if (providerCalls === 1) throw new Error("temporary");
        return {
          search: [
            { id: "exa", title: "Exa Search", description: "Exa API search", credential: "exa" },
            { id: "deepseek-search-api", title: "DeepSeek", description: "Search", credential: "deepseek" },
          ],
          fetch: [
            { id: "local", title: "Local HTTP/S Fetch", description: "Direct fetch", credential: null },
            { id: "deepseek-fetch-api", title: "DeepSeek", description: "Fetch", credential: "deepseek" },
          ],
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
      if (path.endsWith("/settings/set_fields/2/mutation")) {
        writes.push(input.fields);
        Object.assign(state, input.fields);
        rev++;
        return { scope_id: "r1", revision: rev, value: { ...state } };
      }
      if (path.endsWith("/settings/reset_fields/1/mutation")) {
        rev++;
        for (const field of input.fields) state[field] = "disabled";
        overridden = overridden.filter(k => !input.fields.includes(k));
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
  assert.deepEqual(search.children.map(el => el.value), ["disabled"]);
  const account = host.find(el => el.tagName === "SUMMARY");
  assert.equal(account.textContent, "Exa API key");
  const fetch = host.find(el => el.name === "web_fetch");
  assert.equal(fetch.value, "local");
  assert.equal(fetch.children.find(el => el.value === "local").disabled, true);
  fetch.value = "disabled";
  fetch.dispatchEvent({type:"change"});
  assert(host.find(el => el.textContent?.includes("Saving stops existing conversations")));
  retryBtn.focus();
  retryBtn.click();
  await flush();

  assert.equal(providerCalls, 2);
  assert(doc.activeElement === search, "the retiring Retry button must not leave focus behind");
  assert.equal(fetch.value, "disabled", "discovery must not reset the draft");
  assert(host.find(el => el.tagName === "SUMMARY") === account);
  assert.deepEqual(host.findAll(el => el.tagName === "SUMMARY").map(el => el.textContent), ["Exa API key", "DeepSeek web API key"]);
  assert.deepEqual(search.children.map(el => el.value), ["disabled", "exa", "deepseek-search-api"]);
  assert.deepEqual(fetch.children.map(el => el.value), ["disabled", "local", "deepseek-fetch-api"]);
  const hint = host.find(el => el.id === search.getAttribute("aria-describedby"));
  const explanation = hint.textContent;
  assert.match(explanation, /Turning search off keeps/);
  search.value = "exa";
  search.dispatchEvent({ type: "change" });
  assert.match(hint.textContent, /send queries to Exa/);
  const discard = host.find(el => el.dataset.action === "discard-plugin-settings");
  assert.equal(discard.hidden, false);
  discard.click();
  assert.equal(search.value, "disabled");
  assert.equal(hint.textContent, explanation);
  assert.equal(fetch.value, "local");
  assert.equal(discard.hidden, true);
  assert.equal(providerCalls, 2);

  const resetFetch = host.find(el => el.dataset.action === "reset-field-web_fetch");
  assert.equal(resetFetch.hidden, false);
  resetFetch.click();
  await flush();
  assert.equal(fetch.value, "disabled");
  assert.equal(resetFetch.hidden, true);

  search.value = "deepseek-search-api";
  fetch.value = "deepseek-fetch-api";
  search.dispatchEvent({ type: "change" });
  fetch.dispatchEvent({ type: "change" });
  assert.match(hint.textContent, /paid DeepSeek Search API/);
  assert.match(host.find(el => el.id === fetch.getAttribute("aria-describedby")).textContent, /URL, including its query/);
  assert.deepEqual(writes, []);
  host.find(el => el.tagName === "FORM").dispatchEvent({ type: "submit" });
  await flush();
  assert.deepEqual(writes, [{web_search:"deepseek-search-api", web_fetch:"deepseek-fetch-api"}]);
  assert.deepEqual(reads, [], "collapsed credential editors stay lazy");
  view.dispose();
});
