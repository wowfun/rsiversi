import test from "node:test";
import assert from "node:assert/strict";
import {
  ShortcutRegistry,
  bindingIssue,
  isWebBindingAllowed,
} from "../src/kernel/shortcuts.ts";

test("6-profile defaults resolve web:linux unassigned except Mod+Slash while desktop and web:windows/macos bind defaults", () => {
  const desktopAndWinMac = {
    "desktop:macos": "Mod+KeyN",
    "desktop:windows": "Mod+KeyN",
    "desktop:linux": "Mod+KeyN",
    "web:macos": "Mod+Alt+KeyN",
    "web:windows": "Mod+Alt+KeyN",
  };
  const allProfiles = {
    "desktop:macos": "Mod+Slash",
    "desktop:windows": "Mod+Slash",
    "desktop:linux": "Mod+Slash",
    "web:macos": "Mod+Slash",
    "web:windows": "Mod+Slash",
    "web:linux": "Mod+Slash",
  };
  const matrix = [
    ["desktop", "macos", "Mod+KeyN", false],
    ["desktop", "windows", "Mod+KeyN", true],
    ["desktop", "linux", "Mod+KeyN", false],
    ["web", "macos", "Mod+Alt+KeyN", false],
    ["web", "windows", "Mod+Alt+KeyN", true],
    ["web", "linux", "", false],
  ];
  for (const [runtime, platform, expectedNew, expectPlus] of matrix) {
    const reg = new ShortcutRegistry({ runtime, platform });
    assert.equal(reg.usesPlusSeparator, expectPlus, `${runtime}:${platform} plus separator`);
    reg.register({ id: "keyboard-shortcuts", label: () => "Open", defaults: allProfiles });
    reg.register({ id: "new-session", label: () => "New", defaults: desktopAndWinMac });
    const rows = Object.fromEntries([...reg.bindings()].map(r => [r.id, r.binding]));
    assert.equal(rows["keyboard-shortcuts"], "Mod+Slash", `${runtime}:${platform} shortcuts.open`);
    assert.equal(rows["new-session"], expectedNew, `${runtime}:${platform} new-session`);
  }
});

test("isWebBindingAllowed and bindingIssue enforce platform rules", () => {
  assert.equal(isWebBindingAllowed("Mod+Slash", "linux"), true);
  assert.equal(isWebBindingAllowed("Mod+Shift+Comma", "linux"), true);
  assert.equal(isWebBindingAllowed("Mod+Shift+Period", "linux"), true);
  assert.equal(isWebBindingAllowed("Mod+Alt+KeyN", "linux"), false);
  assert.equal(isWebBindingAllowed("Mod+Comma", "linux"), false);

  assert.equal(isWebBindingAllowed("Mod+Alt+KeyN", "windows"), true);
  assert.equal(isWebBindingAllowed("Mod+Shift+KeyF", "windows"), true);
  assert.equal(isWebBindingAllowed("Mod+Comma", "windows"), true);
  assert.equal(isWebBindingAllowed("Mod+Alt+Shift+KeyZ", "windows"), true);
  assert.equal(isWebBindingAllowed("Mod+KeyN", "windows"), false);

  assert.equal(isWebBindingAllowed("Mod+Alt+KeyN", "macos"), true);
  assert.equal(isWebBindingAllowed("Control+Backquote", "macos"), true);

  assert.equal(bindingIssue("KeyA", "web", "linux"), "modifier-required");
  assert.equal(bindingIssue("Shift+KeyA", "web", "linux"), "modifier-required");
  assert.equal(bindingIssue("Mod+KeyC", "web", "linux"), "reserved");
  assert.equal(bindingIssue("Mod+Alt+KeyN", "web", "linux"), "unsupported-browser");
  assert.equal(bindingIssue("Mod+Shift+Comma", "web", "linux"), null);
  assert.equal(bindingIssue("Mod+Alt+KeyN", "web", "windows"), null);
  assert.equal(bindingIssue("Mod+KeyN", "desktop", "linux"), null);
  assert.equal(bindingIssue("Mod+KeyY", "desktop", "linux"), "reserved");
  assert.equal(bindingIssue("Mod+KeyA", "desktop", "linux"), "reserved");
  assert.equal(bindingIssue("Mod+Alt+KeyY", "desktop", "linux"), null);
  assert.equal(bindingIssue("Mod+Shift+KeyA", "desktop", "linux"), null);
  assert.equal(bindingIssue("Mod+Alt+KeyY", "web", "linux"), "unsupported-browser");
  assert.equal(bindingIssue("Mod+BogusKey", "desktop", "linux"), "unsupported-key");
});

test("registered shortcuts format platform-native glyphs", () => {
  function labels(combo, platform) {
    const registry = new ShortcutRegistry({platform});
    registry.register({id:"named", label:() => "Named", combo});
    return registry.keyLabels([...registry.bindings()][0]);
  }
  assert.deepEqual(labels("Mod+Slash", "linux"), ["Ctrl", "/"]);
  assert.deepEqual(labels("Mod+Alt+KeyK", "windows"), ["Ctrl", "Alt", "K"]);
  assert.deepEqual(labels("Mod+Alt+KeyK", "macos"), ["⌥", "⌘", "K"]);
  assert.deepEqual(labels("Mod+Shift+Comma", "macos"), ["⇧", "⌘", ","]);
});

function shortcutStorage(t, values) {
  const operations = [];
  const directory = {
    async getFileHandle() {
      operations.push("read");
      return {
        getFile: async () => new Blob([JSON.stringify(values)]),
        createWritable: async () => ({
          async write(body) { operations.push("write"); values = JSON.parse(await body.text()); },
          async close() {},
        }),
      };
    },
    async removeEntry() {
      operations.push("remove");
      values = {};
    },
  };
  t.mock.getter(globalThis, "navigator", () => ({
    storage: {getDirectory: async () => directory},
    locks: {request: (_name, action) => action()},
  }));
  return operations;
}

test("a shortcut edit checks the current physical keys, including the fixed Shift variant", async t => {
  const operations = shortcutStorage(t, {peer:"Control+KeyJ"});
  const registry = new ShortcutRegistry({runtime:"desktop", platform:"windows"});
  registry.register({id:"zoom", label:() => "Zoom", combo:"Mod+Equal", fixed:"also-shifted"});
  registry.register({id:"peer", label:() => "Peer", combo:"Mod+KeyP"});
  registry.register({id:"open", label:() => "Open", combo:"Mod+KeyO"});
  for (const [binding, owner] of [
    ["Control+Shift+Equal", "zoom"], ["Control+Equal", "zoom"], ["Mod+KeyJ", "peer"],
  ]) {
    const result = await registry.change("open", "Mod+KeyO", binding);
    assert.deepEqual(Array.isArray(result) ? result.map(row => row.id) : result, [owner]);
  }
  assert.deepEqual(operations, ["read", "read", "read"]);
  assert.deepEqual([...registry.bindings()].map(row => row.binding), ["Mod+Equal", "Control+KeyJ", "Mod+KeyO"]);
});

test("a saved primary alias hides a later default and yields to fixed keys without rewriting the file", async t => {
  const operations = shortcutStorage(t, {saved:"Control+Shift+Equal"});
  const registry = new ShortcutRegistry({runtime:"desktop", platform:"linux"});
  registry.register({id:"saved", label:() => "Saved", combo:"Mod+KeyS"});
  assert.equal(await registry.change("saved", "Mod+KeyS", ""), "changed");
  const state = () => [...registry.bindings()].map(row => row.binding);
  registry.register({id:"late", label:() => "Late", combo:"Mod+Shift+Equal"});
  assert.deepEqual(state(), ["Control+Shift+Equal", ""]);
  const release = registry.register({id:"zoom", label:() => "Zoom", combo:"Mod+Equal", fixed:"also-shifted"});
  assert.deepEqual(state(), ["", "", "Mod+Equal"]);
  registry.register({id:"other", label:() => "Other", combo:"Mod+KeyT"});
  async function checkOwner(owner) {
    const result = await registry.change("other", "Mod+KeyT", "Mod+Shift+Equal");
    assert.deepEqual(Array.isArray(result) ? result.map(row => row.id) : result, [owner]);
  }
  await checkOwner("zoom");
  release();
  assert.deepEqual(state(), ["Control+Shift+Equal", "", "Mod+KeyT"]);
  await checkOwner("saved");
  assert.deepEqual(operations, ["read", "read", "read"]);
  assert.equal(await registry.restoreDefaults(registry.overrides), "saved");
  assert.deepEqual(operations, ["read", "read", "read", "read", "remove"]);
  assert.deepEqual(state(), ["Mod+KeyS", "Mod+Shift+Equal", "Mod+KeyT"]);
});

test("desktop chords require overlap, work in either order and reserve both singles", async t => {
  const operations = shortcutStorage(t,{});
  const registry = new ShortcutRegistry({runtime:"desktop",platform:"linux"});
  const hits = [];
  for (const id of ["first","also","single"]) registry.register({id,label:()=>id,handler:()=>hits.push(id)});
  const event = code => ({code,key:code,ctrlKey:true,shiftKey:false,altKey:false,metaKey:false,
    target:null,getModifierState:()=>false,preventDefault(){}});
  const chord = registry.recorded(event("KeyJ"),"KeyK");
  assert.equal(chord, "Mod+KeyJ+KeyK");
  assert.equal(await registry.change("first","",chord),"saved");
  assert.equal(await registry.change("also","","Mod+KeyJ+KeyL"),"saved");
  for (const [binding, owners] of [
    ["Mod+KeyK",["first"]], ["Mod+KeyJ",["first","also"]], ["Control+KeyJ+KeyK",["first"]],
  ]) {
    const result = await registry.change("single","",binding);
    assert.deepEqual(result.map(row=>row.id),owners);
  }
  assert.equal(await registry.change("single","","Mod+KeyL+KeyL"),"unsupported-key");
  assert.equal(bindingIssue("Mod+KeyK+KeyZ","desktop","linux"),"reserved");
  assert.equal(bindingIssue("Mod+Alt+KeyK+KeyL","web","windows"),"unsupported-browser");
  assert.equal(isWebBindingAllowed("Mod+Alt+KeyK+KeyL","windows"),false);
  const [row] = registry.bindings();
  assert.deepEqual(registry.keyLabels(row), ["Ctrl","J","K"]);
  const press = code => assert.equal(registry.handleKeyDown(event(code)),true);
  press("KeyJ");
  registry.releaseKey(event("KeyJ"));
  press("KeyK");
  assert.deepEqual(hits,[]);
  press("KeyJ");
  press("KeyJ");
  press("KeyL");
  press("KeyJ");
  press("KeyK");
  assert.deepEqual(hits,["first","also","first"]);
  assert.equal(operations.filter(op=>op==="write").length,2);
});

test("desktop starts the lookup before the first native accelerator without waiting for idle", async t => {
  const operations = shortcutStorage(t,{settings:"Mod+KeyG"});
  globalThis.window = new EventTarget();
  const life = new AbortController();
  t.after(() => { life.abort(); delete globalThis.window; });
  const registry = new ShortcutRegistry({runtime:"desktop",platform:"linux"});
  const applied = Promise.withResolvers();
  registry.onBindingsChanged = applied.resolve;
  let opened = 0;
  registry.register({id:"settings",label:()=>"Settings",combo:"Mod+Comma",handler:()=>opened++});
  registry.connect(life.signal);
  const press = code => registry.handleKeyDown({target:null,code,ctrlKey:true,altKey:false,shiftKey:false,
    metaKey:false,preventDefault() {}});
  assert.equal(press("Comma"),false);
  await applied.promise;
  assert.equal(press("Comma"),false);
  assert.equal(press("KeyG"),true);
  assert.equal(opened,1);
  assert.deepEqual(operations,["read"]);
});

test("Web defers the first shortcut read, lets pageshow supersede it and skips retired workbenches", async t => {
  const operations = shortcutStorage(t,{find:"Mod+KeyG"});
  const callbacks = [];
  const win = new EventTarget();
  win.requestIdleCallback = (fn, options) => {
    assert(options.timeout > 0);
    callbacks.push(fn);
  };
  globalThis.window = win;
  const life = new AbortController();
  t.after(() => { life.abort(); delete globalThis.window; });
  const attach = () => {
    const registry = new ShortcutRegistry({runtime:"web", platform:"windows"});
    registry.register({id:"find", label:()=>"Find", combo:"Mod+KeyF"});
    registry.connect(life.signal);
    return registry;
  };
  const first = attach();
  assert.deepEqual(operations,[]);
  const applied = Promise.withResolvers();
  first.onBindingsChanged = applied.resolve;
  callbacks.shift()();
  await applied.promise;
  assert.equal([...first.bindings()][0].binding,"Mod+KeyG");
  assert.deepEqual(operations,["read"]);
  const second = attach();
  const resumed = Promise.withResolvers();
  second.onBindingsChanged = resumed.resolve;
  win.dispatchEvent(Object.assign(new Event("pageshow"),{persisted:true}));
  await resumed.promise;
  callbacks.shift()();
  attach();
  life.abort();
  callbacks.shift()();
  await new Promise(resolve=>setImmediate(resolve));
  assert.deepEqual(operations,["read","read","read"]);
});

test("desktop guests forward only allowlisted current UI chords outside recording", async t => {
  shortcutStorage(t,{});
  globalThis.KeyboardEvent = class { constructor(type, props) { Object.assign(this, props); } };
  t.after(() => { delete globalThis.KeyboardEvent; });
  const registry = new ShortcutRegistry({runtime:"desktop",platform:"linux"});
  const hits = [];
  const app = {label:()=>"Test",allowInInput:true,handler:ev=>hits.push([ev.code, ev.shiftKey])};
  registry.register({...app,id:"find.open",combo:"Mod+KeyL"});
  registry.register({...app,id:"sidebar.left.toggle",combo:"Mod+Shift+BracketLeft"});
  registry.register({...app,id:"tool-approve",combo:"Mod+Enter"});
  registry.register({...app,id:"file-save",combo:"Mod+KeyS"});
  registry.register({...app,id:"save-settings",combo:"Mod+Comma"});
  const published = [];
  const unsubscribe = registry.watchGuestBindings(keys=>published.push([keys,registry.recording]));
  assert.deepEqual(registry.guestBindings(),["Mod+KeyL","Mod+Shift+BracketLeft"]);
  for (const combo of ["Mod+Enter","Mod+KeyS","Mod+Comma"]) assert.equal(registry.guestShortcut(combo),false);
  assert.equal(registry.guestShortcut("Mod+Shift+BracketLeft"),true);
  assert.equal(await registry.change("find.open","Mod+KeyL","Mod+KeyT"),"saved");
  assert.equal(registry.guestShortcut("Mod+KeyL"),false);
  registry.setRecording(true);
  assert.equal(registry.guestShortcut("Mod+KeyT"),false);
  registry.setRecording(false);
  assert.equal(registry.guestShortcut("Mod+KeyT"),true);
  assert.deepEqual(hits,[["BracketLeft",true],["KeyT",false]]);
  assert.deepEqual(published,[false,true,false].map(recording => [["Mod+KeyT","Mod+Shift+BracketLeft"],recording]));
  unsubscribe();
  assert.equal(await registry.change("find.open","Mod+KeyT",""),"saved");
  assert.equal(published.length,3);
});
