import assert from "node:assert/strict";
import test from "node:test";
import { setLocale, t } from "../src/kernel/i18n.ts";
import { MuxCallError } from "../src/kernel/mux-client.ts";
import {
  SESSION_SURFACES_API,
  WORKSPACE_PLUGINS_API,
  WorkbenchController,
} from "../src/models/session-store.ts";

function firstUse(initialize, sessions = async () => []) {
  const controller = new WorkbenchController({
    async connect() {}, onStatusChange() {}, subscribe() { return () => {}; }, close() {},
    async call(path, request) {
      if (path.includes("/workspace/list/")) return {records:[], next:null};
      if (path.includes("/navigation/query/")) return {entries:await sessions(), next:null};
      if (path.includes("/workspace/register/")) return {id:"manual", coordinates:request};
      assert(path.includes("/workspace-default/initialize/"), path);
      return initialize();
    },
  });
  controller.setup.refreshModelChoices = async () => {};
  return controller;
}

test("the live directory replaces partial pages and disconnected owners without a second list", async () => {
  const record = id => ({id, coordinates:{location:{kind:"local"}, path:"/" + id}, environment_revision:1});
  const {promise: connected, resolve} = Promise.withResolvers();
  let status, feed, subscriptions = 0, reads = 0, stops = 0;
  const mux = {
    connected:true, async connect() {}, close() {},
    onStatusChange(handler) { status = handler; },
    subscribe(path, _request, handlers) {
      if (path.endsWith("/navigation/observe/2/stream")) {
        queueMicrotask(() => handlers.onItem({host_epoch:this.hostEpoch, page:{entries:[],metadata_revision:"0",next:null}}));
      }
      if (!path.endsWith("/workspace/observe/1/stream")) return () => {};
      subscriptions++;
      feed = handlers;
      resolve();
      return () => { stops++; };
    },
    async call(path) {
      if (path.includes("/workspace/list/")) { reads++; return {records:[],next:null}; }
      if (path.includes("/navigation/query/")) return {entries:[],next:null};
      if (path.includes("/workspace/update/")) return {...record("a"),name:"Shared"};
      throw Error(path);
    },
  };
  const controller = new WorkbenchController(mux);
  controller.setup.refreshModelChoices = async () => {};
  const state = () => controller.store.getSnapshot();
  const inventory = () => state().workspaces.map(row => row.id);
  try {
    const opening = controller.initialize();
    await connected;
    const next = {after_order:1};
    feed.onItem({first:true, records:[record("replaced")],next});
    assert.deepEqual(inventory(), []);
    feed.onItem({first:true, records:[record("a")],next,display_order:["b","a"]});
    feed.onItem({first:false, records:[record("b")],next:null});
    await opening;
    assert.deepEqual(inventory(), ["b","a"]);
    const draft = state().draft;
    draft.text = "keep";
    await controller.updateWorkspace("a", {name:"Shared"});
    feed.onItem({first:true,records:[{...record("a"),name:"Shared"}, record("b")],next:null});
    assert.equal(state().activeWorkspaceId,"b");
    assert.equal(state().draft,draft);
    const old = feed;
    mux.connected = false;
    status(false);
    mux.connected = true;
    status(true);
    assert.equal(stops,1);
    assert.equal(subscriptions,2);
    feed.onItem({first:true, records:[record("a")],next:null});
    old.onItem({first:true, records:[record("b")],next:null});
    assert.deepEqual(inventory(), ["a"]);
    feed.onItem({first:true, records:[record("b")],next:null});
    assert.equal(state().draft, draft);
    assert.equal(state().draft.text, "keep");
    feed.onError(new MuxCallError("unauthorized", "revoked"));
    assert.deepEqual(inventory(), []);
    assert.equal(stops,2);
    assert.equal(reads,0);
  } finally { controller.dispose(); }
});

function reconnectingWorkbench(connected, route) {
  const requests = [];
  let status, directory, navigation;
  const mux = {
    connected, close() {},
    async connect() { if (!this.connected) throw Error("temporarily unavailable"); },
    onStatusChange(handler) { status = handler; },
    subscribe(path, _request, handlers) {
      if (path.endsWith("/workspace/observe/1/stream")) directory = handlers;
      if (path.endsWith("/navigation/observe/2/stream")) navigation = handlers;
      return () => {};
    },
    async call(path, request, signal) {
      const operation = path.split("/").slice(-4,-2).join("/");
      requests.push(operation);
      if (operation === "configuration/status") return {allowed:!this.connected};
      if (operation === "models/list") return {models:[],has_more:false};
      if (operation === "settings/read") return null;
      return route(operation, signal, request);
    },
  };
  const controller = new WorkbenchController(mux);
  return {
    controller, requests,
    connect(value) { mux.connected = value; status(value); },
    workspaces(records) { directory.onItem({first:true,records,next:null}); },
    endWorkspaces() { directory.onEnd(); },
    sessions() { navigation.onItem({host_epoch:mux.hostEpoch,page:{entries:[],metadata_revision:"1",next:null}}); },
  };
}

function localRegistration(id) {
  return {id, coordinates:{location:{kind:"local"}, path:"/"+id}, environment_revision:1};
}

async function publishFirstInventory(peer, records) {
  const opening = peer.controller.initialize();
  await new Promise(resolve => setImmediate(resolve));
  peer.workspaces(records);
  peer.sessions();
  await opening;
}

test("a revocation beats a delayed registration and keeps the SSH draft private", async () => {
  const reply = Promise.withResolvers();
  const remote = {id:"build",coordinates:{location:{kind:"ssh",target:"build"},path:"/private"}};
  const peer = reconnectingWorkbench(true, op => {
    if (op === "workspace/register") return reply.promise;
    if (op === "ssh-targets/catalog") return {targets:[]};
    throw Error(op);
  });
  const {controller} = peer;
  try {
    await publishFirstInventory(peer, [remote]);
    const before = controller.store.getSnapshot();
    before.draft.text = "keep out of unassigned";
    const pending = controller.registerWorkspace(remote.coordinates.location, remote.coordinates.path);
    peer.workspaces([]);
    reply.resolve(remote);
    await assert.rejects(pending);
    const state = controller.store.getSnapshot();
    assert.equal(state.workspaces.length,0);
    assert.equal(state.activeWorkspaceId,null);
    assert.equal(state.draft.text,"");
    assert(controller.hasRetainedWorkspaceDraft(remote.id));
    assert.deepEqual(peer.requests.filter(op => op.startsWith("workspace/")),["workspace/register"]);
  } finally { controller.dispose(); }
});

test("a retired directory cannot publish replies from its former owner", async () => {
  const local = localRegistration("a"), created = localRegistration("b");
  const peer = reconnectingWorkbench(true, op => {
    if (op === "workspace/register") return created;
    if (op === "workspace/update") return {...local,name:"Old"};
    throw Error(op);
  });
  try {
    await publishFirstInventory(peer, [local]);
    const registration = peer.controller.registerWorkspace(created.coordinates.location,created.coordinates.path);
    const edit = peer.controller.updateWorkspace(local.id,{name:"Old"});
    peer.endWorkspaces();
    await Promise.all([assert.rejects(registration), assert.rejects(edit)]);
    const state = peer.controller.store.getSnapshot();
    assert.equal(state.workspaces.length,0);
    assert.equal(state.activeWorkspace,undefined);
    assert(!peer.requests.includes("workspace/get"));
  } finally { peer.controller.dispose(); }
});

test("newer Workspace edits and order survive delayed mutation replies", async () => {
  const reply = Promise.withResolvers();
  const a = localRegistration("a"), b = localRegistration("b"), c = localRegistration("c");
  const peer = reconnectingWorkbench(true, async op => {
    await reply.promise;
    if (op === "workspace/update") return {...a,name:"Older"};
    if (op === "workspace/insert_before") return {ids:["b","a","c"]};
    if (op === "workspace/register") return b;
    throw Error(op);
  });
  const {controller} = peer;
  try {
    await publishFirstInventory(peer, [a,b,c]);
    const edit = controller.updateWorkspace("a",{name:"Older"});
    const move = controller.moveWorkspace("b","a");
    const create = controller.registerWorkspace(b.coordinates.location, b.coordinates.path);
    peer.workspaces([c,{...a,name:"Edited"},{...b,name:"Adopted"}]);
    const published = controller.store.getSnapshot().workspaces;
    reply.resolve();
    await Promise.all([edit,move,create]);
    const state = controller.store.getSnapshot();
    assert.deepEqual(state.workspaces.map(w => w.name), ["c","Edited","Adopted"]);
    assert.equal(state.activeWorkspace.name,"Edited");
    assert(state.workspaces === published,"a stale receipt must not republish the directory");
    assert.deepEqual(peer.requests.filter(op => op.startsWith("workspace/")),
      ["workspace/update","workspace/insert_before","workspace/register"]);
  } finally { controller.dispose(); }
});

async function withAmbiguousRegistration(lookup, verify) {
  const a = localRegistration("a"), b = localRegistration("b");
  const peer = reconnectingWorkbench(true, (op, _signal, request) => {
    if (op === "workspace/register") return b;
    if (op === "workspace/get") {
      assert.deepEqual(request,{id:b.id});
      return lookup(b);
    }
    throw Error(op);
  });
  try {
    await publishFirstInventory(peer, [a]);
    const pending = peer.controller.registerWorkspace(b.coordinates.location,b.coordinates.path);
    peer.workspaces([{...a,name:"Edited"}]);
    await verify(peer,pending);
    assert.deepEqual(peer.requests.filter(op => op.startsWith("workspace/")),["workspace/register","workspace/get"]);
  } finally { peer.controller.dispose(); }
}

test("an unrelated publication during first registration checks only the missing id", async () => {
  await withAmbiguousRegistration(row => ({...row,name:"Fresh"}), async ({controller},pending) => {
    controller.selectWorkspace(await pending,"blank");
    const state = controller.store.getSnapshot();
    assert.equal(state.activeWorkspace.name,"Fresh");
    assert.deepEqual(state.workspaces.map(w => w.name),["Fresh","Edited"]);
  });
});

test("a Workspace lookup cannot return another registration on the same path", async () => {
  await withAmbiguousRegistration(row => ({...row,id:"other"}), async ({controller},pending) => {
    await assert.rejects(pending);
    assert.deepEqual(controller.store.getSnapshot().workspaces.map(w => w.id),["a"]);
  });
});

test("an ambiguous registration reports a lost workspace separately from a failed connection", async () => {
  for (const [kind,code] of [["domain","unknown"],["api","unauthorized"],["disconnected",null]]) {
    const failure = new MuxCallError(kind,"Connection lost",{code});
    await withAmbiguousRegistration(() => { throw failure; }, async ({controller},pending) => {
      await assert.rejects(pending, error => code ? error.message === t("workspace.listChanged") : error === failure);
      assert.equal(controller.store.getSnapshot().workspaces.length,1);
    });
  }
});

test("an in-flight Workspace lookup cannot supersede a newer directory publication", async () => {
  for (const visible of [true,false]) {
    const lookup = Promise.withResolvers();
    const sent = Promise.withResolvers();
    await withAmbiguousRegistration(row => {
      sent.resolve(row);
      return lookup.promise;
    }, async (peer,pending) => {
      const b = await sent.promise;
      peer.workspaces(visible ? [{...b,name:"Newer"}] : []);
      const published = peer.controller.store.getSnapshot().workspaces;
      lookup.resolve({...b,name:"Older"});
      if (visible) assert.equal(await pending,b.id);
      else await assert.rejects(pending);
      assert(peer.controller.store.getSnapshot().workspaces === published);
    });
  }
});

test("a failed first handshake recovers both live inventories and rechecks model access", async () => {
  const stale = Promise.withResolvers();
  const signals = [];
  const record = id => ({id, coordinates:{location:{kind:"local"},path:"/"+id}});
  const peer = reconnectingWorkbench(false, async (op, signal) => {
    signals.push(signal);
    await stale.promise;
    return op === "workspace/list" ? {records:[record("old")], next:null} : {entries:[],next:null};
  });
  const {controller} = peer;
  try {
    const opening = controller.initialize();
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(controller.setup.store.getSnapshot().allowed,true);
    peer.connect(true);
    peer.workspaces([record("new")]);
    peer.sessions();
    stale.resolve();
    await opening;
    assert.equal(controller.store.getSnapshot().activeWorkspaceId,"new");
    assert.equal(controller.setup.store.getSnapshot().allowed,false);
    assert.equal(signals.filter(s => s?.aborted).length,2);
    assert.deepEqual(peer.requests.sort(), ["configuration/status","configuration/status",
      "models/list","models/list","navigation/query","settings/read","settings/read","workspace/list"]);
  } finally { stale.resolve(); controller.dispose(); }
});

test("first use needs two completed inventories and never resends an interrupted creation", async () => {
  const pending = Promise.withResolvers();
  const peer = reconnectingWorkbench(true, () => pending.promise);
  const creations = () => peer.requests.filter(op => op === "workspace-default/initialize").length;
  try {
    const opening = peer.controller.initialize();
    await new Promise(resolve => setImmediate(resolve));
    peer.workspaces([]);
    peer.connect(false);
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(creations(),0);
    peer.connect(true);
    peer.workspaces([]);
    peer.sessions();
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(creations(),1);
    peer.connect(false);
    peer.connect(true);
    peer.sessions();
    peer.workspaces([]);
    pending.resolve({id:"late",coordinates:{location:{kind:"local"},path:"/late"}});
    await opening;
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(creations(),1);
    assert.equal(peer.controller.store.getSnapshot().activeWorkspaceId,null);
  } finally { pending.resolve(null); peer.controller.dispose(); }
});

test("a missing grant keeps the picker usable and other first-use failures explain how to recover", async () => {
  for (const [locale, code, action] of [["en","unauthorized",null], ["en","unavailable","Choose workspace"], ["zh-CN","unavailable","选择工作区"]]) {
    setLocale(locale);
    let attempts = 0;
    const controller = firstUse(() => {
      attempts++;
      throw new MuxCallError("api", "internal failure", {code});
    });
    try {
      await controller.initialize();
      const {workspaces, lastError} = controller.store.getSnapshot();
      assert.deepEqual(workspaces, []);
      if (action) {
        assert.ok(lastError.includes(action));
        assert.ok(!lastError.includes("internal failure"));
      } else assert.ok(!lastError);
      await controller.refreshWorkspaces();
      assert.equal(await controller.createSession(), null);
      assert.equal(attempts, 1);
      assert.equal(controller.store.getSnapshot().lastError, t("composer.chooseWorkspace"));
    } finally { controller.dispose(); setLocale("en"); }
  }
});

test("a slow recent list with a saved session prevents a default workspace mutation", async () => {
  const sessions = Promise.withResolvers();
  let attempts = 0;
  const controller = firstUse(() => { attempts++; return null; }, () => sessions.promise);
  try {
    const opening = controller.initialize();
    await new Promise(resolve => setImmediate(resolve));
    sessions.resolve([{session:"existing", metadata:{title:"First"}, path:"/repo", location:{kind:"local"}}]);
    await opening;
    assert.equal(controller.store.getSnapshot().sessions[0].sessionId, "existing");
    assert.equal(attempts, 0);
  } finally { controller.dispose(); }
});

test("a manual workspace choice supersedes pending first-use success or failure", async () => {
  for (const fail of [false, true]) {
    const requested = Promise.withResolvers();
    const result = Promise.withResolvers();
    const controller = firstUse(() => { requested.resolve(); return result.promise; });
    try {
      const opening = controller.initialize();
      await requested.promise;
      controller.selectWorkspace(await controller.registerWorkspace({kind:"local"}, "/repo"));
      if (fail) result.reject(Error("late"));
      else result.resolve({id:"late", coordinates:{location:{kind:"local"},path:"/late"}});
      await opening;
      const state = controller.store.getSnapshot();
      assert.equal(state.activeWorkspaceId, "manual");
      assert.ok(!state.lastError);
    } finally { controller.dispose(); }
  }
});

test("losing the last workspace releases plugins and keeps each draft with its owner", async () => {
  const id = "a".repeat(64);
  const workspace = {id, coordinates:{location:{kind:"local"}, path:"/repo"}};
  let records = [workspace];
  const creation = Promise.withResolvers();
  let observed = 0;
  const controller = new WorkbenchController({
    connected:true, onStatusChange() {}, close() {},
    subscribe(path) {
      if (path.includes("/workspace-plugins/observe/")) {
        observed++;
        return () => { observed--; };
      }
      return () => {};
    },
    async call(path, request) {
      if (path.includes("/workspace/list/")) return {records};
      if (path.includes("/workspace/register/")) return workspace;
      if (path.includes("/session/create/")) {
        await creation.promise;
        return {creation:request, draft:{revision:0, header:{session_id:request.session_id, coordinates:workspace.coordinates}}};
      }
      assert(path.includes("/workspace-default/initialize/"));
      return null;
    },
  });
  const state = () => controller.store.getSnapshot();
  try {
    await controller.refreshWorkspaces();
    assert.equal(observed, 1);
    const original = state().draft;
    original.text = "for repo";
    original.error = "could not submit";
    controller.store.setState(s => ({...s, lastError:original.error}));
    records = [];
    await controller.refreshWorkspaces();
    assert.deepEqual(state().workspaces, []);
    assert.equal(state().activeWorkspaceId, null);
    assert.equal(state().activeWorkspace, undefined);
    assert(!state().workspacePluginsSupported);
    assert.equal(observed, 0);
    assert.equal(state().lastError, null);
    assert(controller.hasRetainedWorkspaceDraft(id));
    const unassigned = state().draft;
    assert.equal(unassigned.text, "");
    unassigned.text = "next prompt";
    await controller.registerWorkspace({kind:"local"}, "/repo");
    controller.selectWorkspace(id, "blank");
    assert.equal(state().draft, original);
    assert.equal(state().lastError, original.error);
    assert.equal(observed, 1);
    await controller.refreshWorkspaces();
    assert.equal(state().draft, unassigned);
    assert.equal(unassigned.text, "next prompt");
    records = [workspace];
    await controller.refreshWorkspaces();
    assert.equal(state().draft, original);
    assert.equal(state().lastError, original.error);
    const pending = controller.startNewSession(id);
    records = [];
    await controller.refreshWorkspaces();
    creation.resolve();
    await pending;
    assert.equal(state().activeSessionId, null);
    assert.equal(state().draft, unassigned);
  } finally { controller.dispose(); }
});

test("late registry pages bind a searched Session only to its attached execution target", async () => {
  const local = {id:"a".repeat(64), coordinates:{location:{kind:"local"}, path:"/repo"}};
  const remote = {id:"b".repeat(64), coordinates:{location:{kind:"ssh",target:"build"}, path:"/repo"}};
  const scans = [];
  const attachmentReads = [];
  const controller = new WorkbenchController({
    onStatusChange() {}, subscribe() { return () => {}; }, close() {},
    async callRaw(path) { attachmentReads.push(path); throw Error("unexpected attachment read"); },
    async call(path, request) {
      if (path.includes("/workspace/list/")) {
        assert.equal(request.include_order, true);
        return {records:[local,remote],next:null,display_order:[remote.id,local.id]};
      }
      if (path.includes("/workspace-plugins/list/")) {
        scans.push(request.workspace_id);
        return {workspace_id:request.workspace_id, supported_location:false, plugins:[]};
      }
      if (path.includes("/conversation-history/")) {
        const coordinates = request.target === "build" ? remote.coordinates : {location:{kind:"ssh",target:"other"},path:"/repo"};
        return {target:request.target, coordinates, body:{durable_control_seq:0, durable_seq:0, running:false, entries:[]}};
      }
      return {body:[]};
    },
  });
  try {
    const unassigned = controller.store.getSnapshot().draft;
    unassigned.text = "private draft";
    await controller.selectSession("build");
    const draft = controller.store.getSnapshot().draft;
    assert.equal(draft.text, "", "Opening history must not take the first unsent prompt");
    await controller.refreshWorkspaces();
    assert.equal(controller.store.getSnapshot().activeWorkspaceId, remote.id);
    assert.deepEqual(controller.store.getSnapshot().workspaces.map(item => item.id), [remote.id, local.id]);
    assert.equal(controller.store.getSnapshot().draft, draft);
    await controller.selectSession("unregistered");
    await controller.refreshWorkspaces();
    const state = controller.store.getSnapshot();
    assert.equal(state.activeWorkspaceId, null);
    assert.deepEqual(state.activeWorkspace, {location:{kind:"ssh",target:"other"},path:"/repo"});
    assert.equal(state.workspacePluginsSupported, false);
    assert.deepEqual(scans, []);
    assert.deepEqual(attachmentReads, []);
    controller.selectWorkspace(null);
    assert.equal(controller.store.getSnapshot().draft, unassigned);
  } finally { controller.dispose(); }
});

const sshBuild = {id:"build",environment_revision:1,coordinates:{location:{kind:"ssh",target:"build"},path:"/work"}};
function buildCatalog(name) {
  return {targets:[{permissions:{use_target:true},candidate:{
    target:"build",name,endpoint:{user:"dev",host:"host",port:22},
  }}]};
}

test("the HTTP fallback keeps a confirmed manual move without losing a peer edit to a captioned workspace", async () => {
  const local = localRegistration("local");
  const captions = Promise.withResolvers(), listing = Promise.withResolvers();
  let first = true;
  const {controller} = reconnectingWorkbench(false,op => {
    if (op === "workspace/list") {
      if (!first) return listing.promise;
      first = false;
      return {records:[sshBuild,local]};
    }
    if (op === "ssh-targets/catalog") return captions.promise;
    if (op === "workspace/insert_before") return {ids:[local.id,sshBuild.id]};
    if (op === "workspace/update") return {...local,name:"Edited here"};
    throw Error(op);
  });
  try {
    await controller.refreshWorkspaces();
    const refresh = controller.refreshWorkspaces();
    captions.resolve(buildCatalog("CI"));
    await controller.moveWorkspace(local.id,sshBuild.id);
    await controller.updateWorkspace(local.id,{name:"Edited here"});
    listing.resolve({records:[{...sshBuild,name:"Peer edit",extra_paths:["/second"],environment_revision:2},local],
      display_order:[sshBuild.id,local.id]});
    await refresh;
    const {workspaces,activeWorkspace} = controller.store.getSnapshot();
    assert.deepEqual(workspaces.map(w => [w.id,w.name]), [["local","Edited here"],["build","Peer edit"]]);
    assert.equal(activeWorkspace.sshName,"CI");
    assert.equal(activeWorkspace.environmentRevision,2);
    assert.deepEqual(activeWorkspace.extraPaths,["/second"]);
  } finally { controller.dispose(); }
});

function pendingSshCatalog(connected = true) {
  const calls = [];
  const peer = reconnectingWorkbench(connected,(op,signal) => {
    if (op === "workspace/list") return {records:[sshBuild]};
    if (op !== "ssh-targets/catalog") throw Error(op);
    const request = Promise.withResolvers();
    calls.push({...request,signal});
    return request.promise;
  });
  return {calls,peer,controller:peer.controller};
}

test("a new connection refreshes SSH captions for the same target and only if it remains visible", async () => {
  const {calls,peer,controller} = pendingSshCatalog();
  const name = () => controller.store.getSnapshot().workspaces[0]?.sshName;
  try {
    await publishFirstInventory(peer,[sshBuild]);
    calls[0].resolve(buildCatalog("Previous"));
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(name(),"Previous");
    peer.connect(false);
    peer.connect(true);
    assert.equal(calls.length,1);
    peer.workspaces([sshBuild]);
    peer.sessions();
    assert.equal(name(),undefined);
    assert.equal(calls.length,2);
    const picker = controller.sshDirectoryTargets(new AbortController().signal);
    assert.equal(calls.length,2);
    calls[1].resolve(buildCatalog("Renamed"));
    await picker;
    peer.workspaces([{...sshBuild,name:"Docs"}]);
    assert.equal(name(),"Renamed");
    peer.connect(false);
    peer.connect(true);
    peer.workspaces([localRegistration("local")]);
    peer.sessions();
    assert.equal(calls.length,2);
  } finally { controller.dispose(); }
});

test("a delayed HTTP caption lookup cannot rename a target on the new connection", async () => {
  const {calls,peer,controller} = pendingSshCatalog(false);
  try {
    await controller.initialize();
    assert.equal(calls.length,1);
    peer.connect(true);
    peer.workspaces([sshBuild]);
    peer.sessions();
    assert.equal(calls[0].signal.aborted,true);
    assert.equal(calls.length,2);
    calls[1].resolve(buildCatalog("Current"));
    await new Promise(resolve => setImmediate(resolve));
    calls[0].resolve(buildCatalog("Superseded"));
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(controller.store.getSnapshot().workspaces[0].sshName,"Current");
  } finally { controller.dispose(); }
});

test("pending SSH captions serve repeat inventories and the picker, and retire on grant loss", async () => {
  const {calls,peer,controller} = pendingSshCatalog();
  try {
    await publishFirstInventory(peer,[sshBuild]);
    peer.workspaces([{...sshBuild,name:"Changed"}]);
    const picker = new AbortController();
    const choices = controller.sshDirectoryTargets(picker.signal);
    picker.abort();
    assert.equal(calls.length,1);
    assert.equal(calls[0].signal.aborted,false);
    peer.workspaces([]);
    assert.equal(calls[0].signal.aborted,true);
    peer.workspaces([sshBuild]);
    assert.equal(calls.length,2);
    calls[1].resolve(buildCatalog("Current"));
    await new Promise(resolve => setImmediate(resolve));
    calls[0].resolve(buildCatalog("Retired"));
    await assert.rejects(choices,{name:"AbortError"});
    assert.equal(controller.store.getSnapshot().workspaces[0].sshName,"Current");
    peer.workspaces([sshBuild]);
    assert.equal(calls.length,2);
  } finally { controller.dispose(); }
});

test("a directory picker can release a catalog read or let an arriving SSH inventory finish it", async () => {
  const {calls,peer,controller} = pendingSshCatalog();
  try {
    await publishFirstInventory(peer,[localRegistration("local")]);
    assert.equal(calls.length,0);
    const retiring = new AbortController();
    const old = controller.sshDirectoryTargets(retiring.signal);
    retiring.abort();
    assert.equal(calls[0].signal.aborted,true);
    const current = new AbortController();
    const fresh = controller.sshDirectoryTargets(current.signal);
    calls[0].resolve(buildCatalog("Old"));
    await assert.rejects(old,{name:"AbortError"});
    peer.workspaces([sshBuild]);
    current.abort();
    assert.equal(calls.length,2);
    assert.equal(calls[1].signal.aborted,false);
    calls[1].resolve(buildCatalog("Current"));
    await fresh;
    assert.equal(controller.store.getSnapshot().workspaces[0].sshName,"Current");
  } finally { controller.dispose(); }
});

test("display-only SSH captions do not suppress a valid edit or reorder in HTTP fallback", async () => {
  const remote = sshBuild;
  const local = {id:"local",coordinates:{location:{kind:"local"},path:"/home"}};
  const names = Promise.withResolvers();
  const receipts = Promise.withResolvers();
  const {controller} = reconnectingWorkbench(false,async op => {
    if (op === "workspace/list") return {records:[remote,local]};
    if (op === "ssh-targets/catalog") return names.promise;
    await receipts.promise;
    if (op === "workspace/update") return {...remote,name:"Edited"};
    if (op === "workspace/insert_before") return {ids:[local.id,remote.id]};
    throw Error(op);
  });
  try {
    await controller.refreshWorkspaces();
    const edit = controller.updateWorkspace(remote.id,{name:"Edited"});
    const move = controller.moveWorkspace(local.id,remote.id);
    names.resolve(buildCatalog("CI"));
    await new Promise(resolve => setImmediate(resolve));
    const rows = () => controller.store.getSnapshot().workspaces;
    assert.equal(rows()[0].sshName,"CI");
    receipts.resolve();
    await Promise.all([edit,move]);
    assert.deepEqual(rows().map(w => w.name),["home","Edited"]);
    assert.equal(rows()[1].sshName,"CI");
  } finally { controller.dispose(); }
});

test("an HTTP listing cannot restore a Workspace deleted before the reply", async () => {
  const row = localRegistration("a");
  const listing = Promise.withResolvers();
  let reads = 0;
  const {controller} = reconnectingWorkbench(false, op => {
    if (op === "workspace/list") return ++reads === 1 ? {records:[row]} : listing.promise;
    if (op === "workspace/delete") return true;
    throw Error(op);
  });
  try {
    await controller.refreshWorkspaces();
    const pending = controller.refreshWorkspaces();
    await controller.deleteWorkspace("a");
    listing.resolve({records:[row]});
    await pending;
    assert.equal(controller.store.getSnapshot().workspaces.length,0);
    assert.equal(reads,2);
  } finally { controller.dispose(); }
});

test("a workspace listing preserves a registration and its draft made while the page was in flight", async () => {
  const listing = Promise.withResolvers();
  const local = {id:"a".repeat(64), coordinates:{location:{kind:"local"}, path:"/repo"}};
  const remote = {id:"b".repeat(64), coordinates:{location:{kind:"ssh", target:"build"}, path:"/repo"}};
  const scans = [];
  let listReads = 0;
  const controller = new WorkbenchController({
    onStatusChange() {}, subscribe() { return () => {}; }, close() {},
    async call(path, request) {
      if (path.includes("/workspace/list/")) { listReads++; return listing.promise; }
      if (path.includes("/workspace/register/")) return remote;
      if (path.includes("/workspace-plugins/list/")) {
        scans.push(request.workspace_id);
        return {workspace_id:request.workspace_id, supported_location:false, plugins:[]};
      }
      throw Error(path);
    },
  });
  try {
    const first = controller.refreshWorkspaces();
    const second = controller.refreshWorkspaces();
    const draft = controller.store.getSnapshot().draft;
    draft.text = "review the remote build";
    const id = await controller.registerWorkspace(remote.coordinates.location, remote.coordinates.path);
    controller.selectWorkspace(id, "blank");
    listing.resolve({records:[local], next:null});
    await Promise.all([first, second]);
    const state = controller.store.getSnapshot();
    assert.equal(state.activeWorkspaceId, remote.id);
    assert.equal(state.draft, draft);
    assert.equal(state.draft.text, "review the remote build");
    assert.deepEqual(state.workspaces.map(ws => ws.id), [local.id, remote.id]);
    assert.equal(state.workspacePluginsSupported, false);
    await controller.refreshWorkspacePlugins();
    assert.deepEqual(scans, []);
    assert.equal(listReads, 1);
  } finally { controller.dispose(); }
});

test("a retired observation clears workspace approvals before fallback or reconnect", async () => {
  const id = "a".repeat(64);
  let status, observer, reads = 0;
  const late = Promise.withResolvers();
  const mux = {
    connected:true, close() {}, onStatusChange(handler) { status = handler; },
    subscribe(path, _request, handlers) {
      if (path.includes("/workspace-plugins/observe/")) observer = handlers;
      return () => {};
    },
    async call(path) {
      if (path.includes("/workspace/list/")) return {records:[
        {id, coordinates:{location:{kind:"local"}, path:"/repo"}},
      ]};
      if (path.includes("/workspace-plugins/list/")) { reads++; return late.promise; }
      return {};
    },
  };
  const controller = new WorkbenchController(mux);
  const inventory = plugins => ({workspace_id:id, supported_location:true, plugins});
  const loaded = {workspace_id:id, plugin_id:"one", content_sha256:"b".repeat(64), slot:"transcript_card",
    payload:{kind:"declarative", view:{title:"Status", elements:[]}}};
  const plugin = {plugin_id:loaded.plugin_id, content_sha256:loaded.content_sha256, slot:loaded.slot,
    kind:loaded.payload.kind, title:"Status", approval_state:"approved", loaded};
  const state = () => controller.store.getSnapshot();
  try {
    await controller.refreshWorkspaces();
    const empty = state();
    observer.onItem(inventory([]));
    assert.equal(state(), empty);
    for (const mismatch of [
      {...plugin, plugin_id:"other"},
      {...plugin, loaded:{...loaded, workspace_id:"c".repeat(64)}},
      {...plugin, loaded:{...loaded, content_sha256:"c".repeat(64)}},
      {...plugin, content_sha256:undefined, loaded:{...loaded,content_sha256:undefined}},
      {...plugin, approval_state:"disabled"},
    ]) {
      observer.onItem(inventory([mismatch]));
      assert.deepEqual(state().mountedWorkspacePlugins, []);
    }
    observer.onItem(inventory([plugin]));
    observer.onItem(inventory({}));
    assert.deepEqual(state().workspacePlugins, []);
    observer.onItem({...inventory([plugin]),supported_location:false});
    assert.equal(state().workspacePluginsSupported, false);
    assert.deepEqual(state().workspacePlugins, []);
    assert.deepEqual(state().mountedWorkspacePlugins, []);
    observer.onItem(inventory([plugin]));
    assert.deepEqual(state().mountedWorkspacePlugins, [loaded]);
    const ended = observer;
    observer.onEnd();
    assert.equal(reads, 1);
    assert.deepEqual(state().workspacePlugins, []);
    assert.deepEqual(state().mountedWorkspacePlugins, []);
    mux.connected = false;
    status(false);
    mux.connected = true;
    status(true);
    late.resolve(inventory([plugin]));
    await new Promise(resolve => setImmediate(resolve));
    ended.onItem(inventory([plugin]));
    assert.deepEqual(state().mountedWorkspacePlugins, []);
    observer.onItem(inventory([plugin]));
    assert.deepEqual(state().mountedWorkspacePlugins, [loaded]);
    mux.connected = false;
    status(false);
    assert.deepEqual(state().mountedWorkspacePlugins, []);
    assert.deepEqual(state().workspacePlugins, []);
  } finally { controller.dispose(); }
});

test("saving uses a valid destination and only accepts a matching direct workspace receipt", async () => {
  const id = "a".repeat(64);
  const plugin = "a".repeat(63);
  const surface = plugin.toUpperCase() + ".x";
  const direct = {workspace_id:id, plugin_id:plugin, content_sha256:"b".repeat(64), slot:"transcript_card"};
  const writes = [];
  let receipt = direct, reads = 0;
  const controller = new WorkbenchController({
    onStatusChange() {}, close() {},
    async call(path, req) {
      if (path.includes("/workspace-plugins/list/")) {
        reads++;
        return {workspace_id:id, supported_location:true, plugins:[]};
      }
      writes.push(req);
      return receipt;
    },
  });
  try {
    controller.store.setState(s => ({...s, activeSessionId:"current", activeWorkspaceId:id, workspacePluginsSupported:true}));
    assert.deepEqual(await controller.graduateSurfaceToWorkspace(surface, 9), {status:"graduated", pluginId:plugin});
    assert.deepEqual(writes[0], {session_id:"current", surface_id:surface, expected_revision:9, plugin_id:plugin, overwrite:false});
    for (const invalid of [null, {body:direct}, {...direct, plugin_id:"other"}, {...direct, workspace_id:"c".repeat(64)}]) {
      receipt = invalid;
      assert.equal((await controller.graduateSurfaceToWorkspace(surface, 9)).status, "error");
      assert.equal(controller.store.getSnapshot().lastError, t("surface.saveUnconfirmed"));
    }
    controller.store.setState(s => ({...s, activeWorkspaceId:null}));
    receipt = {...direct, workspace_id:42};
    assert.equal((await controller.graduateSurfaceToWorkspace(surface, 9)).status, "error");
    receipt = direct;
    assert.equal((await controller.graduateSurfaceToWorkspace(surface, 9)).status, "graduated");
    assert.equal(reads, 1);
  } finally { controller.dispose(); }
});

test("failed plugin writes leave the next workspace and its conversation alone", async () => {
  const approval = Promise.withResolvers(), save = Promise.withResolvers();
  const controller = new WorkbenchController({
    onStatusChange() {}, close() {},
    call(path) { return path.includes("/set-approval/") ? approval.promise : save.promise; },
  });
  try {
    controller.store.setState(s => ({...s, activeSessionId:"first", activeWorkspaceId:"a"}));
    const removing = controller.forgetWorkspacePlugin("missing");
    const saving = controller.graduateSurfaceToWorkspace("card", 2);
    controller.store.setState(s => ({...s, activeSessionId:"second", activeWorkspaceId:"b", lastError:"current"}));
    approval.reject(Error("old workspace"));
    assert.equal(await removing, false);
    assert.equal(controller.store.getSnapshot().lastError, "current");
    save.reject(Error("old session"));
    assert.equal((await saving).status, "error");
    assert.equal(controller.store.getSnapshot().lastError, "current");
  } finally { controller.dispose(); }
});

test("an unavailable plugin observer falls back once and reconnects to the selected workspace", async () => {
  const id = "a".repeat(64);
  const remote = "b".repeat(64);
  let status, observer, reads = 0, subscriptions = 0, closes = 0;
  const mux = {
    connected:false, close() {}, onStatusChange(handler) { status = handler; },
    subscribe(path, _request, handlers) {
      if (path.includes("/settings/observe/") || path.includes("/workspace/observe/") || path.includes("/navigation/observe/")) return () => {};
      assert.ok(path.includes("/workspace-plugins/observe/"));
      subscriptions++;
      observer = handlers;
      return () => { closes++; };
    },
    async call(path) {
      if (path.includes("/workspace/list/")) return {records:[
        {id, coordinates:{location:{kind:"local"}, path:"/repo"}},
        {id:remote, coordinates:{location:{kind:"ssh",target:"build"}, path:"/repo"}},
      ]};
      if (path.includes("/workspace-plugins/set-approval/")) return {};
      assert.ok(path.includes("/workspace-plugins/list/"));
      reads++;
      return {workspace_id:id, supported_location:true, plugins:[]};
    },
  };
  const controller = new WorkbenchController(mux);
  try {
    await controller.refreshWorkspaces();
    assert.equal(reads, 1);
    mux.connected = true;
    status(true);
    assert.equal(subscriptions, 1);
    observer.onError();
    observer.onEnd();
    assert.equal(reads, 2);
    assert.equal(await controller.forgetWorkspacePlugin("removed"), true);
    assert.equal(reads, 3);
    mux.connected = false;
    status(false);
    mux.connected = true;
    status(true);
    assert.equal(subscriptions, 2);
    assert.equal(reads, 3);
    controller.selectWorkspace(null);
    assert.equal(closes, 1);
    controller.selectWorkspace(remote, "blank");
    await controller.refreshWorkspacePlugins();
    mux.connected = false;
    status(false);
    mux.connected = true;
    status(true);
    assert.equal(subscriptions, 2);
    assert.equal(reads, 3);
    controller.selectWorkspace(id, "blank");
    assert.equal(subscriptions, 3);
  } finally { controller.dispose(); }
});

test("WorkbenchController projects inline loaded workspace plugins with zero load/1 RPCs, observes live revocations, fences out-of-order scans, and enforces workspace authority", async () => {
  setLocale("en");
  const wsA = "1".repeat(64);
  const wsB = "2".repeat(64);
  const shaV1 = "a".repeat(64);
  const shaDrifted = "b".repeat(64);

  const calls = [];
  const subscriptions = new Map();
  let listCountA = 0;
  let slowFirstScanAResolver = null;
  let alreadyExistsOnGraduate = true;

  const makeApprovedPlugin = (idx, sha = shaV1) => ({
    plugin_id: `plugin_${String(idx).padStart(2, "0")}`,
    title: `Plugin ${idx}`,
    slot: idx % 2 === 0 ? "transcript_card" : "right_dock_tab",
    kind: "declarative",
    content_sha256: sha,
    declared_capabilities: [],
    approval_state: "approved",
    loaded: {
      workspace_id: wsA,
      plugin_id: `plugin_${String(idx).padStart(2, "0")}`,
      content_sha256: sha,
      slot: idx % 2 === 0 ? "transcript_card" : "right_dock_tab",
      payload: {
        kind: "declarative",
        view: {
          title: `Plugin ${idx}`,
          elements: [{ kind: "text", text: `Body ${idx}` }],
        },
        actions: {},
      },
    },
  });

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
    async call(path, req, signal) {
      calls.push({ path, req, signal });
      if (path.includes("workspace-plugins/load/")) {
        throw new Error("Unexpected N+1 workspace-plugins/load/1 RPC");
      }
      if (path.endsWith("/workspace/list/7/read")) {
        return {
          records: [
            {
              id: wsA,
              coordinates: { location: { kind: "local" }, path: "/repo/a" },
              name: "Repo A",
            },
            {
              id: wsB,
              coordinates: { location: { kind: "local" }, path: "/repo/b" },
              name: "Repo B",
            },
          ],
        };
      }
      if (path === `/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/list/1/read`) {
        if (req.workspace_id === wsA) {
          listCountA += 1;
          if (slowFirstScanAResolver) {
            return slowFirstScanAResolver;
          }
          return {
            workspace_id: wsA,
            supported_location: true,
            plugins: Array.from({ length: 32 }, (_, idx) => makeApprovedPlugin(idx)),
          };
        }
        return { workspace_id: wsB, supported_location: true, plugins: [] };
      }
      if (path === `/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/graduate/1/mutation`) {
        if (alreadyExistsOnGraduate && !req.overwrite) {
          throw new MuxCallError("domain", "already_exists", {
            code: "already_exists",
            message: "destination already exists",
          });
        }
        return {
          workspace_id: wsA,
          plugin_id: req.plugin_id,
          content_sha256: shaV1,
          slot: "transcript_card",
        };
      }
      if (path === `/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/set-approval/1/mutation`) {
        return {
          workspace_id: req.workspace_id,
          plugin_id: req.plugin_id,
          enabled: req.enabled,
        };
      }
      if (path === `/api/v2/${SESSION_SURFACES_API}/session-surfaces/read-workspace-text/1/read`) {
        return { path: req.path, text: "hello\n", truncated: false };
      }
      if (path.endsWith("/navigation/query/6/read")) {
        return {entries: [
          {session:"sess_a1", metadata:{title:"A1"}, workspace:wsA, path:"/repo/a", location:{kind:"local"}, last_activity_ms:"45"},
          {session:"sess_b1", metadata:{title:"B1"}, workspace:wsB, path:"/repo/b", location:{kind:"local"}, last_activity_ms:"42"},
        ], next:null};
      }
      if (path.endsWith("/session/conversation-history/16/read")) {
        return {target:req.target, body:{durable_control_seq:0, durable_seq:0, running:false, entries:[]}};
      }
      return {};
    },
    subscribe(path, req, handlers) {
      const key = `${path}:${req?.workspace_id ?? req?.session_id ?? ""}`;
      subscriptions.set(key, { path, req, handlers });
      if (path.includes("workspace-plugins/observe/")) queueMicrotask(() => handlers.onItem({
        workspace_id:req.workspace_id, supported_location:true,
        plugins:req.workspace_id === wsA ? Array.from({length:32}, (_, i) => makeApprovedPlugin(i)) : [],
      }));
      return () => subscriptions.delete(key);
    },
  };

  const controller = new WorkbenchController(mockMux);
  await controller.refreshWorkspaces();
  await controller.refreshRecentSessions();
  await new Promise(r => setTimeout(r, 15));

  assert.equal(listCountA, 0, "the observer's first snapshot already scanned the workspace");
  assert.equal(controller.store.getSnapshot().workspacePlugins.length, 32);
  assert.equal(controller.store.getSnapshot().mountedWorkspacePlugins.length, 32);
  assert.equal(calls.filter(c => c.path.includes("workspace-plugins/load/")).length, 0);

  // 2. R19: Live `workspace-plugins/observe/1/stream` update revoking/drifting plugins unmounts immediately!
  const wsObserve = subscriptions.get(
    `/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/observe/1/stream:${wsA}`,
  );
  assert.ok(wsObserve, "must subscribe to workspace-plugins/observe/1/stream for active workspace");
  const beforeChange = Promise.withResolvers();
  slowFirstScanAResolver = beforeChange.promise;
  const pending = controller.refreshWorkspacePlugins(wsA);
  wsObserve.handlers.onItem({
    workspace_id: wsA,
    supported_location: true,
    plugins: [
      {
        plugin_id: "plugin_00",
        title: "Edited On Disk",
        slot: "right_dock_tab",
        kind: "sandbox_esm",
        content_sha256: shaDrifted,
        declared_capabilities: ["workspace_read_text"],
        approval_state: "approval_required",
      },
    ],
  });
  beforeChange.resolve({workspace_id:wsA, supported_location:true, plugins:[makeApprovedPlugin(0)]});
  await pending;
  slowFirstScanAResolver = null;
  assert.equal(controller.store.getSnapshot().mountedWorkspacePlugins.length, 0);
  assert.equal(controller.store.getSnapshot().workspacePlugins[0]?.title, "Edited On Disk");
  assert.equal(controller.store.getSnapshot().workspacePlugins[0]?.slot, "right_dock_tab");
  assert.deepEqual(controller.store.getSnapshot().workspacePlugins[0]?.declared_capabilities, [
    "workspace_read_text",
  ]);

  // 3. R4 + R5: `graduateSurfaceToWorkspace` sends `expected_revision` and `overwrite: false` by default,
  //    surfacing `conflict_exists` before an explicit second `overwrite: true` confirmation!
  await controller.selectSession("sess_a1");
  const firstGrad = await controller.graduateSurfaceToWorkspace("Agent-Card.1", 7);
  assert.deepEqual(firstGrad, { status: "conflict_exists", pluginId: "agent-card.1" });
  const gradCalls = calls.filter(
    c => c.path === `/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/graduate/1/mutation`,
  );
  assert.equal(gradCalls.length, 1);
  assert.equal(gradCalls[0].req.expected_revision, 7);
  assert.equal(gradCalls[0].req.overwrite, false);

  const confirmedGrad = await controller.graduateSurfaceToWorkspace("Agent-Card.1", 7, firstGrad.pluginId);
  assert.deepEqual(confirmedGrad, { status: "graduated", pluginId: "agent-card.1" });
  assert.equal(
    calls.filter(
      c => c.path === `/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/graduate/1/mutation`,
    ).at(-1).req.overwrite,
    true,
  );

  // 4. R20: `forgetWorkspacePlugin` sends `remove: true` so stale tombstones can be purged!
  const forgot = await controller.forgetWorkspacePlugin("stale_deleted");
  assert.equal(forgot, true);
  const forgetCall = calls.findLast(
    c => c.path === `/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/set-approval/1/mutation`,
  );
  assert.deepEqual(forgetCall.req, {
    workspace_id: wsA,
    plugin_id: "stale_deleted",
    enabled: false,
    remove: true,
  });

  // 5. R7: Selecting a recent session belonging to Workspace B switches `activeWorkspaceId` to `wsB`,
  //    retires Workspace A's mounted plugins, and rejects cross-workspace `readWorkspaceText`!
  await controller.selectSession("sess_b1");
  await new Promise(r => setTimeout(r, 15));
  assert.equal(controller.store.getSnapshot().activeWorkspaceId, wsB);
  assert.equal(controller.store.getSnapshot().mountedWorkspacePlugins.length, 0);

  await assert.rejects(
    () => controller.readWorkspaceText("README.md", wsA),
    /workspace_mismatch/,
  );
  const validRead = await controller.readWorkspaceText("README.md", wsB);
  assert.equal(validRead.text, "hello\n");
  const readWire = calls.findLast(
    c => c.path === `/api/v2/${SESSION_SURFACES_API}/session-surfaces/read-workspace-text/1/read`,
  );
  assert.equal(readWire.req.expected_workspace_id, wsB);
  assert.equal(readWire.signal.aborted, false);
  await assert.rejects(() => controller.readWorkspaceText("notes.txt", ""), /workspace_mismatch/);
  assert.equal(calls.at(-1), readWire);

  // 6. R42: Out-of-order slow Workspace A scan cannot clobber Workspace B or newer Workspace A scan!
  controller.selectWorkspace(wsA, "blank");
  assert.equal(readWire.signal.aborted, true);
  let resolveStaleA;
  slowFirstScanAResolver = new Promise(r => {
    resolveStaleA = r;
  });
  const stalePromise = controller.refreshWorkspacePlugins(wsA);
  slowFirstScanAResolver = null;
  controller.selectWorkspace(wsB);
  resolveStaleA({
    workspace_id: wsA,
    supported_location: true,
    plugins: [makeApprovedPlugin(99)],
  });
  await stalePromise;
  assert.equal(controller.store.getSnapshot().activeWorkspaceId, wsB);
  assert.equal(controller.store.getSnapshot().mountedWorkspacePlugins.length, 0);

  controller.dispose();
});
