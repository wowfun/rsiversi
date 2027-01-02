import assert from "node:assert/strict";
import test from "node:test";
import { queryObjects } from "node:v8";
import { CredentialScanner } from "../src/features/secret-mask/credential-scanner.ts";
import { formatTables } from "../src/features/secret-mask/format-tables.ts";
import { setLocale } from "../src/kernel/i18n.ts";
import { loadMarkdownGrammar } from "../src/plugins/markdown.ts";
import {
  ALL_SLOT_CATALOG,
  CLIENT_FACTORY_CATALOG,
  CLIENT_SLOT_CATALOG,
  NATIVE_SURFACE_SLOT_CATALOG,
  SlotOwnershipError,
  SlotRegistry,
  StaleAuthorizationError,
} from "../src/kernel/slots.ts";
import {
  createComputed,
  createMountScope,
  createSignal,
  createStore,
  selectStore,
} from "../src/kernel/store.ts";
import { installWorkbenchComposition } from "../src/plugins/core-factories.ts";

class MiniNode {
  constructor(ownerDocument) {
    this.ownerDocument = ownerDocument;
    this.parentNode = null;
  }
  get nextSibling() {
    if (!this.parentNode) return null;
    const idx = this.parentNode.childNodes.indexOf(this);
    return idx >= 0 ? (this.parentNode.childNodes[idx + 1] ?? null) : null;
  }
  replaceWith(node) {
    this.parentNode?.insertBefore(node, this);
    this.remove();
  }
  remove() {
    if (!this.parentNode) return;
    const idx = this.parentNode.childNodes.indexOf(this);
    if (idx >= 0) this.parentNode.childNodes.splice(idx, 1);
    this.parentNode = null;
  }
}

class MiniText extends MiniNode {
  constructor(ownerDocument, text) {
    super(ownerDocument);
    this.nodeType = 3;
    this.textContent = String(text);
  }
}

class MiniElement extends MiniNode {
  checkVisibility() { return !this.hidden; }

  constructor(ownerDocument, tagName) {
    super(ownerDocument);
    this.nodeType = 1;
    this.tagName = tagName.toUpperCase();
    this.childNodes = [];
    this.attributes = new Map();
    this.dataset = {};
    this.listeners = new Map();
    this.className = "";
    this.hidden = false;
    this.disabled = false;
    this.open = false;
    this.type = "";
    this.name = "";
    this.value = "";
    this.placeholder = "";
    this.src = "";
    this.alt = "";
    this.selected = false;
  }
  contains(node) {
    return this === node || !!this.find(el => el === node);
  }
  get firstChild() {
    return this.childNodes[0] ?? null;
  }
  get textContent() {
    return this.childNodes.map(n => n.textContent).join("");
  }
  set textContent(v) {
    this.childNodes.forEach(c => { c.parentNode = null; });
    this.childNodes = v === "" || v === null || v === undefined ? [] : [new MiniText(this.ownerDocument, v)];
    if (this.childNodes[0]) this.childNodes[0].parentNode = this;
  }
  setAttribute(k, v) {
    this.attributes.set(k, String(v));
  }
  getAttribute(k) {
    return this.attributes.get(k) ?? null;
  }
  append(...items) {
    for (const item of items) {
      const node = typeof item === "string" ? new MiniText(this.ownerDocument, item) : item;
      if (node.parentNode) node.remove();
      node.parentNode = this;
      this.childNodes.push(node);
    }
  }
  appendChild(node) {
    this.append(node);
    return node;
  }
  insertBefore(node, ref) {
    if (node.parentNode) node.remove();
    node.parentNode = this;
    if (!ref) {
      this.childNodes.push(node);
      return node;
    }
    const idx = this.childNodes.indexOf(ref);
    if (idx < 0) this.childNodes.push(node);
    else this.childNodes.splice(idx, 0, node);
    return node;
  }
  replaceChildren(...items) {
    for (const child of this.childNodes) child.parentNode = null;
    this.childNodes = [];
    this.append(...items);
  }
  addEventListener(type, fn) {
    let set = this.listeners.get(type);
    if (!set) {
      set = new Set();
      this.listeners.set(type, set);
    }
    set.add(fn);
  }
  removeEventListener(type, fn) {
    this.listeners.get(type)?.delete(fn);
  }
  dispatchEvent(ev) {
    const event = {
      type: ev.type,
      defaultPrevented: false,
      preventDefault() { this.defaultPrevented = true; },
      ...ev,
    };
    const set = this.listeners.get(event.type);
    if (set) {
      for (const fn of [...set]) fn(event);
    }
    return !event.defaultPrevented;
  }
  click() {
    this.dispatchEvent({ type: "click" });
  }
  findAll(predicate, out = []) {
    for (const child of this.childNodes) {
      if (child instanceof MiniElement) {
        if (predicate(child)) out.push(child);
        child.findAll(predicate, out);
      }
    }
    return out;
  }
  find(predicate) {
    return this.findAll(predicate)[0] ?? null;
  }
}

function createMiniDocument() {
  const doc = {
    createTextNode(text) { return new MiniText(doc, text); },
    createElement(tag) {
      return new MiniElement(doc, tag);
    },
    createElementNS(_namespace, tag) {
      return new MiniElement(doc, tag);
    },
  };
  return doc;
}

test("Signal, Computed, selectStore, and MountScope enforce glitch-free memoization and LIFO error-isolated disposal", () => {
  const a = createSignal(2);
  const b = createSignal(3);
  let computeCount = 0;
  const sum = createComputed([a, b], () => {
    computeCount += 1;
    return a.get() + b.get();
  });
  let parityComputes = 0;
  const isEven = createComputed([sum], () => {
    parityComputes += 1;
    return sum.get() % 2 === 0;
  });

  const observedParity = [];
  const unsub = isEven.subscribe(() => observedParity.push(isEven.get()));
  assert.equal(sum.get(), 5);
  assert.equal(isEven.get(), false);
  assert.equal(computeCount, 1);
  assert.equal(parityComputes, 1);

  // Redundant set with identical value is a no-op.
  a.set(2);
  assert.equal(computeCount, 1);
  assert.equal(observedParity.length, 0);

  // Sum changes from 5 to 7 -> parity stays false, so isEven notifies 0 times.
  a.set(4);
  assert.equal(sum.get(), 7);
  assert.equal(isEven.get(), false);
  assert.equal(observedParity.length, 0);

  // Sum changes from 7 to 8 -> parity flips to true, notifies once.
  b.set(4);
  assert.equal(isEven.get(), true);
  assert.deepEqual(observedParity, [true]);
  unsub();

  // selectStore wakes only when selected slice changes.
  const store = createStore({ count: 1, label: "initial" });
  const labelSlice = selectStore(store, s => s.label);
  const seenLabels = [];
  const unsubLabel = labelSlice.subscribe(() => seenLabels.push(labelSlice.getSnapshot()));
  store.setState(s => ({ ...s, count: 2 }));
  assert.deepEqual(seenLabels, []);
  store.setState(s => ({ ...s, label: "updated" }));
  assert.deepEqual(seenLabels, ["updated"]);
  unsubLabel();

  // MountScope LIFO disposal + child scopes + error isolation.
  const log = [];
  const parent = createMountScope();
  parent.onDispose(() => log.push("parent-1"));
  parent.onDispose(() => {
    log.push("parent-throw");
    throw new Error("isolated cleanup failure");
  });
  parent.bind(store, s => s.count, v => log.push(`bound:${v}`));
  const child = parent.child();
  child.onDispose(() => log.push("child-1"));
  child.onDispose(() => log.push("child-2"));

  store.setState(s => ({ ...s, count: 3 }));
  parent.dispose();
  parent.dispose(); // idempotent
  store.setState(s => ({ ...s, count: 4 })); // must not fire after dispose

  assert.equal(parent.disposed, true);
  assert.equal(child.disposed, true);
  assert.deepEqual(log, [
    "bound:2",
    "bound:3",
    "child-2",
    "child-1",
    "parent-throw",
    "parent-1",
  ]);
});

test("client slots and factories preserve their rendering contracts", () => {
  const clientSlots = Object.entries(CLIENT_SLOT_CATALOG);
  assert.equal(clientSlots.length, 149);
  assert.deepEqual(CLIENT_SLOT_CATALOG["permission.confirmation.content"], {kind:"keyed",scope:"root"});
  assert.deepEqual(CLIENT_SLOT_CATALOG["tool.call.annotation"], {kind:"list",scope:"session",inline:true});
  const nativeSlots = Object.keys(NATIVE_SURFACE_SLOT_CATALOG);
  assert.deepEqual(nativeSlots.sort(), [
    "conversation.composer.toolbar", "main.panel", "settings.navigation.action", "sidebar.right.tab",
  ]);
  assert.equal(Object.keys(ALL_SLOT_CATALOG).length, clientSlots.length + nativeSlots.length);
  assert.equal(Object.keys(CLIENT_FACTORY_CATALOG).length, 23);

  const byKind = { single: 0, list: 0, keyed: 0, chain: 0, hoc: 0 };
  const byScope = { root: 0, session: 0, "session-maybe": 0 };
  for (const [name, spec] of clientSlots) {
    assert.match(name, /^[a-z][a-zA-Z0-9._-]*$/, `invalid slot catalog name: ${name}`);
    byKind[spec.kind] += 1;
    byScope[spec.scope] += 1;
  }
  assert.deepEqual(byKind, { single: 51, list: 57, keyed: 32, chain: 5, hoc: 4 });
  assert.deepEqual(byScope, { root: 73, session: 71, "session-maybe": 5 });

  assert.deepEqual(CLIENT_SLOT_CATALOG["sidebar.workspaces.header.action"], {kind: "list", scope: "root"});
  assert.deepEqual(CLIENT_SLOT_CATALOG["settings.trigger"], {kind: "single", scope: "root", inline: true});
  assert.deepEqual(CLIENT_SLOT_CATALOG["conversation.hero.workspace.mark"], {kind: "list", scope: "session", inline: true});
  assert.deepEqual(CLIENT_SLOT_CATALOG["conversation.hero.headline"], {kind: "hoc", scope: "root", inline: true});
  assert.deepEqual(CLIENT_SLOT_CATALOG["conversation.input.reference.icon"], {kind:"keyed",scope:"session",inline:true});
  assert.deepEqual(CLIENT_SLOT_CATALOG["conversation.input.model.teamIcon"], {kind: "single", scope: "session", inline: true});
  for (const name of ["sidebar.panellist", "sidebar.panellist.trailing", "sidebar.session.row.trailing"]) {
    assert.deepEqual(CLIENT_SLOT_CATALOG[name], {kind: "list", scope: "root", inline: true});
  }
  assert.deepEqual(CLIENT_SLOT_CATALOG["plugins.section.detail"], {kind: "keyed", scope: "root"});
  assert.deepEqual(CLIENT_FACTORY_CATALOG["plugins.detail.shell"], {scope: "root"});
  assert.deepEqual(CLIENT_SLOT_CATALOG["plugins.bundle.settings"], {kind: "list", scope: "root"});
  assert.deepEqual(CLIENT_SLOT_CATALOG["plugins.item.preview"], {kind: "keyed", scope: "root"});
  assert.deepEqual(CLIENT_SLOT_CATALOG["plugins.item.control"], {kind: "keyed", scope: "root"});
  for (const kind of ["status", "actions", "details", "content"]) {
    const spec = CLIENT_SLOT_CATALOG[`conversation.session.panel.activity.item.${kind}`];
    assert.equal(spec.kind, "keyed");
    assert.equal(spec.scope, "session");
    assert.equal(Boolean(spec.inline), kind === "status" || kind === "actions");
  }

  for (const name of Object.keys(CLIENT_FACTORY_CATALOG)) {
    assert.match(name, /^[a-z][a-zA-Z0-9._-]*$/, `invalid factory catalog name: ${name}`);
  }
});

test("SlotRegistry enforces all 5 slot kinds (single, list, keyed, chain w/ overlay, hoc w/ exact override) and 3 scopes", () => {
  setLocale("en");
  const doc = createMiniDocument();
  const slots = new SlotRegistry();

  // 1. `single` with priority + crash abdication to lower-priority entry + fallback.
  const singleHost = doc.createElement("div");
  const fallbackSpan = doc.createElement("span");
  fallbackSpan.textContent = "default-brand";
  const singleOutlet = slots.mountSlotOutlet(singleHost, "sidebar.brand.name", {
    fallback: fallbackSpan,
  });
  assert.equal(singleHost.textContent, "default-brand");

  const removeBad = slots.register({
    id: "broken",
    slot: "sidebar.brand.name",
    pluginId: "bad",
    order: 1,
    render() {
      throw new Error("boom");
    },
  });
  // Falls back cleanly when only occupant crashes.
  assert.equal(singleHost.textContent, "default-brand");

  const removeGood = slots.register({
    id: "good",
    slot: "sidebar.brand.name",
    pluginId: "good",
    order: 10,
    render(el) {
      el.textContent = "good-brand";
    },
  });
  // Crash abdication falls through broken priority 1 -> good priority 10.
  assert.equal(singleHost.textContent, "good-brand");
  removeBad();
  removeGood();
  assert.equal(singleHost.textContent, "default-brand");
  singleOutlet.dispose();

  // 2. `list` preserves mounted peer DOM identity + supports `only` filter.
  const listHost = doc.createElement("div");
  const listOutlet = slots.mountSlotOutlet(listHost, "sidebar.footer.action");
  let alphaEl = null;
  const rAlpha = slots.register({
    id: "alpha",
    slot: "sidebar.footer.action",
    pluginId: "p1",
    order: 1,
    render(el) {
      alphaEl = doc.createElement("button");
      alphaEl.textContent = "A";
      el.append(alphaEl);
    },
  });
  const firstAlpha = alphaEl;
  let current;
  const rBeta = slots.register({
    id: "beta",
    slot: "sidebar.footer.action",
    pluginId: "p2",
    order: 2,
    render(el, ctx) {
      current = ctx;
      el.textContent = ctx.props?.wide ? "Beta" : "B";
    },
  });
  assert.equal(listHost.textContent, "AB");
  assert.equal(listHost.find(el => el === firstAlpha), firstAlpha, "unchanged peer must stay mounted");
  listOutlet.update({ only: "beta" });
  assert.equal(listHost.textContent, "B");
  const narrow = current;
  const wide = {wide:true};
  listOutlet.show(true, wide);
  assert.equal(listHost.textContent, "Beta");
  assert.equal(narrow.isActionValid(), false);
  const expanded = current;
  listOutlet.update({props:wide});
  assert.equal(expanded, current);
  listOutlet.update({props:undefined});
  assert.equal(listHost.textContent, "B");
  assert.equal(expanded.isActionValid(), false);
  rAlpha();
  rBeta();
  listOutlet.dispose();

  // 3. `keyed` dispatches by entryKey with crash abdication.
  const keyedHost = doc.createElement("div");
  const keyedOutlet = slots.mountSlotOutlet(keyedHost, "main", { entryKey: "schedule" });
  const rKey1 = slots.register({
    id: "sched-crash",
    slot: "main",
    key: "schedule",
    pluginId: "p1",
    order: 1,
    render() { throw new Error("fail"); },
  });
  const rKey2 = slots.register({
    id: "sched-ok",
    slot: "main",
    key: "schedule",
    pluginId: "p2",
    order: 5,
    render(el) { el.textContent = "Schedule Page"; },
  });
  const rKeyOther = slots.register({
    id: "plugins-ok",
    slot: "main",
    key: "plugins",
    pluginId: "p3",
    order: 1,
    render(el) { el.textContent = "Plugins Page"; },
  });
  assert.equal(keyedHost.textContent, "Schedule Page");
  keyedOutlet.update({ entryKey: "plugins" });
  assert.equal(keyedHost.textContent, "Plugins Page");
  rKey1();
  rKey2();
  rKeyOther();
  keyedOutlet.dispose();

  // 4. `chain` with `overlay: true` keeps fallback DOM node mounted (hidden) across election & release.
  slots.setActiveSession("sess-1");
  const chainHost = doc.createElement("div");
  const draftInput = doc.createElement("textarea");
  draftInput.value = "unsent draft";
  let takeOver = false;
  const chainOutlet = slots.mountSlotOutlet(chainHost, "conversation.composer", {
    fallback: draftInput,
    overlay: true,
  });
  const rChain = slots.register({
    id: "approval-lock",
    slot: "conversation.composer",
    pluginId: "p-chain",
    order: 1,
    select: () => takeOver,
    render(el) {
      el.textContent = "Takeover Banner";
    },
  });
  assert.equal(chainHost.find(el => el === draftInput), draftInput);
  assert.equal(draftInput.parentNode.hidden, false);

  takeOver = true;
  chainOutlet.update({});
  assert.equal(draftInput.parentNode.hidden, true, "overlay fallback must stay mounted and hidden during election");
  assert.equal(draftInput.value, "unsent draft");
  assert.ok(chainHost.textContent.includes("Takeover Banner"));

  takeOver = false;
  chainOutlet.update({});
  assert.equal(draftInput.parentNode.hidden, false);
  assert.equal(chainHost.find(el => el === draftInput), draftInput);
  rChain();
  chainOutlet.dispose();

  // 5. `hoc` merges wildcard + exact-key override per `id` and nests layers around owner children.
  const hocHost = doc.createElement("div");
  const innerNode = doc.createElement("code");
  innerNode.textContent = "const x = 1;";
  const hocOutlet = slots.mountSlotOutlet(hocHost, "conversation.chat.markdown.fence", {
    entryKey: "ts",
    children: innerNode,
  });
  assert.equal(hocHost.textContent, "const x = 1;");

  const rWild = slots.register({
    id: "frame",
    slot: "conversation.chat.markdown.fence",
    pluginId: "p-hoc",
    order: 1,
    render(el, ctx) {
      const box = doc.createElement("div");
      box.dataset.layer = "wildcard";
      const inner = doc.createElement("div");
      ctx.renderChildren?.(inner);
      box.append("WILD[", inner, "]");
      el.replaceChildren(box);
    },
  });
  assert.equal(hocHost.textContent, "WILD[const x = 1;]");

  // Exact key with same `id: "frame"` overrides wildcard layer for `entryKey: "ts"`.
  const rExact = slots.register({
    id: "frame",
    slot: "conversation.chat.markdown.fence",
    pluginId: "p-hoc-exact",
    key: "ts",
    order: 1,
    render(el, ctx) {
      const box = doc.createElement("div");
      const inner = doc.createElement("div");
      ctx.renderChildren?.(inner);
      box.append("TS[", inner, "]");
      el.replaceChildren(box);
    },
  });
  const rOuter = slots.register({
    id: "copy-wrap",
    slot: "conversation.chat.markdown.fence",
    pluginId: "p-hoc-2",
    order: 2,
    render(el, ctx) {
      const box = doc.createElement("div");
      const inner = doc.createElement("div");
      ctx.renderChildren?.(inner);
      box.append("COPY(", inner, ")");
      el.replaceChildren(box);
    },
  });
  assert.equal(hocHost.textContent, "TS[COPY(const x = 1;)]");
  hocOutlet.update({ entryKey: "py" });
  assert.equal(hocHost.textContent, "WILD[COPY(const x = 1;)]");
  rWild();
  rOuter();
  assert.equal(hocHost.firstChild, innerNode, "The remaining TS wrapper does not match Python");
  rExact();
  hocOutlet.update({props: {hero: false}});
  assert.equal(hocHost.firstChild, innerNode);
  hocOutlet.dispose();

  // 6. Scopes: `root` vs `session` vs `session-maybe`.
  const scopeSlots = new SlotRegistry();
  const rootTokens = [];
  const sessTokens = [];
  const maybeTokens = [];
  scopeSlots.register({
    id: "r", slot: "shell.leading", pluginId: "p", order: 1,
    render(el, ctx) { rootTokens.push(ctx); el.textContent = "ROOT"; },
  });
  scopeSlots.register({
    id: "s", slot: "conversation.session", pluginId: "p", order: 1,
    render(el, ctx) { sessTokens.push(ctx); el.textContent = `S:${ctx.sessionId}`; },
  });
  scopeSlots.register({
    id: "m", slot: "conversation.header", pluginId: "p", order: 1,
    render(el, ctx) { maybeTokens.push(ctx); el.textContent = `M:${ctx.sessionId ?? "none"}`; },
  });

  const hRoot = doc.createElement("div");
  const hSess = doc.createElement("div");
  const hMaybe = doc.createElement("div");
  const oRoot = scopeSlots.mountSlotOutlet(hRoot, "shell.leading");
  const oSess = scopeSlots.mountSlotOutlet(hSess, "conversation.session");
  const oMaybe = scopeSlots.mountSlotOutlet(hMaybe, "conversation.header");

  assert.equal(hRoot.textContent, "ROOT");
  assert.equal(hSess.hidden, true, "session-scoped slot must stay unmounted when activeSessionId is null");
  assert.equal(sessTokens.length, 0);
  assert.equal(hMaybe.textContent, "M:none");
  assert.equal(maybeTokens[0].isActionValid(), true);

  scopeSlots.setActiveSession("sess-A");
  assert.equal(rootTokens[0].isActionValid(), true, "root scope survives session switch");
  assert.equal(hSess.textContent, "S:sess-A");
  assert.equal(sessTokens[0].isActionValid(), true);
  assert.equal(maybeTokens[0].isActionValid(), false, "session-maybe invalidates prior epoch token on transition");
  assert.equal(hMaybe.textContent, "M:sess-A");

  scopeSlots.setActiveSession("sess-B");
  assert.equal(sessTokens[0].isActionValid(), false);
  assert.equal(hSess.textContent, "S:sess-B");
  assert.equal(hMaybe.textContent, "M:sess-B");

  scopeSlots.setActiveSession(null);
  assert.equal(hSess.hidden, true);
  assert.equal(hMaybe.textContent, "M:none");
  assert.equal(rootTokens[0].isActionValid(), true);

  oRoot.dispose();
  oSess.dispose();
  oMaybe.dispose();
});

test("a peer registration preserves the selected control until its owner, winner or Session changes", () => {
  const doc = createMiniDocument();
  for (const slot of ["conversation.chat.node", "conversation.approval.detail", "conversation.composer"]) {
    const slots = new SlotRegistry();
    slots.setActiveSession("first");
    const host = doc.createElement("div");
    const mounted = [];
    const register = (id, key, order) => slots.register({
      id, key, order, slot, pluginId: "test",
      render(el, ctx) {
        mounted.push(ctx);
        el.textContent = id;
      },
    });
    const drop = register("primary", "tool", 1);
    const outlet = slots.mountSlotOutlet(host, slot, {entryKey: "tool"});
    const first = host.childNodes[0];
    const removePeer = register("peer", "other", slot === "conversation.chat.node" ? 0 : 2);
    removePeer();
    assert.equal(mounted.length, 1);
    assert.equal(host.childNodes[0], first);
    assert(mounted[0].isActionValid());
    const restore = register("preferred", "tool", 0);
    assert.equal(host.textContent, "preferred");
    assert(!mounted[0].isActionValid());
    restore();
    assert.equal(host.textContent, "primary");
    slots.setActiveSession("second");
    assert(!mounted[2].isActionValid());
    assert.equal(mounted[3].sessionId, "second");
    outlet.update({props: {status: "ready"}});
    assert(!mounted[3].isActionValid());
    assert.equal(mounted[4].props.status, "ready");
    drop();
    assert(!mounted[4].isActionValid());
    assert.equal(host.childNodes.length, 0);
    outlet.dispose();
  }
});

test("chain selectors route guarded values with no action authority", () => {
  const slots = new SlotRegistry();
  const doc = createMiniDocument();
  const host = doc.createElement("div");
  const slot = "shell.quota-notice";
  let builds = 0, actions = 0;
  const choices = [];
  const rendered = [];
  for (const [order,id] of ["throws", "unrelated", "quota", "late"].entries()) {
    slots.register({id,slot,order,pluginId:"test",
      select(ctx) {
        choices.push([id,ctx.props?.code,ctx.isActionValid()]);
        ctx.props?.dismiss();
        if (id === "throws") throw Error(id);
        return ctx.props?.code === id;
      },
      render(el,ctx) {
        rendered.push(ctx);
        el.textContent = id;
      },
    });
  }
  const outlet = slots.mountSlotOutlet(host,slot,{props:valid => {
    builds++;
    return {code:"quota",dismiss() { if (valid()) actions++; }};
  }});
  assert.equal(host.textContent,"quota");
  assert.deepEqual(choices,["throws","unrelated","quota"].map(id => [id,"quota",false]));
  assert.equal(builds,2,"one selection preview, one render");
  const remove = slots.register({slot,id:"end",pluginId:"test",order:6,render() {}});
  remove();
  assert.equal(choices.filter(([id]) => id === "quota").length,1,"the same winner needs no repeat selection");
  assert.equal(rendered.length,1);
  assert.equal(actions,0);
  rendered[0].props.dismiss();
  outlet.dispose();
  rendered[0].props.dismiss();
  assert.equal(actions,1);
});

test("a failing chain entry adding a peer is tried once per owner update", () => {
  const slots = new SlotRegistry();
  const slot = "shell.quota-notice";
  const host = createMiniDocument().createElement("div");
  let attempts = 0;
  slots.register({slot, id:"broken", pluginId:"test", order:0, render() {
    if (++attempts === 1) {
      slots.register({slot,id:"later",pluginId:"test",order:1,render(el) { el.textContent = "later"; }});
    }
    throw Error("render");
  }});
  const outlet = slots.mountSlotOutlet(host,slot);
  assert.equal(host.textContent,"later");
  assert.equal(attempts,1);
  const remove = slots.register({slot,id:"last",pluginId:"test",order:2,render() {}});
  remove();
  assert.equal(attempts,1);
  outlet.update({});
  assert.equal(attempts,2);
  outlet.dispose();
});

test("installing a sibling from inside the winning render does not remount the winner", () => {
  const slots = new SlotRegistry();
  const slot = "contextMenu.icon";
  let renders = 0;
  slots.register({
    slot, key: "main", pluginId: "menu", id: "main", order: 0,
    render() {
      if (++renders > 1) return;
      return slots.register({slot, key: "peer", pluginId: "menu", id: "peer", order: 0, render() {}});
    },
  });
  const outlet = slots.mountSlotOutlet(createMiniDocument().createElement("span"), slot, {entryKey: "main"});
  assert.equal(renders, 1);
  assert.equal(slots.contributionsFor(slot).length, 2);
  outlet.dispose();
  assert.equal(slots.contributionsFor(slot).length, 1);
});

test("a generation discarded from inside a render cannot reclaim the outlet on return", () => {
  const doc = createMiniDocument();
  for (const slot of ["sidebar.brand.name", "sidebar.panellist", "contextMenu.icon"]) {
    const slots = new SlotRegistry();
    const host = doc.createElement("div");
    let disposed = 0;
    let current;
    slots.forGeneration("one", "sample").register({
      id: "first", slot, order: 0, key: "icon",
      render(el, ctx) {
        current = ctx.isActionValid;
        slots.discardGeneration("one");
        el.textContent = "removed";
        return () => { disposed++; };
      },
    });
    const outlet = slots.mountSlotOutlet(host, slot, {
      entryKey: "icon", fallback: new MiniText(doc, "default"),
    });
    assert.equal(host.textContent, "default");
    assert.equal(disposed, 1);
    assert(!current());
    outlet.dispose();
  }
});

test("ordered replacements retire first and keep every surviving peer in its place", () => {
  const slots = new SlotRegistry();
  const slot = "sidebar.footer.action";
  const host = createMiniDocument().createElement("div");
  const outlet = slots.mountSlotOutlet(host, slot);
  const events = [];
  const add = (id, order) => slots.register({
    slot, id, order, pluginId:"tools",
    render(el) {
      events.push("+" + id);
      el.textContent = id;
      return () => events.push("-" + id);
    },
  });
  add("b", 1);
  add("d", 2);
  const [b,d] = host.childNodes;
  add("c", 1);
  const remove = add("a", 0);
  assert.equal(host.textContent, "abcd");
  const c = host.childNodes[2];
  add("a", 3);
  remove();
  assert.equal(host.textContent, "bcda");
  assert.equal(host.firstChild, b);
  assert.equal(b.nextSibling, c);
  assert.equal(c.nextSibling, d);
  add("c", 1);
  assert.notEqual(b.nextSibling, c);
  assert.equal(b.nextSibling.nextSibling, d);
  assert.deepEqual(events, ["+b","+d","+c","+a","-a","+a","-c","+c"]);
  outlet.dispose();
});

test("an empty annotation list observes later matches without rewriting the hidden host", () => {
  const slots = new SlotRegistry();
  const owner = slots.declareSlot("tool.call.annotation");
  slots.setActiveSession("a");
  const host = createMiniDocument().createElement("span");
  const writes = [];
  let hidden = false;
  Object.defineProperty(host, "hidden", {
    get() { return hidden; },
    set(value) { writes.push(value); hidden = value; },
  });
  const replace = host.replaceChildren.bind(host);
  host.replaceChildren = (...nodes) => { writes.push("replace"); replace(...nodes); };
  const outlet = owner.mountOutlet(host);
  slots.setActiveSession("b");
  assert.deepEqual(writes, [true]);
  const add = () => slots.register({
    slot:owner.name, pluginId:"tools", id:"annotation", order:0,
    render(el, ctx) { el.textContent = ctx.sessionId; },
  });
  const remove = add();
  assert.equal(host.textContent, "b");
  remove();
  assert.equal(host.firstChild, null);
  slots.setActiveSession("c");
  assert.deepEqual(writes, [true, false, true]);
  const retire = add();
  assert.equal(host.textContent, "c");
  outlet.dispose();
  retire();
  assert.deepEqual(writes, [true, false, true, false, true]);
  owner.dispose();
});

test("list fallback is replaced by the first matching entry and restored on removal", () => {
  const doc = createMiniDocument();
  const slots = new SlotRegistry();
  const slot = "sidebar.footer.action";
  const host = doc.createElement("div");
  const fallback = new MiniText(doc, "empty");
  const outlet = slots.mountSlotOutlet(host, slot, {only: "edit", fallback});
  assert.equal(host.textContent, "empty");
  const remove = slots.register({
    slot, id: "edit", pluginId: "editor", order: 0, render(el) { el.textContent = "Edit"; },
  });
  assert.equal(host.textContent, "Edit");
  assert.equal(fallback.parentNode, null);
  outlet.update({only:""});
  assert.equal(host.firstChild, fallback, "an empty ID must not select every entry");
  outlet.update({only:undefined});
  assert.equal(host.textContent, "Edit");
  remove();
  assert.equal(host.firstChild, fallback);
  outlet.dispose();
});

test("a list renderer that moves to another Session releases the outgoing action", () => {
  const slots = new SlotRegistry();
  slots.setActiveSession("one");
  const slot = "conversation.hero.options";
  const host = createMiniDocument().createElement("div");
  const renders = [];
  slots.register({
    slot, id: "switch", pluginId: "test", order: 0,
    render(el, ctx) {
      renders.push(ctx);
      if (ctx.sessionId === "one") slots.setActiveSession("two");
      el.textContent = ctx.sessionId;
    },
  });
  const outlet = slots.mountSlotOutlet(host, slot);
  assert.equal(host.textContent, "two");
  assert(!renders[0].isActionValid());
  assert(renders[1].isActionValid());
  outlet.dispose();
  assert(!renders[1].isActionValid());
});

test("an exclusive fallback keeps resources only while it owns the outlet", () => {
  const slots = new SlotRegistry();
  const doc = createMiniDocument();
  const host = doc.createElement("div");
  const events = [];
  const slot = "sidebar.workspaces";
  const outlet = slots.mountSlotOutlet(host, slot, {visible:false, mountFallback(container) {
    events.push("mount");
    container.textContent = "builtin";
    return () => events.push("release");
  }});
  assert.deepEqual(events,[]);
  outlet.show(true);
  assert.equal(host.textContent, "builtin");
  const remove = slots.register({slot, id:"source", pluginId:"custom", order:42, render(container) {
    events.push("custom");
    container.textContent = "custom";
    return () => events.push("retire");
  }});
  assert.equal(host.textContent, "custom");
  remove();
  assert.equal(host.textContent, "builtin");
  outlet.show(false);
  assert.equal(host.textContent, "");
  outlet.show(true);
  outlet.dispose();
  assert.deepEqual(events,["mount","release","custom","retire","mount","release","mount","release"]);
});

test("shared observers release the first slot and factory mount while peers remain", () => {
  const slots = new SlotRegistry();
  const owner = slots.declareSlot("conversation.input.model.label");
  const host = () => createMiniDocument().createElement("div");
  const factory = "conversation.chat.reasoning.content";
  class RetiredProps {}
  function mountAndRetire() {
    const first = owner.mountOutlet(host(), {props:new RetiredProps()});
    const stop = slots.mountFactory(factory, host(), new RetiredProps());
    const next = owner.mountOutlet(host());
    const release = slots.mountFactory(factory, host());
    first.dispose();
    stop();
    return {next,release};
  }
  const {next,release} = mountAndRetire();
  assert.equal(queryObjects(RetiredProps), 0);
  next.dispose();
  release();
  owner.dispose();
});

test("visible outlets of one owner share registration and Session notifications", () => {
  const slots = new SlotRegistry();
  const owner = slots.declareSlot("conversation.input.model.label");
  slots.setActiveSession("one");
  let subscribed = 0;
  const watch = slots.subscribe.bind(slots);
  const watchSession = slots.subscribeSession.bind(slots);
  const counted = release => {
    subscribed++;
    return () => { subscribed--; release(); };
  };
  slots.subscribe = (...args) => counted(watch(...args));
  slots.subscribeSession = listener => counted(watchSession(listener));
  const doc = createMiniDocument();
  const rows = Array.from({length:200}, () => owner.mountOutlet(doc.createElement("span")));
  assert.equal(subscribed, 2);
  const calls = [];
  const release = slots.register({
    slot:owner.name, pluginId:"test", id:"label", order:0,
    render(host, ctx) {
      calls.push(ctx);
      host.textContent = ctx.sessionId ?? "root";
    },
  });
  assert.equal(calls.length, 200);
  rows[0].show(false);
  rows[1].update({scope:"root"});
  slots.setActiveSession("two");
  assert.equal(calls.length, 399);
  assert.equal(rows[1].element.textContent, "root");
  assert.equal(rows[199].element.textContent, "two");
  rows.forEach(row => row.show(false));
  assert.equal(subscribed, 0);
  assert(calls.every(ctx => !ctx.isActionValid()));
  rows[1].show(true);
  assert.equal(subscribed, 1);
  rows[0].show(true);
  assert.equal(subscribed, 2);
  release();
  assert(calls.every(ctx => !ctx.isActionValid()));
  owner.dispose();
  assert.equal(subscribed, 0);
});

test("a renderer can retire a sibling without clearing its recycled host", () => {
  const slots = new SlotRegistry();
  const doc = createMiniDocument();
  const owner = slots.declareSlot("conversation.input.model.label");
  slots.setActiveSession("a");
  owner.mountOutlet(doc.createElement("span"));
  const other = doc.createElement("span");
  const peer = owner.mountOutlet(other);
  slots.register({
    slot:owner.name, pluginId:"test", id:"transfer", order:0,
    render() {
      peer.dispose();
      other.textContent = "reused";
    },
  });
  assert.equal(other.textContent, "reused");
  owner.dispose();
  assert.equal(other.textContent, "reused");
});

test("composer overlays retain live native controls through Session changes", () => {
  const doc = createMiniDocument();
  const slots = new SlotRegistry();
  for (const slot of ["conversation.composer", "conversation.composer.bar"]) {
    const owner = slots.declareSlot(slot);
    const host = doc.createElement("div");
    const draft = doc.createElement("textarea");
    let focused = true;
    host.contains = () => focused;
    const changes = [];
    const outlet = owner.mountOutlet(host, {
      fallback: draft,
      overlay: true,
      onSelection(selected, hadFocus) { changes.push([!!selected, hadFocus]); },
    });
    const retained = draft.parentNode;
    assert.equal(host.find(el => el === draft), draft, slot);
    let current;
    let retired = 0;
    const release = slots.register({
      slot, pluginId: "editor", id: "edit", order: 0,
      render(el, ctx) {
        current = ctx;
        el.textContent = "Resume";
        return () => { retired++; };
      },
    });
    assert.equal(retained.hidden, slot.endsWith(".bar"));
    focused = false;
    slots.setActiveSession("a");
    assert.equal(current.sessionId, "a");
    assert.equal(retained.hidden, true);
    assert.equal(host.firstChild, retained);
    assert.deepEqual(changes.at(-1), [true, false]);
    const previous = current;
    focused = true;
    slots.setActiveSession(null);
    assert.equal(previous.isActionValid(), false);
    assert.equal(retained.hidden, slot.endsWith(".bar"));
    release();
    assert.equal(retired, slot.endsWith(".bar") ? 3 : 1);
    assert.deepEqual(changes.at(-1), [false, true]);
    assert.equal(retained.hidden, false);
    assert.equal(host.firstChild, retained);
    assert.equal(draft.parentNode, retained);
    outlet.dispose();
    assert.equal(host.firstChild, null);
    owner.dispose();
  }
});

test("stable overlay visibility and scope do not repeat attribute writes", () => {
  const doc = createMiniDocument();
  const slots = new SlotRegistry();
  slots.setActiveSession("a");
  const host = doc.createElement("div");
  const outlet = slots.mountSlotOutlet(host, "conversation.composer", {
    fallback: doc.createElement("textarea"), overlay:true,
  });
  let writes = 0;
  host.dataset = new Proxy(host.dataset, { set(target, prop, value) {
    writes++;
    return Reflect.set(target, prop, value);
  }});
  for (const el of [host, host.firstChild]) {
    let hidden = el.hidden;
    Object.defineProperty(el, "hidden", {get: () => hidden, set(v) { writes++; hidden = v; }});
  }
  for (let i = 0; i < 100; i++) outlet.update({props: {status:i}});
  assert.equal(writes, 0);
  outlet.update({scope:"root"});
  assert.equal(host.dataset.slotScope, "root");
  outlet.dispose();
});

test("selection transfers focus across updates and stops before owner disposal", () => {
  const doc = createMiniDocument();
  const slots = new SlotRegistry();
  const owner = slots.declareSlot("conversation.header");
  const el = doc.createElement("div");
  const focus = [];
  let retired = 0;
  slots.register({slot:owner.name,id:"top",pluginId:"header",order:0,render(host) {
    host.append(doc.createElement("button"));
    return () => retired++;
  }});
  const outlet = owner.mountOutlet(el, {
    onSelection(_selected, hadFocus) { focus.push(hadFocus); },
  });
  doc.activeElement = el.firstChild.firstChild;
  outlet.update();
  doc.activeElement = el.firstChild.firstChild;
  outlet.show(false);
  outlet.show(true);
  owner.dispose();
  assert.equal(retired,3);
  assert.deepEqual(focus,[false,true,true,false]);
});

test("focus recovery can give a replaced control to its new owner", () => {
  const slots = new SlotRegistry();
  slots.setActiveSession("a");
  const owner = slots.declareSlot("conversation.session.header.corner");
  const host = createMiniDocument().createElement("span");
  host.contains = () => true;
  const release = slots.register({
    slot: owner.name, pluginId: "controls", id: "inspect", order: 1,
    render(target) { target.textContent = "inspect"; },
  });
  const outlet = owner.mountOutlet(host, {
    focusOnRemoval() {
      outlet.dispose();
      host.textContent = "new owner";
    },
  });
  release();
  assert.equal(host.textContent, "new owner");
  owner.dispose();
});

test("the last hidden outlet cannot clear a reused host on disposal", () => {
  const slots = new SlotRegistry();
  const owner = slots.declareSlot("conversation.input.model.label");
  slots.setActiveSession("a");
  const host = createMiniDocument().createElement("span");
  const outlet = owner.mountOutlet(host);
  outlet.show(false);
  owner.dispose();
  host.textContent = "reused";
  outlet.dispose();
  assert.equal(host.textContent, "reused");
});

test("a pending Session notification cannot clear a reused outlet after disposal", () => {
  const slots = new SlotRegistry();
  slots.setActiveSession("first");
  const doc = createMiniDocument();
  const host = doc.createElement("div");
  const stop = slots.subscribeSession(() => {
    outlet.dispose();
    host.textContent = "new owner";
  });
  const outlet = slots.mountSlotOutlet(host, "conversation.chat.node", {entryKey: "text"});
  slots.setActiveSession("second");
  assert.equal(host.textContent, "new owner");
  stop();
});

test("a failed live renderer retires in its own outlet and yields to the next registration", () => {
  const doc = createMiniDocument();
  const slots = new SlotRegistry();
  const slot = "conversation.chat.flow";
  slots.setActiveSession("session");
  const owner = slots.declareSlot(slot);
  const first = doc.createElement("div");
  const second = doc.createElement("div");
  const contexts = [];
  const add = (id, order) => slots.register({pluginId:"reader",slot,id,order,render(host,ctx) {
    host.textContent = id;
    contexts.push(ctx);
  }});
  add("first",0);
  const remove = add("next",1);
  let restored = 0;
  const outlet = owner.mountOutlet(first, {focusOnRemoval() { restored++; }});
  const peer = owner.mountOutlet(second);
  doc.activeElement = first.firstChild;
  outlet.rejectCurrent();
  assert.equal(restored,1);
  assert.equal(first.textContent,"next");
  assert.equal(second.textContent,"first");
  assert.deepEqual(contexts.map(ctx=>ctx.isActionValid()),[false,true,true]);
  remove();
  assert(first.hidden);
  add("late",2);
  assert.equal(first.textContent,"late");
  outlet.dispose();
  peer.dispose();
  owner.dispose();
});

test("root controls mount only while visible and skip a failed candidate on sibling changes", () => {
  const doc = createMiniDocument();
  const slots = new SlotRegistry();
  const slot = "sidebar.settings";
  const host = doc.createElement("div");
  const fallback = doc.createElement("button");
  const props = {wide:true};
  let failures = 0;
  slots.register({pluginId:"broken", slot, id:"start", order:0, render() {
    failures++;
    throw new Error("failed before mount");
  }});
  const owner = slots.declareSlot(slot);
  const outlet = owner.mountOutlet(host, {visible:false, props, fallback});
  assert.equal(failures, 0);
  outlet.show(true);
  assert.equal(host.firstChild, fallback);
  let launches = 0;
  const remove = slots.register({pluginId:"usable", slot, id:"open", order:1, render(el,ctx) {
    assert.equal(el.parentNode, host);
    launches++;
    el.textContent = ctx.props.wide ? "Wide" : "Rail";
  }});
  assert.equal(host.textContent, "Wide");
  const button = host.firstChild;
  const undo = slots.register({pluginId:"peer", slot, id:"more", order:2, render() {}});
  outlet.show(true, props);
  undo();
  assert.equal(host.firstChild, button);
  assert.deepEqual([failures, launches], [1, 1]);
  outlet.show(true, {wide:false});
  assert.equal(host.textContent, "Rail");
  assert.deepEqual([failures, launches], [2, 2]);
  remove();
  assert.equal(host.firstChild, fallback);
  outlet.show(false);
  assert.equal(host.firstChild, null);
  outlet.show(true);
  assert.equal(host.firstChild, fallback);
  assert.equal(failures, 3);
  owner.dispose();
});

test("a failing list entry cannot keep actions or owned child outlets alive behind its error", () => {
  const doc = createMiniDocument();
  const slots = new SlotRegistry();
  const slot = "sidebar.footer.action";
  const child = "sidebar.settings";
  const host = doc.createElement("div");
  let captured;
  slots.register({slot, pluginId:"broken", id:"open", order:0, children:{[child]:ALL_SLOT_CATALOG[child]},
    render(_,ctx) { captured = ctx; throw new Error("cannot mount controls"); }});
  const outlet = slots.mountSlotOutlet(host, slot);
  assert.equal(captured.isActionValid(), false);
  assert.equal(captured.authorizedSlots[child].active, false);
  assert.equal(slots.isDeclared(child), false);
  assert(host.textContent.length > 0);
  outlet.dispose();
});

test("slot and factory failures neither stringify thrown values nor keep their actions", () => {
  const doc = createMiniDocument();
  const slots = new SlotRegistry();
  const name = "conversation.user.text";
  slots.setActiveSession("one");
  let conversions = 0;
  for (const cause of [new Error("private diagnostic"), {toString() { conversions++; throw new Error("conversion"); }}]) {
    for (const factory of [false, true]) {
      const host = doc.createElement("div");
      let active;
      const render = (el, ctx) => {
        active = ctx.isActionValid;
        el.textContent = "incomplete";
        throw cause;
      };
      if (factory) slots.registerFactory(name, {pluginId:"unavailable", render});
      let releases = 0;
      const dispose = factory ? slots.mountFactory(name, host, undefined, {releaseContent() { releases++; }}) :
        slots.mountContribution({slot:"sidebar.footer.action", pluginId:"unavailable", id:"link", order:0, render}, host, "probe");
      assert.equal(active(), false);
      assert.equal(releases, Number(factory));
      assert.equal(host.firstChild.getAttribute("role"), "status");
      assert.equal(host.firstChild.dataset.error, undefined);
      assert.match(host.textContent, /unavailable/);
      assert.doesNotMatch(host.textContent, /private|incomplete/);
      dispose();
      assert.equal(host.firstChild, null);
    }
  }
  assert.equal(conversions, 0);
});

test("broken wrappers pass through the remaining content once without keeping detached actions", () => {
  const doc = createMiniDocument();
  const slots = new SlotRegistry();
  const host = doc.createElement("span");
  const slot = "conversation.hero.headline";
  let failed = 0, contents = 0, releases = 0;
  const active = [];
  for (let i = 0; i < 8; i++) {
    slots.register({slot, pluginId:"interrupted", id:String(i), order:i, render(el, ctx) {
      failed++;
      const inner = doc.createElement("span");
      el.append(inner);
      ctx.renderChildren(inner);
      throw new Error("wrapper failed after placement");
    }});
  }
  slots.register({slot, pluginId:"title", id:"label", order:10, render(el, ctx) {
    active.push(ctx);
    const inner = doc.createElement("span");
    el.append("Title ", inner);
    ctx.renderChildren(inner);
  }});
  const outlet = slots.mountSlotOutlet(host, slot, {children(el) {
    contents++;
    el.textContent = "content";
    return () => { releases++; };
  }});
  assert.equal(host.textContent, "Title content");
  assert.deepEqual([failed, contents, active.length, releases], [8, 1, 1, 0]);
  assert(active[0].isActionValid());
  outlet.dispose();
  active[0].renderChildren(host);
  assert.equal(active[0].isActionValid(), false);
  assert.deepEqual([contents, releases, host.textContent], [1, 1, ""]);
});

test("a declaration retired by its own render leaves no mounted actions or subscriptions", () => {
  const doc = createMiniDocument();
  for (const duringFirstMount of [true, false]) {
    const slots = new SlotRegistry();
    const key = "sidebar.brand.name";
    const owner = slots.declareSlot(key);
    const host = doc.createElement("div");
    const lifecycle = [];
    let action;
    const register = () => slots.register({id: "close", slot: key, order: 0, pluginId: "self", render(el, ctx) {
      lifecycle.push("render");
      action = ctx.isActionValid;
      owner.dispose();
      el.textContent = "released";
      return () => lifecycle.push("dispose");
    }});
    if (duringFirstMount) register();
    const outlet = owner.mountOutlet(host);
    if (!duringFirstMount) register();
    assert.equal(action(), false);
    assert.equal(host.childNodes.length, 0);
    assert.throws(() => outlet.update({}), StaleAuthorizationError);
    assert.throws(() => outlet.show(true), StaleAuthorizationError);
    register();
    outlet.dispose();
    assert.deepEqual(lifecycle, ["render", "dispose"]);
  }
});

test("SlotRegistry enforces children ownership (SlotOwnershipError / StaleAuthorizationError) and slots.inject declaration lifetime", () => {
  const doc = createMiniDocument();
  const slots = new SlotRegistry();

  // `slots.inject` waits until slot is declared, cleans up when undeclared, and re-runs on re-declaration!
  const lifecycle = [];
  const contributor = slots.forGeneration("contrib@1", "contrib");
  const uninject = contributor.inject("sidebar.panellist", reg => {
    lifecycle.push("inject-mounted");
    reg.register({
      id: "panel-a",
      slot: "sidebar.panellist",
      order: 1,
      render(el) { el.textContent = "Panel A"; },
    });
    return () => lifecycle.push("inject-disposed");
  });
  assert.deepEqual(lifecycle, []);
  assert.equal(slots.contributionsFor("sidebar.panellist").length, 0);

  const owner1 = slots.declareSlot("sidebar.panellist", ALL_SLOT_CATALOG["sidebar.panellist"], "owner-1");
  assert.deepEqual(lifecycle, ["inject-mounted"]);
  assert.equal(slots.contributionsFor("sidebar.panellist").length, 1);

  // Duplicate active claim throws SlotOwnershipError.
  assert.throws(
    () => slots.declareSlot("sidebar.panellist", ALL_SLOT_CATALOG["sidebar.panellist"], "owner-2"),
    SlotOwnershipError,
  );
  // Unauthorized direct mountSlotOutlet throws SlotOwnershipError while exclusively owned.
  assert.throws(
    () => slots.mountSlotOutlet(doc.createElement("div"), "sidebar.panellist"),
    SlotOwnershipError,
  );

  // Authorized handle mounts cleanly.
  const host = doc.createElement("div");
  const outlet = owner1.mountOutlet(host);
  assert.equal(host.textContent, "Panel A");

  // Disposing owner1 disposes outlet & runs inject cleanup, removing contributions!
  owner1.dispose();
  assert.deepEqual(lifecycle, ["inject-mounted", "inject-disposed"]);
  assert.equal(slots.contributionsFor("sidebar.panellist").length, 0);
  assert.throws(
    () => owner1.mountOutlet(doc.createElement("div")),
    StaleAuthorizationError,
  );

  // Re-declaring under owner2 automatically re-invokes live injector!
  const owner2 = slots.declareSlot("sidebar.panellist", ALL_SLOT_CATALOG["sidebar.panellist"], "owner-2");
  assert.deepEqual(lifecycle, ["inject-mounted", "inject-disposed", "inject-mounted"]);
  assert.equal(slots.contributionsFor("sidebar.panellist").length, 1);

  // Discarding contributor generation cleans up active inject and prevents future re-runs.
  slots.discardGeneration("contrib@1");
  assert.deepEqual(lifecycle, ["inject-mounted", "inject-disposed", "inject-mounted", "inject-disposed"]);
  assert.equal(slots.contributionsFor("sidebar.panellist").length, 0);
  uninject();
  owner2.dispose();
});

test("installWorkbenchComposition declares the catalog with operable mount and deterministic disposal", async () => {
  setLocale("en");
  const doc = createMiniDocument();
  const slots = new SlotRegistry();
  slots.setActiveSession("sess-live");

  const comp = installWorkbenchComposition(slots);

  let mountedSlots = 0;
  for (const name of Object.keys(CLIENT_SLOT_CATALOG)) {
    const child = name === "settings.launcher.notifications" || name === "settings.models.sign-in";
    assert.equal(slots.isDeclared(name), !child, `unexpected initial owner of ${name}`);
    const handle = child ? slots.declareSlot(name, CLIENT_SLOT_CATALOG[name], "page") : comp.handles[name];
    assert.ok(handle, `missing authority handle for ${name}`);
    let cleaned = false;
    const spec = CLIENT_SLOT_CATALOG[name];
    const remove = slots.register({
      id: `probe-${name}`,
      slot: name,
      pluginId: "probe",
      order: 1,
      ...(spec.kind === "keyed" ? { key: "k" } : {}),
      render(el, ctx) {
        const marker = doc.createElement("span");
        marker.textContent = `mounted:${name}`;
        if (ctx.renderChildren) {
          const inner = doc.createElement("span");
          ctx.renderChildren(inner);
          marker.append(inner);
        }
        el.replaceChildren(marker);
        return () => { cleaned = true; };
      },
    });
    const host = doc.createElement("div");
    const outlet = handle.mountOutlet(host, {
      ...(spec.kind === "keyed" ? { entryKey: "k" } : {}),
      ...(spec.kind === "hoc" ? { children: doc.createElement("span") } : {}),
    });
    assert.ok(host.textContent.includes(`mounted:${name}`), `slot ${name} failed to mount`);
    outlet.dispose();
    assert.equal(cleaned, true, `slot ${name} did not run unmount cleanup`);
    assert.equal(host.childNodes.length, 0, `slot ${name} leaked DOM nodes`);
    remove();
    if (child) handle.dispose();
    mountedSlots += 1;
  }
  assert.equal(mountedSlots, Object.keys(CLIENT_SLOT_CATALOG).length);

  const factoryEvents = [];
  const samplePropsByFactory = {
    "connector.account": { account: "mcp:docs", presentation:"section", placeContent: host => host.append(doc.createElement("fieldset")) },
    "contextMenu.button": { label: "Actions", toggle: button => {
      assert.equal(button.getAttribute("aria-haspopup"), "menu");
      assert.equal(button.getAttribute("aria-expanded"), "false");
      factoryEvents.push("ctx:menu");
    } },
    "conversation.approval.card": { requestKey:"3", callId:"4", ownerSessionId:"s", placeContent: host => host.append(doc.createElement("fieldset")) },
    "conversation.chat.reasoning.content": { text: "**Step 1**" },
    "conversation.chat.user.content": { text: "Hello user" },
    "conversation.content": { placeHistory: host => host.append(host.ownerDocument.createElement("ol")) },
    "conversation.images.content": { images: [{ src: "blob:1", name: "img1" }], openImage: i => factoryEvents.push(`img:${i}`) },
    "conversation.session.panel.details": { title:"child" },
    "conversation.session.panel.fold": { label:"Show fewer", expanded:true },
    "conversation.user.text": { text: "Token ghp_" + "a".repeat(36), interactive: true },
    "directory.browser": { placeContent: host => host.append(doc.createElement("fieldset")) },
    "directory.browser.dialog": { placeContent: host => host.append(doc.createElement("button")) },
    "directory.browser.native": { label:"Choose folder", choose: () => factoryEvents.push("dir:native") },
    "directory.browser.web": { placeContent: host => host.append(doc.createElement("button")) },
    "plugins.detail.shell": {
      title: "Build tools", statusTag: "Local", description: "Run a build",
      primaryAction: {label:"Configure", onClick: () => factoryEvents.push("plugin:open")},
      facts: {title:"Package", items:[{label:"Name", value:"compiler", mono:true, packageName:true}]},
    },
    "settings.section.view": {id:"general", placeContent: host => host.append(doc.createElement("form"))},
    "sidebar.files.navigator": { placeContent: host => host.append(doc.createElement("input")) },
    "sidebar.files.navigator.toggle": { placeContent: host => host.append(doc.createElement("svg")) },
    "sidebar.files.tree": { placeContent: host => host.append(doc.createElement("ul")) },
    "sidebar.panel.icon": { id:"tasks", size:16, active:false, fallback:doc.createElement("svg") },
    "sidebar.panel.trailing": { id:"tasks", wide:true, active:false },
    "workspace.picker": { placeContent: host => host.append(doc.createElement("select")) },
    "workspace.toast.content": { message: "Workspace added" },
  };

  const removeMark = slots.register({
    pluginId:"test", slot:"sidebar.panellist.trailing", order:0, id:"tasks",
    render(host, ctx) { host.textContent = ctx.props.wide ? "3" : "•"; },
  });
  let mountedFactories = 0;
  for (const name of Object.keys(CLIENT_FACTORY_CATALOG)) {
    assert.equal(slots.hasFactory(name), true, `factory ${name} must be registered`);
    const host = doc.createElement(name === "directory.browser.native" ? "button" : "div");
    if (name === "sidebar.files.navigator") host.hidden = true;
    const unmount = slots.mountFactory(name, host, samplePropsByFactory[name]);
    if (name === "sidebar.files.navigator") assert.equal(host.hidden,true);
    assert.ok(host.childNodes.length > 0, `factory ${name} rendered empty DOM`);

    if (name === "directory.browser" || name === "connector.account" || name === "conversation.approval.card") assert.equal(host.firstChild.tagName,"FIELDSET");
    if (name === "conversation.session.panel.details") assert.equal(host.firstChild.textContent,"child");
    if (name === "conversation.session.panel.fold") assert.equal(host.textContent,"Show fewer");
    if (name === "directory.browser.web" || name === "directory.browser.dialog") assert.equal(host.firstChild.tagName,"BUTTON");
    if (name === "workspace.picker") assert.equal(host.firstChild.tagName,"SELECT");
    if (name === "settings.section.view") assert.equal(host.firstChild.tagName,"FORM");
    if (name === "sidebar.files.navigator") assert.equal(host.firstChild.tagName,"INPUT");
    if (name === "sidebar.files.navigator.toggle") assert.equal(host.firstChild.tagName,"SVG");
    if (name === "sidebar.files.tree") assert.equal(host.firstChild.tagName,"UL");
    if (name === "conversation.chat.reasoning.content") {
      await loadMarkdownGrammar();
      assert.equal(host.find(el => el.tagName === "STRONG").textContent, "Step 1");
      assert(!host.find(el => el.tagName === "DETAILS"));
    }
    if (name === "plugins.detail.shell") {
      assert.equal(host.find(el => el.tagName === "H2").textContent, "Build tools");
      assert.equal(host.find(el => el.tagName === "DT").textContent, "Name");
      assert.equal(host.find(el => el.tagName === "CODE").textContent, "compiler");
    }
    // Exercise interactive controls where present
    const btn = host.tagName === "BUTTON" ? host : host.find(el => el.tagName === "BUTTON");
    const form = host.find(el => el.tagName === "FORM");
    const select = host.find(el => el.tagName === "SELECT");
    if (form) form.dispatchEvent({ type: "submit" });
    else if (btn) btn.click();
    else if (select) select.dispatchEvent({ type: "change" });

    unmount();
    assert.equal(host.childNodes.length, 0, `factory ${name} leaked DOM on unmount`);
    // Clicking after unmount must be an inert no-op (listeners removed & isActionValid false).
    const beforeCount = factoryEvents.length;
    if (form) form.dispatchEvent({ type: "submit" });
    else if (btn) btn.click();
    else if (select) select.dispatchEvent({ type: "change" });
    assert.equal(factoryEvents.length, beforeCount, `factory ${name} fired callback after unmount`);
    mountedFactories += 1;
  }
  removeMark();
  assert.equal(mountedFactories, Object.keys(CLIENT_FACTORY_CATALOG).length);
  assert.ok(factoryEvents.includes("ctx:menu"));
  assert.equal(factoryEvents.filter(event => event === "dir:native").length,1);
  assert.ok(factoryEvents.includes("plugin:open"));

  comp.dispose();
  for (const name of Object.keys(CLIENT_SLOT_CATALOG)) {
    assert.equal(slots.isDeclared(name), false);
  }
  for (const name of Object.keys(CLIENT_FACTORY_CATALOG)) {
    assert.equal(slots.hasFactory(name), false);
  }
});

test("a failed live factory hands just its own mount to the current default", async () => {
  const slots = new SlotRegistry();
  const comp = installWorkbenchComposition(slots);
  const doc = createMiniDocument();
  const [a,b] = [doc.createElement("div"),doc.createElement("div")];
  const name = "conversation.chat.reasoning.content";
  const register = label => slots.registerFactory(name, {
    pluginId:label,render(host) { host.textContent = label; },
  });
  let text = "**Earlier**";
  let reject;
  register("first");
  const stop = slots.mountFactory(name, a, (_valid, fail) => {
    reject=fail;
    return {text};
  });
  const peer = slots.mountFactory(name, b);
  const retired=reject;
  text="**Latest**";
  retired();
  await loadMarkdownGrammar();
  assert.equal(a.find(el=>el.tagName==="STRONG").textContent,"Latest");
  assert.equal(b.textContent,"first");
  register("later");
  retired();
  assert.equal(a.textContent,"later");
  assert.equal(b.textContent,"later");
  stop();peer();comp.dispose();
});

test("a factory occurrence follows late registration, replacement, and generation loss", () => {
  const slots = new SlotRegistry();
  const host = createMiniDocument().createElement("div");
  const name = "workspace.toast.content";
  const renders = [];
  const cleanups = [];
  function register(label) {
    return slots.forGeneration(label, "owner").registerFactory(name, {
      render(el, ctx) {
        el.textContent = label;
        renders.push(ctx);
        return () => cleanups.push(label);
      },
    });
  }
  const dispose = slots.mountFactory(name, host, {message:"default"});
  const retire = register("initial");
  assert.equal(host.textContent, "initial");
  const workbench = installWorkbenchComposition(slots);
  assert.equal(renders.length, 1);
  register("new");
  assert.equal(renders[0].isActionValid(), false);
  retire();
  slots.setActiveSession("other");
  assert.equal(host.textContent, "new");
  assert.equal(renders.length, 2);
  slots.discardGeneration("new");
  assert.equal(renders[1].isActionValid(), false);
  assert.deepEqual(cleanups, ["initial", "new"]);
  assert.equal(host.textContent, "default");
  workbench.dispose();
  assert.equal(host.childNodes.length, 0);
  dispose();
  register("after");
  assert.equal(renders.length, 2);
});

test("default panel slots return host visibility on factory replacement", () => {
  const slots = new SlotRegistry();
  const doc = createMiniDocument();
  const workbench = installWorkbenchComposition(slots);
  for (const name of ["sidebar.panel.icon","sidebar.panel.trailing"]) {
    const host = doc.createElement("span");
    const stop = slots.mountFactory(name, host, {id:"tasks",fallback:doc.createElement("svg")});
    const remove = slots.registerFactory(name, {
      pluginId:"badge", render(el) { el.textContent = "2"; },
    });
    assert.equal(host.textContent, "2");
    assert(!host.hidden);
    remove();
    assert.equal(host.hidden,name==="sidebar.panel.trailing");
    stop();
  }
  workbench.dispose();
});

test("a factory replacement during render cleans the first mount before entering its successor", () => {
  const slots = new SlotRegistry();
  const name = "sidebar.panel.icon";
  const host = createMiniDocument().createElement("span");
  const log = [];
  slots.registerFactory(name, {
    pluginId:"one", render() {
      log.push("one");
      slots.registerFactory(name, {
        pluginId:"two", render(el) {
          log.push("two");
          el.textContent = "two";
          return () => log.push("retired two");
        },
      });
      return () => log.push("retired one");
    },
  });
  const stop = slots.mountFactory(name, host);
  assert.deepEqual(log, ["one", "retired one", "two"]);
  assert.equal(host.textContent, "two");
  slots.discardGeneration("two");
  assert.equal(host.childNodes.length, 0);
  stop();
  assert.deepEqual(log, ["one", "retired one", "two", "retired two"]);
});

test("repeated factory mounts share observers and rebind only the active Session", () => {
  const slots = new SlotRegistry();
  const doc = createMiniDocument();
  const name = "conversation.chat.user.content";
  let observing = 0;
  for (const key of ["subscribeSession", "subscribeFactory"]) {
    const before = slots[key].bind(slots);
    slots[key] = (...args) => {
      const off = before(...args);
      observing++;
      return () => { observing--; off(); };
    };
  }
  const entries = [];
  const remove = slots.registerFactory(name, {
    pluginId:"user", render(host, ctx) {
      entries.push(ctx);
      host.textContent = ctx.sessionId;
    },
  });
  const hosts = Array.from({length:200}, () => doc.createElement("div"));
  const stops = hosts.map(el => slots.mountFactory(name, el));
  assert.equal(observing, 2);
  assert.equal(entries.length, 0);
  slots.setActiveSession("a");
  assert.equal(entries.length, 200);
  stops.pop()();
  slots.setActiveSession("b");
  assert.equal(entries.length, 399);
  assert(entries.slice(0, 200).every(m => !m.isActionValid()));
  assert.equal(hosts[0].textContent,"b");
  slots.setActiveSession(null);
  assert.equal(hosts[0].childNodes.length, 0);
  for (const stop of stops) stop();
  assert.equal(observing, 0);
  slots.setActiveSession("c");
  assert.equal(entries.length, 399);
  remove();
});

test("User text reuses matches only within the active workbench Session", t => {
  const scan = t.mock.method(CredentialScanner.prototype, "matchUncached");
  const doc = createMiniDocument();
  const text = "Example prompt for the selected session";
  const mount = slots => {
    const host = doc.createElement("div");
    const release = slots.mountFactory("conversation.user.text", host, {text});
    assert.equal(host.textContent, text);
    release();
  };
  const slots = new SlotRegistry();
  slots.setActiveSession("one");
  const comp = installWorkbenchComposition(slots);
  mount(slots);
  mount(slots);
  assert.equal(scan.mock.callCount(), 1, "remounting a row reuses its scan");
  slots.setActiveSession("two");
  mount(slots);
  assert.equal(scan.mock.callCount(), 2, "a different session starts without old prompts");

  const other = new SlotRegistry();
  other.setActiveSession("two");
  const peer = installWorkbenchComposition(other);
  mount(other);
  assert.equal(scan.mock.callCount(), 3, "independent workbenches share no raw input");
  peer.dispose();
  mount(slots);
  assert.equal(scan.mock.callCount(), 3, "closing a peer leaves the current cache alone");
  comp.dispose();
});

test("User text factories share the mask control and retire its disclosure with the mount", () => {
  const doc = createMiniDocument();
  const slots = new SlotRegistry();
  slots.setActiveSession("one");
  const comp = installWorkbenchComposition(slots);
  const host = doc.createElement("div");
  const text = "ghp_" + "x".repeat(36);
  const mount = interactive => slots.mountFactory("conversation.user.text", host, {text, interactive});
  const readOnly = mount(false);
  const masked = host.textContent;
  assert.notEqual(masked, text);
  assert.equal(host.find(el => el.tagName === "BUTTON"), null);
  readOnly();

  const release = mount(true);
  const button = host.find(el => el.tagName === "BUTTON");
  assert.equal(button.firstChild.getAttribute("data-icon"), "eye");
  assert.equal(button.getAttribute("aria-label"), "Show credential");
  button.click();
  assert.equal(host.textContent, text);
  assert.equal(button.firstChild.getAttribute("data-icon"), "eye-off");
  button.click();
  assert.equal(host.textContent, masked);
  release();
  button.click();
  assert.equal(button.getAttribute("aria-pressed"), "false");

  const retire = mount(true);
  const stale = host.find(el => el.tagName === "BUTTON");
  stale.click();
  assert.equal(stale.getAttribute("aria-pressed"), "true");
  slots.setActiveSession("two");
  assert.equal(stale.getAttribute("aria-pressed"), "false");
  stale.click();
  assert.equal(host.textContent, masked);
  retire();
  comp.dispose();
});

test("Passive labels mask every complete credential without caching raw titles", () => {
  let scans = 0;
  class Probe extends CredentialScanner {
    matchUncached(text, from) {
      scans++;
      return super.matchUncached(text, from);
    }
  }
  const scanner = new Probe(formatTables());
  const token = "ghp_" + "a".repeat(36);
  const masked = token.slice(0,8) + "*".repeat(32);
  const input = `🔑 ${token} / ${token}`;
  assert.equal(scanner.maskLabel(input), `🔑 ${masked} / ${masked}`);
  assert.equal(scanner.maskLabel("Ordinary title"), "Ordinary title");
  scans = 0;
  assert.equal(scanner.match(input, 0).masked, masked);
  assert.ok(scans > 0, "the passive label should not enter the message cache");
});

test("A long message scans only through the next credential on demand", () => {
  let calls = 0;
  class Probe extends CredentialScanner {
    matchUncached(text, from) {
      calls++;
      return super.matchUncached(text, from);
    }
  }
  const scanner = new Probe(formatTables());
  const token = "ghp_" + "a".repeat(36);
  const text = (token + " ").repeat(8192);
  const first = scanner.match(text, 0);
  assert.equal(first.end, token.length);
  assert.equal(calls, 1);
  assert.equal(scanner.match(text, first.end).start, token.length + 1);
  assert.equal(calls, 2);
});

test("CredentialScanner preserves arbitrary offsets across cache admission and eviction", () => {
  const scanner = new CredentialScanner(formatTables());
  const edgeCases = [
    "",
    "a",
    "Explain the folder structure.",
    "https://guest:example-credentials@host.invalid/",
    "ghp_" + "a".repeat(36),
    "KEY=value\nno recognized credential here",
    "sk-" + "a1".repeat(16) + " ghp_" + "b".repeat(36),
    "检查配置文件并保留缩进。",
    "-----BEGIN PRIVATE KEY-----\nexample\n-----END PRIVATE KEY-----",
    "sk-sk-sk-prefix-without-a-number",
    "sk-sk-" + "a1".repeat(16),
    "https://user:ghp_" + "c".repeat(36) + "@host.invalid/path",
    "eyJ" + "a".repeat(12) + ".eyJ" + "b".repeat(12) + "." + "c".repeat(12),
    "AKIA1234567890ABCDEF AIza" + "x".repeat(35),
    ...[256, 257].map(size => ("ghp_" + "a".repeat(36) + " ").repeat(5).padStart(size)),
  ];

  // Warm cache from 0, then verify EVERY arbitrary offset [0..len+1] matches uncached raw scan!
  for (const text of edgeCases) {
    scanner.match(text, 0);
    for (let from = 0; from <= text.length + 1; from += 1) {
      assert.deepEqual(
        scanner.match(text, from),
        scanner.matchUncached(text, from),
        `offset mismatch at from=${from} on ${JSON.stringify(text)}`,
      );
    }
  }

  // Evict the initial entries and compare newly admitted values.
  for (let i = 0; i < 9000; i += 1) {
    const s = `${i} ${edgeCases[i % edgeCases.length]}`;
    const hit = scanner.match(s, 0);
    if (i % 1000 === 0) {
      assert.deepEqual(hit, scanner.matchUncached(s, 0));
    }
  }
});

test("a Session picker keeps the owner's native controls on a private draft", () => {
  const slots = new SlotRegistry();
  const host = createMiniDocument().createElement("div");
  const events = [];
  const slot = "conversation.input.model";
  const outlet = slots.mountSlotOutlet(host, slot, {
    mountFallback(element) {
      assert.equal(element.firstChild,null);
      element.textContent = "Native";
      events.push("native");
      return () => events.push("closed");
    },
  });
  assert.equal(host.textContent, "Native");
  const release = slots.register({slot, id:"m", pluginId:"p", order:1, render(el, ctx) {
    el.textContent = ctx.sessionId;
    events.push(ctx.sessionId);
    return () => events.push("released");
  }});
  assert.equal(host.textContent, "Native");
  slots.setActiveSession("A");
  assert.equal(host.textContent, "A");
  slots.setActiveSession(null);
  assert.equal(host.textContent, "Native");
  release();
  outlet.dispose();
  assert.deepEqual(events, ["native","closed","A","released","native","closed"]);
});

test("native controls receive selected content once and release it on hide", () => {
  const slots = new SlotRegistry();
  slots.setActiveSession("s");
  const host = createMiniDocument().createElement("span");
  const slot = "conversation.input.placeholder";
  const projected = [];
  const outlet = slots.mountSlotOutlet(host,slot,{onSelection: node => projected.push(node?.textContent ?? null)});
  const describe = (id,order) => slots.register({
    id,slot,order,pluginId:"editor",render(el) { el.textContent = id; },
  });
  const stop = describe("A",1);
  describe("B",2);
  stop();
  outlet.show(false);
  outlet.dispose();
  assert.deepEqual(projected,[null,"A","B",null]);
});
