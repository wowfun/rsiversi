import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import test from "node:test";
import { DESKTOP_BRIDGE_PROTOCOL, DesktopBridgeClient } from "../src/kernel/desktop-bridge.ts";
import {
  MuxCallError,
  MuxClient,
  MuxFrameKind,
  decodeMuxFrame,
  randomHex,
  sha256Hex,
} from "../src/kernel/mux-client.ts";
import { GovernedModuleLoader } from "../src/kernel/module-loader.ts";
import { SlotRegistry } from "../src/kernel/slots.ts";
import { FILES_API } from "../src/kernel/wire-contracts.ts";
import {
  MAXIMUM_BROWSER_EXPORT_BYTES,
  SESSION_API,
  WorkbenchController,
} from "../src/models/session-store.ts";
import { observeSession } from "../src/models/session-observations.ts";
import {
  discoverModels, readProviderQuota, removeProviderDeployment, saveCredential, saveProviderDeployment, unsetCredential,
} from "../src/models/provider-actions.ts";
import {
  CONFIG_API,
  SetupController,
} from "../src/models/setup-store.ts";

test("permission edits share the model revision, reconcile conflicts and lost replies once, and distinguish refusal", async () => {
  const model = {deployment:"alpha", model:"chat"};
  const full = {preset:"danger-full-access", sandbox:"danger-full-access", approval:"never"};
  for (const [code, outcome, key, expectedReads] of [
    ["ok", "confirmed", "saved", 1],
    ["conflict", "failed", "changed", 2],
    ["outcome_unknown", "unknown", "unconfirmed", 2],
    ["read_only", "failed", "unavailable", 1],
  ]) {
    let reads = 0;
    const writes = [];
    const snapshot = revision => ({
      scope_id:"user", revision, value:{
        default_model:model, default_reasoning_effort:"high", sandbox:"workspace-write",
        permission_default: revision === 1 ? null : code === "conflict"
          ? {preset:"read-only", sandbox:"read-only", approval:"ask"} : full,
      },
    });
    const setup = new SetupController({async call(path, input) {
      if (path.endsWith("/settings/read/1/read")) return snapshot(++reads);
      writes.push(input);
      if (code === "ok") return snapshot(2);
      throw new MuxCallError(code === "outcome_unknown" ? code : "domain", "unavailable", {code});
    }});
    await setup.refreshAgentDefaults();
    const receipt = await setup.setDefaultPermission("danger-full-access");
    assert.deepEqual(receipt, {operation:"default-permission", outcome, message:["settings.permission." + key]});
    assert.deepEqual(writes, [{namespace:"rsi.agent", expected:{scope_id:"user", revision:1}, fields:{permission_default:full}}]);
    assert.equal(reads, expectedReads);
    const state = setup.store.getSnapshot();
    assert.equal(state.defaultPermission, code === "read_only" ? "workspace-write"
      : code === "conflict" ? "read-only" : "danger-full-access");
    assert.deepEqual(state.defaultModel, model);
    assert.equal(state.defaultReasoningEffort, "high");
    assert.equal(state.busyOperation, null);
  }
});

test("Auto warnings are per preset and per Host, while disabling the plugin narrows the next draft", async () => {
  let read;
  const writes = [];
  let revision = 0;
  let stops = 0;
  const setup = new SetupController({
    subscribe(path, request, handlers) {
      assert(path.endsWith("/settings/observe/1/stream"));
      assert.equal(request.namespace,"rsi.auto-review");
      read = enabled => handlers.onItem({scope_id:"switch", revision:1,value:{enabled,safe_calls:true}});
      return () => stops++;
    },
    async call(path, input) {
      assert.equal(input.namespace,"rsi.agent");
      if (path.endsWith("/settings/read/1/read")) {
        return {scope_id:"first",revision,value:{sandbox:"read-only",skip_confirmations:["danger-full-access"]}};
      }
      writes.push(input);
      return {scope_id:"first",revision:++revision,value:input.fields};
    },
  });
  await setup.refreshAgentDefaults();
  assert.equal(read,undefined);
  const saved = await setup.setDefaultPermission("auto", true);
  assert.equal(saved.outcome,"confirmed");
  read(true);
  assert.equal(setup.effectivePermission,"auto");
  read(false);
  assert.equal(setup.effectivePermission,"workspace-write");
  read(true);
  await setup.skipConfirmation("auto");
  assert.deepEqual(writes,[{namespace:"rsi.agent", expected:{scope_id:"first",revision:0},
    fields:{permission_default:{preset:"auto",sandbox:"danger-full-access",approval:"ask"},
      skip_confirmations:["danger-full-access","auto"]}}]);
  setup.disconnect();
  assert.equal(stops,1);
  assert.equal(setup.effectivePermission,null);
  assert.deepEqual(setup.store.getSnapshot().skipConfirmations,[]);
  assert.equal(setup.autoReview.getSnapshot(),null);
});

test("clearing a conversation default resets its model and effort once at the same revision", async () => {
  for (const outcome of ["confirmed", "conflict", "outcome_unknown"]) {
    const winner = {deployment:"other",model:"new"};
    const initial = {deployment:"missing",model:"old"};
    const writes = [];
    let reads = 0;
    const setup = new SetupController({async call(path, req) {
      if (path.includes("settings/read")) {
        return {scope_id:"agent",revision:++reads,value:{
          default_model:reads === 1 ? initial : winner, default_reasoning_effort:"high",
        }};
      }
      writes.push([path.split("/settings/")[1],req]);
      if (outcome === "confirmed") return {scope_id:"agent",revision:2,value:{}};
      throw new MuxCallError(outcome === "conflict" ? "domain" : outcome,"refused",{code:outcome});
    }});
    await setup.refreshAgentDefaults();
    assert.equal(await setup.setDefaultConversationModel(null,null),outcome === "confirmed");
    assert.deepEqual(writes,[["reset_fields/1/mutation",{
      namespace:"rsi.agent",expected:{scope_id:"agent",revision:1},
      fields:["default_model","default_reasoning_effort"],
    }]]);
    const state = setup.store.getSnapshot();
    assert.deepEqual(state.defaultModel,outcome === "confirmed" ? null : winner);
    assert.equal(state.defaultReasoningEffort,outcome === "confirmed" ? null : "high");
    if (outcome === "conflict") assert.deepEqual(state.receipts[0].message,["settings.models.defaultChanged"]);
    assert.equal(state.receipts[0].outcome,
      outcome === "confirmed" ? "confirmed" : outcome === "conflict" ? "failed" : "unknown");
  }
});

test("an unmatched settings receipt cannot confirm a reset or overwrite the new registration", async () => {
  const response = {scope_id:"agent",revision:2,value:{}};
  for (const receipt of [
    null,
    {...response,scope_id:"other"},
    {...response,revision:1},
    {...response,revision:3},
    {...response,value:null},
    {...response,value:[]},
  ]) {
    let reads = 0, writes = 0;
    const selected = {deployment:"other",model:"new"};
    const setup = new SetupController({async call(path) {
      if (path.includes("settings/read")) {
        reads++;
        return {scope_id:reads === 1 ? "agent" : "fresh",revision:1,value:{default_model:selected}};
      }
      writes++;
      return receipt;
    }});
    await setup.refreshAgentDefaults();
    assert.equal(await setup.setDefaultConversationModel(null,null),false);
    const state = setup.store.getSnapshot();
    assert.equal(state.receipts[0].outcome,"unknown");
    assert.equal(writes,1);
    assert.equal(reads,2);
    assert.deepEqual(state.agentSettingsVersion,{scope_id:"fresh",revision:1});
    assert.deepEqual(state.defaultModel,selected);
  }
});

test("late reads and confirmed resets cannot roll back a newer agent settings registration", async () => {
  const initial = {scope_id:"old",revision:3,value:{default_model:{deployment:"old",model:"start"}}};
  const winner = {scope_id:"current",revision:0,value:{
    default_model:{deployment:"new",model:"winner"},default_reasoning_effort:"low",
  }};
  for (const action of ["read","reset"]) {
    const held = Promise.withResolvers();
    const replies = [initial,held.promise,winner];
    const setup = new SetupController({async call(){return replies.shift();}});
    await setup.refreshAgentDefaults();
    const late = action === "read" ? setup.refreshAgentDefaults() : setup.setDefaultConversationModel(null,null);
    await setup.refreshAgentDefaults();
    held.resolve({scope_id:"old",revision:4,value:{}});
    const saved = await late;
    if (action === "reset") assert.equal(saved,true);
    const state = setup.store.getSnapshot();
    assert.deepEqual(state.agentSettingsVersion,{scope_id:"current",revision:0},action);
    assert.deepEqual(state.defaultModel,winner.value.default_model,action);
    assert.equal(state.defaultReasoningEffort,"low",action);
  }
});

test("superseded Models reads cannot replace access, providers or diagnostics", async () => {
  for (const stage of ["access", "providers", "failure", "edit"]) {
    const started = Promise.withResolvers();
    const held = Promise.withResolvers();
    const deployment = {provider:"openai",config:{deployment:"lab"}};
    const current = {desired_revision:"2", applied_revision:"2", deployments:[deployment], applying:false, diagnostic:null};
    const previous = {...current,desired_revision:"1",applied_revision:"1"};
    let first = true;
    const setup = new SetupController({async call(path, _req, signal) {
      if (path.includes("models/list")) return {models:[],has_more:false};
      if (path.includes("settings/read")) return null;
      if (path.includes("providers/replace")) return current;
      if (path.includes("provider-credentials/status")) return null;
      const access = path.includes("configuration/status");
      if (first && (stage === "access") === access) {
        first = false;
        started.resolve(signal);
        return held.promise;
      }
      return access ? {allowed:true} : current;
    }});
    if (stage === "edit") setup.store.setState(s => ({...s, providersSnapshot:previous, allowed:true}));
    const pending = setup.refreshProviderSettings();
    const signal = await started.promise;
    await setup.refreshModelChoices();
    assert.equal(signal.aborted, false, 'startup must not interrupt an open Models page');
    if (stage === "edit") assert.equal(await saveProviderDeployment(setup, deployment,"1","lab"),current);
    else await setup.refreshProviderSettings();
    if (stage === "failure") held.reject(new MuxCallError("api","old failure",{code:"unauthorized"}));
    else held.resolve(stage === "access" ? {allowed:false} : previous);
    await pending;
    const state = setup.store.getSnapshot();
    assert.equal(state.allowed, true, stage);
    assert.equal(state.providersSnapshot, current, stage);
    assert.equal(state.lastDiagnostic, null, stage);
    assert.equal(state.loading, false, stage);
    assert.ok(signal?.aborted, stage);
  }
});

test("a current provider refusal retires the grant without issuing a conflict read", async () => {
  const entry = {provider:"deepseek",config:{deployment:"lab"}};
  for (const denied of [
    new MuxCallError("unauthorized","HTTP 401"),
    new MuxCallError("api","refused",{code:"unauthorized"}),
  ]) {
    let reads = 0;
    const prior = {desired_revision:"1",deployments:[entry]};
    const access = Promise.withResolvers();
    const setup = new SetupController({async call(path) {
      if (path.includes("configuration/status")) return access.promise;
      if (path.includes("models/list")) return {models:[],has_more:false};
      if (path.includes("settings/read")) return null;
      if (path.includes("providers/read")) {reads++; return prior;}
      throw denied;
    }});
    setup.store.setState(s => ({...s,allowed:true,providersSnapshot:prior}));
    const refresh = setup.refreshProviderSettings();
    assert.equal(await saveProviderDeployment(setup, entry,"1","lab"),null);
    access.resolve({allowed:true});
    await refresh;
    assert.equal(reads,1);
    const state = setup.store.getSnapshot();
    assert.equal(state.allowed,false);
    assert.equal(state.loading,false);
    assert.equal(state.providersSnapshot,null);
    assert.equal(state.receipts[0].outcome,"failed");
  }
});

test("loss of configuration access clears provider details even when an admitted save replies later", async () => {
  const entry = {provider:"deepseek",config:{deployment:"lab",endpoint:"https://private.invalid"}};
  const current = {desired_revision:"1",applied_revision:"1",deployments:[entry],applying:false,diagnostic:null};
  const saved = {...current,desired_revision:"2",applied_revision:"2"};
  for (const action of ["startup", "save", "key", "remove"]) {
    const wait = Promise.withResolvers();
    let allowed = true;
    const setup = new SetupController({async call(path) {
      if (path.includes("configuration/status")) return {allowed};
      if (path.includes("providers/read")) return current;
      if (path.includes("models/list")) return {models:[],has_more:false};
      if (path.includes("settings/read")) return null;
      if (path.includes("provider-credentials/status")) return [{availability:{kind:"configured",source:{kind:"file"}},editable:true}];
      if (path.endsWith("/mutation")) {
        await wait.promise;
        if (path.includes("providers/replace")) return saved;
        if (path.includes("providers/remove")) return {snapshot:{...saved,deployments:[]},credential:"removed"};
        return {operation:"set"};
      }
      throw Error(path);
    }});
    await setup.refreshProviderSettings();
    const pending = action === "save" ? saveProviderDeployment(setup, entry,"1","lab")
      : action === "key" ? saveCredential(setup, "deepseek","default","fixture")
      : action === "remove" ? removeProviderDeployment(setup, entry,"1",true) : null;
    allowed = false;
    if (pending) await setup.refreshProviderSettings();
    else await setup.refreshModelChoices();
    wait.resolve();
    await pending;
    const state = setup.store.getSnapshot();
    assert.equal(state.allowed,false,action);
    assert.equal(state.providersSnapshot,null,action);
    assert.deepEqual(state.credentialByKey,{},action);
    if (pending) assert.equal(state.receipts[0].outcome,"confirmed");
  }
});

test("Models can load provider details while the public catalog is delayed", async () => {
  for (const stage of ["catalog","defaults","access","directory"]) {
    const hold = Promise.withResolvers();
    let calls = 0;
    const page = {desired_revision:"1",applied_revision:"1",deployments:[],applying:false,diagnostic:null};
    const setup = new SetupController({async call(path) {
      if (path.includes("configuration/status")) return stage === "access" ? hold.promise : {allowed:true};
      if (path.includes("models/list")) return stage === "catalog" ? hold.promise : {models:[],has_more:false};
      if (path.includes("settings/read")) return stage === "defaults" ? hold.promise : null;
      if (path.includes("providers/read")) return stage === "directory" ? hold.promise : page;
      if (path.includes("provider-credentials/status")) {
        calls++;
        return [{availability:{kind:"missing"},editable:true}];
      }
      throw Error(path);
    }});
    setup.store.setState(s => ({...s,allowed:true}));
    const reading = setup.refreshProviderSettings();
    await new Promise(resolve => setImmediate(resolve));
    const current = setup.store.getSnapshot();
    const admitted = stage === "catalog" || stage === "defaults";
    assert.equal(calls,admitted ? 1 : 0,stage);
    assert.equal(current.providersSnapshot,stage === "catalog" ? page : null,stage);
    hold.reject(Error(stage + " unavailable"));
    await reading;
    const settled = setup.store.getSnapshot();
    assert.equal(settled.loading,false,stage);
    assert.equal(settled.allowed,stage !== "access",stage);
    assert.equal(settled.providersSnapshot,admitted ? page : null,stage);
    assert.equal(calls,admitted ? 1 : 0,stage);
  }
});

test("Models uses one ordered status read for distinct credential addresses and keeps the list on status failure", async () => {
  const slots = Array.from({length:64}, (_,i) => ({provider:"openai", slot:"slot-" + i}));
  const calls = [];
  let entries = slots, fail = false;
  const setup = new SetupController({async call(path, req) {
    if (path.includes("configuration/status")) return {allowed:true};
    if (path.includes("models/list")) return {models:[],has_more:false};
    if (path.includes("settings/read")) return null;
    if (path.includes("providers/read")) return {
      desired_revision:"1", applied_revision:"1", applying:false, diagnostic:null,
      deployments:entries.map(({provider,slot},i) => ({provider,config:{deployment:"d"+i,credential:{slot}}})),
    };
    if (path.includes("provider-credentials/status")) {
      calls.push(req);
      if (fail) throw Error("unavailable");
      return req.map((_,i) => ({editable:true, availability:i === 63
        ? {kind:"configured",source:{kind:"file"}} : {kind:"missing"}}));
    }
    throw Error(path);
  }});
  await setup.refreshProviderSettings();
  assert.deepEqual(calls,[slots]);
  assert.equal(setup.store.getSnapshot().credentialByKey["openai:slot-63"].availability.kind,"configured");
  const other = {provider:"deepseek",slot:"slot-0"};
  entries = [slots[0], other, slots[0]];
  fail = true;
  await setup.refreshProviderSettings();
  assert.deepEqual(calls[1], [slots[0], other]);
  assert.equal(setup.store.getSnapshot().providersSnapshot.deployments.length,3);
  assert.deepEqual(setup.store.getSnapshot().credentialByKey,{
    "openai:slot-0":undefined, "deepseek:slot-0":undefined,
  });
  entries = [];
  await setup.refreshProviderSettings();
  assert.deepEqual(calls[2], [{provider:"deepseek",slot:"default"}]);
});

test("an unusable key status neither enables cleanup nor displaces another slot", async () => {
  const good = {availability:{kind:"configured",source:{kind:"file"}},editable:true};
  const entries = ["bad","good"].map(slot => ({provider:"openai",config:{deployment:slot,credential:{slot}}}));
  let status;
  const setup = new SetupController({async call(path, req) {
    if (path.includes("configuration/status")) return {allowed:true};
    if (path.includes("models/list")) return {models:[],has_more:false};
    if (path.includes("settings/read")) return null;
    if (path.includes("providers/read")) return {desired_revision:"1",applied_revision:"1",deployments:entries,applying:false,diagnostic:null};
    if (path.includes("provider-credentials/status")) return req.map(({slot}) => slot === "bad" ? status : good);
    throw Error(path);
  }});
  const signal = new AbortController().signal;
  for (status of [
    null, {}, {availability:good.availability}, {editable:true,availability:{kind:"configured"}},
    {editable:true,availability:{kind:"unavailable"}},
    {editable:true,availability:{kind:"configured",source:{kind:"external"}}},
    {editable:false,availability:{kind:"configured",source:{kind:"environment",variable:"1invalid"}}},
  ]) {
    await setup.refreshProviderSettings();
    const {credentialByKey,providersSnapshot} = setup.store.getSnapshot();
    assert.deepEqual(credentialByKey,{"openai:bad":undefined,"openai:good":good});
    assert.equal(providersSnapshot.deployments,entries);
    assert.equal(await setup.readCredentialStatus("openai","bad",signal),undefined);
  }
});

test("a confirmed credential edit wins over an older badge read and a malformed removal stays unknown", async () => {
  const pending = Promise.withResolvers(), entered = Promise.withResolvers();
  let checks = 0;
  const setup = new SetupController({async call(path) {
    if (path.includes("configuration/status")) return {allowed:true};
    if (path.includes("models/list")) return {models:[],has_more:false};
    if (path.includes("settings/read")) return null;
    if (path.includes("providers/read")) return {desired_revision:"1",applied_revision:"1",deployments:[],applying:false,diagnostic:null};
    if (path.includes("provider-credentials/status")) {
      if (++checks === 1) {entered.resolve();return pending.promise;}
      return [{availability:{kind:"configured",source:{kind:"file"}},editable:true}];
    }
    if (path.includes("provider-credentials/set")) return {operation:"set",removed:null};
    if (path.includes("provider-credentials/unset")) return {operation:"unset"};
    throw Error(path);
  }});
  const page = setup.refreshProviderSettings();
  await entered.promise;
  assert.equal(await saveCredential(setup, "deepseek","default","fixture"),true);
  pending.resolve([{availability:{kind:"missing"},editable:true}]);
  await page;
  const state = setup.store.getSnapshot();
  assert.equal(state.credentialByKey["deepseek:default"].availability.kind,"configured");
  assert.equal(state.loading,false);
  assert.equal(await unsetCredential(setup, "deepseek","default"),false);
  assert.equal(setup.store.getSnapshot().receipts[0].outcome,"unknown");
  assert.equal(checks,2);
});

test("removing a key that is already absent reports no deletion", async () => {
  const setup = new SetupController({async call(path) {
    if (path.includes("provider-credentials/unset")) return {operation:"unset",removed:false};
    if (path.includes("provider-credentials/status")) return [{availability:{kind:"missing"},editable:true}];
    throw Error(path);
  }});
  assert.equal(await unsetCredential(setup, "openai","work"),true);
  assert.deepEqual(setup.store.getSnapshot().receipts[0].message,
    ["settings.models.keyAbsent", {slot:"openai/work"}]);
});

test("provider discovery admits one complete listing with distinct IDs and usable metadata", async () => {
  const request = {provider:"gemini",endpoint:"https://example.invalid",slot:"lab"};
  const signal = new AbortController().signal;
  const list = (models, echo = request) => discoverModels(
    new SetupController({async call() { return {request:echo,models}; }}), request, "", signal,
  );
  const candidates = Array.from({length:4096},(_,i) => ({id:String(i)}));
  candidates[0] = {id:"__proto__",name:"全".repeat(85),context_window_tokens:0xffff_ffff,max_output_tokens:0xffff_ffff};
  candidates[1] = {id:"m".repeat(255),name:null,context_window_tokens:null,max_output_tokens:null};
  assert.deepEqual(await list(candidates),candidates);
  assert.deepEqual(await list([]),[]);
  await assert.rejects(list(candidates,{...request,slot:"other"}));
  const bare = {id:"bare"};
  for (const models of [
    null, {}, [null], [...candidates,bare], [bare,bare], [{id:"bad id"}], [{id:"x",name:1}],
    [{id:"x",name:"全".repeat(86)}], [{id:"x",name:"bad\tname"}], [{id:"x",max_output_tokens:0}],
    [{id:"x",context_window_tokens:1.5}], [{id:"x",max_output_tokens:2**32}],
    [bare,{id:"x",context_window_tokens:1,max_output_tokens:2}],
  ]) await assert.rejects(list(models));
});

test("provider quota preserves signed decimals and requires an explicit sufficiency decision", async () => {
  const read = value => readProviderQuota(new SetupController({async call() { return value; }}),
    "lab", "3", new AbortController().signal);
  const balance = {unit:"CNY",remaining:"-0.0100"};
  const snapshot = {status:"available",sufficient:false,balances:[balance,{unit:"USD",remaining:"0"}]};
  assert.deepEqual(await read(snapshot), snapshot);
  for (const status of ["unavailable","unsupported","expired"]) assert.deepEqual(await read({status}),{status});
  for (const patch of [
    {status:"unknown"}, {sufficient:"false"}, {balances:[]}, {balances:[null]},
    {balances:[balance,{unit:"",remaining:"5"}]}, {balances:[{unit:"USD",remaining:0}]},
    {balances:[{unit:"USD",remaining:"1e4"}]},
  ]) assert.deepEqual(await read({...snapshot,...patch}),{status:"unavailable"});
});

test("invalid provider lists leave the previous page and credential addresses intact", async () => {
  const entry = {provider:"openai", config:{deployment:"lab"}};
  const current = {desired_revision:"1",applied_revision:"1",deployments:[entry],applying:false,diagnostic:null};
  let page = current;
  let checks = 0;
  const setup = new SetupController({async call(path) {
    if (path.includes("configuration/status")) return {allowed:true};
    if (path.includes("models/list")) return {models:[],has_more:false};
    if (path.includes("settings/read")) return null;
    if (path.includes("providers/read")) return page;
    if (path.includes("provider-credentials/status")) {
      checks++;
      return [{availability:{kind:"missing"},editable:true}];
    }
    throw Error(path);
  }});
  await setup.refreshProviderSettings();
  const badges = setup.store.getSnapshot().credentialByKey;
  for (const patch of [
    {deployments:[null]}, {deployments:[entry,entry]}, {deployments:[{...entry,provider:"other"}]},
    {deployments:[{...entry,config:{deployment:"a".repeat(249)}}]},
    {deployments:Array.from({length:65},(_,i)=>({...entry,config:{deployment:"d"+i}}))},
    {desired_revision:"01"}, {desired_revision:"18446744073709551616"}, {applied_revision:"2"},
    {applying:null}, {diagnostic:"中".repeat(1366)},
  ]) {
    page = {...current,...patch};
    await setup.refreshProviderSettings();
    const state = setup.store.getSnapshot();
    assert.equal(state.providersSnapshot,current);
    assert.equal(state.credentialByKey,badges);
    assert(state.lastDiagnostic);
  }
  assert.equal(checks,1);
});

test("provider replacement confirms the exact next revision and all definitions regardless of object key order", async () => {
  const credential = {owner:"rsi.ai.provider.openai",slot:"lab"};
  const choices = {["__proto__"]:{supported:["off","high"]}};
  const entry = {provider:"openai",config:{deployment:"lab",credential,reasoning_efforts:choices}};
  const echoed = {config:{reasoning_efforts:choices,credential,deployment:"lab"},provider:"openai"};
  const prior = {desired_revision:"9007199254740993",applied_revision:"9007199254740993",
    deployments:[],applying:false,diagnostic:null};
  const saved = {...prior,desired_revision:"9007199254740994",deployments:[echoed],applying:true};
  let reply;
  const calls = [];
  const setup = new SetupController({async call(path) {
    calls.push(path);
    return reply;
  }});
  setup.store.setState(s=>({...s,allowed:true,providersSnapshot:prior}));
  const save = () => saveProviderDeployment(setup, entry, prior.desired_revision, null);
  for (const patch of [
    {desired_revision:prior.desired_revision}, {applied_revision:"9007199254740995"}, {deployments:[]},
    {deployments:[{...entry,config:{...entry.config,credential:{...credential,slot:"other"}}}]},
    {deployments:[{...entry,config:{...entry.config,reasoning_efforts:{["__proto__"]:{supported:["high","off"]}}}}]},
  ]) {
    reply = {...saved,...patch};
    assert.equal(await save(),null);
    assert.equal(setup.store.getSnapshot().providersSnapshot,prior);
    assert.equal(setup.store.getSnapshot().receipts[0].outcome,"unknown");
    assert.deepEqual(calls.splice(0),[`/api/v2/${CONFIG_API}/providers/replace/1/mutation`]);
  }
  reply = structuredClone(saved);
  assert.equal(await save(),reply);
  assert.equal(setup.store.getSnapshot().receipts[0].outcome,"confirmed");
});

test("provider removal submits one revision-bound intent and reports key failures separately", async () => {
  const entry = {provider:"deepseek", config:{deployment:"lab",credential:{slot:"shared"}}};
  const revision = "9007199254740993";
  const snapshot = {
    desired_revision:"9007199254740994", applied_revision:"9007199254740994",
    deployments:[], applying:false, diagnostic:null,
  };
  for (const [credential, outcome, key] of [
    ["kept","confirmed","keyKept"], ["removed","confirmed","keyRemoved"],
    ["absent","confirmed","keyAbsent"], ["failed","failed","keyRemovalFailed"],
    ["unknown","unknown","removalUnconfirmed"], ["invalid","unknown","removalUnconfirmed"],
  ]) {
    const mutations = [];
    let badgeReads = 0;
    const setup = new SetupController({async call(path, input) {
      if (path.endsWith("/mutation")) mutations.push([path,input]);
      if (path.includes("providers/remove")) return {snapshot, credential};
      if (path.includes("models/list")) return {models:[],has_more:false};
      if (path.includes("provider-credentials/status")) {
        badgeReads++;
        return [{availability:{kind:"missing"},editable:true}];
      }
      throw Error(path);
    }});
    const badge = {availability:{kind:"configured",source:{kind:"file"}},editable:true};
    setup.store.setState(s => ({...s,allowed:true,credentialByKey:{"deepseek:shared":badge,"deepseek:other":badge}}));
    assert.equal(await removeProviderDeployment(setup, entry, revision, true),true);
    assert.deepEqual(mutations, [[`/api/v2/${CONFIG_API}/providers/remove/1/mutation`,
      {expected_revision:revision,deployment:"lab",remove_credential:true}]]);
    const state = setup.store.getSnapshot();
    assert.equal(state.providersSnapshot,snapshot);
    assert.equal(badgeReads,0);
    assert.equal(Object.hasOwn(state.credentialByKey,"deepseek:shared"), credential === "kept");
    assert.equal(state.credentialByKey["deepseek:other"],badge);
    const [cleanup, removal] = state.receipts;
    assert.equal(removal.message[0], "settings.models.routeRemoved");
    assert.equal(cleanup.message[0], "settings.models." + key);
    assert.deepEqual(cleanup.message[1],{slot:"deepseek/shared"});
    assert.equal(cleanup.outcome,outcome);
  }
});

test("a lost provider removal reply leaves both requested outcomes uncertain without replay", async () => {
  let calls = 0;
  const setup = new SetupController({async call() {
    calls++;
    throw new MuxCallError("outcome_unknown", "lost");
  }});
  const entry = {provider:"deepseek",config:{deployment:"lab",credential:{slot:"personal"}}};
  const previous = {desired_revision:"1",deployments:[entry]};
  setup.store.setState(s => ({...s,allowed:true,providersSnapshot:previous}));
  assert.equal(await removeProviderDeployment(setup, entry,"1",true),false);
  const state = setup.store.getSnapshot();
  assert.equal(calls,1);
  assert.equal(state.providersSnapshot,previous);
  assert.deepEqual(state.receipts.map(item=>[item.operation,item.outcome]),[
    ["providers-remove","unknown"],["credential-unset","unknown"],
  ]);
  assert.deepEqual(state.receipts[1].message[1],{slot:"deepseek/personal"});
});

test("provider removal never claims a stale receipt or applies an incomplete change", async () => {
  const entry = {provider:"deepseek", config:{deployment:"lab"}};
  const previous = {desired_revision:"1",applied_revision:"1",deployments:[entry],applying:false,diagnostic:null};
  let snapshot = previous;
  const setup = new SetupController({async call(path) {
    if (path.includes("providers/remove")) return {snapshot,credential:"kept"};
    if (path.includes("models/list")) return {models:[],has_more:false};
    throw Error(path);
  }});
  setup.store.setState(s => ({...s,allowed:true,providersSnapshot:previous}));
  assert.equal(await removeProviderDeployment(setup, entry,"1",false),false);
  assert.equal(setup.store.getSnapshot().receipts[0].outcome,"unknown");
  snapshot = {...previous,desired_revision:"2",deployments:[],diagnostic:"rolled back"};
  assert.equal(await removeProviderDeployment(setup, entry,"1",false),true);
  assert.equal(setup.store.getSnapshot().receipts[0].message[0],"settings.models.routeRemovalSaved");
});

test("an unavailable catalog does not indicate first setup", async () => {
  let offline = true;
  const setup = new SetupController({async call(path) {
    if (path.includes("configuration/status")) return {allowed:true};
    if (path.includes("settings/read")) return {scope_id:"test",revision:0,value:{}};
    if (offline) throw Error("unavailable");
    return {models:[],has_more:false};
  }});
  await setup.refreshModelChoices();
  assert.equal(setup.store.getSnapshot().allowed, true);
  assert.equal(setup.store.getSnapshot().catalogLoaded, false);
  offline = false;
  await setup.refreshModelChoices();
  assert.equal(setup.store.getSnapshot().catalogLoaded, true);
  assert.deepEqual(setup.store.getSnapshot().configuredModels, []);
});

test("model choices follow the last catalog page and obsolete reads cannot replace newer choices", async () => {
  const models = Array.from({length:4097}, (_,i) => ({deployment:"lab",model:String(i).padStart(4,"0")}));
  const held = Promise.withResolvers();
  let calls = 0;
  const setup = new SetupController({async call(_path, {after,limit}) {
    if (++calls === 1) return held.promise;
    const start = after ? Number(after.model) + 1 : 0;
    return {models:models.slice(start,start+limit),has_more:start+limit < models.length};
  }});
  const older = setup.refreshConfiguredModels();
  await setup.refreshConfiguredModels();
  assert.deepEqual(setup.store.getSnapshot().configuredModels,models);
  held.resolve({models:[],has_more:false});
  await older;
  assert.deepEqual(setup.store.getSnapshot().configuredModels,models);
  assert.equal(calls,18);
});

test("an invalid catalog page cannot replace earlier choices or relabel a route on another page", async () => {
  const models = Array.from({length:256}, (_, i) => ({deployment:"lab", model:String(i).padStart(3,"0")}));
  const first = {models, has_more:true};
  const route = {deployment:"lab/vendor", model:"chat"};
  const last = {models:[route], has_more:false};
  const label = "龙".repeat(85) + "!";
  let pages = [{...last, display_names:{"lab/vendor":{chat:label}}}];
  const setup = new SetupController({async call() { return pages.shift(); }});
  await setup.refreshConfiguredModels();
  const previous = setup.store.getSnapshot();
  assert.equal(previous.modelDisplayNames["lab/vendor / chat"],label);
  for (const invalid of [
    [first, {...last, models:[models.at(-1)]}],
    [first, {...last, display_names:{lab:{"000":"Wrong page"}}}],
    [{...last, models:[route, models[0]]}],
    [{...last, models:[route, route]}],
    [{...last, models:[{deployment:"lab", model:"vendor / chat"}]}],
    [{...last, models:[{deployment:"lab", model:"m".repeat(256)}]}],
    [{...last, display_names:{"lab/vendor":{}}}],
    [{...last, display_names:{"lab/vendor":{chat:label+"!"}}}],
    [{...last, display_names:{"lab/vendor":{chat:"Bad\nlabel"}}}],
  ]) {
    pages = invalid;
    await assert.rejects(setup.refreshConfiguredModels(), /catalog/);
    const current = setup.store.getSnapshot();
    assert.equal(current.configuredModels,previous.configuredModels);
    assert.equal(current.modelDisplayNames,previous.modelDisplayNames);
  }
  pages = [{model:route, profile:{context_window_tokens:8192}, display_name:"Bad\nlabel"}];
  await setup.describeModel(route);
  assert.equal(setup.store.getSnapshot().modelDisplayNames,previous.modelDisplayNames);
});

test("a description from an old catalog cannot publish or retire the new request for the same route", async () => {
  const route = {deployment:"lab",model:"chat"};
  const pending = [];
  const setup = new SetupController({async call(path) {
    if (path.includes("models/list")) return {models:[route],has_more:false};
    const request = Promise.withResolvers();
    pending.push(request);
    return request.promise;
  }});
  const older = setup.describeModel(route);
  await setup.refreshConfiguredModels();
  const newer = setup.describeModel(route);
  pending[0].resolve({model:route,profile:{context_window_tokens:8192}});
  assert.equal(await older,null);
  assert.equal(setup.cachedDescription("lab / chat"),undefined);
  const joined = setup.describeModel(route);
  assert.equal(pending.length,2);
  const current = {model:route,profile:{context_window_tokens:65536}};
  pending[1].resolve(current);
  assert.equal(await newer,current);
  assert.equal(await joined,current);
  assert.equal(await setup.describeModel(route),current);
  assert.equal(pending.length,2);
});

test("a confirmed model edit publishes the Host snapshot and falls back to the receipt on read failure", async () => {
  const selected = {model:{deployment:"lab",model:"selected"},reasoning_effort:null};
  const newer = {model:{deployment:"lab",model:"peer"},reasoning_effort:null};
  const revision = {kind:"durable",control_seq:5};
  for (const available of [true, false]) {
    let edited = false;
    const controller = new WorkbenchController({onStatusChange() {}, async call(path) {
      if (path.includes("select-model")) { edited = true; return {}; }
      if (edited && !available) throw Error("unavailable");
      return {body:{revision,current_model:{selection:newer,availability:{status:"unavailable",reason:"offline"}}}};
    }});
    controller.store.setState(s => ({...s,activeSessionId:"s",historyLoaded:true}));
    await controller.refreshSessionModelAndRevision("s");
    const visible = [];
    controller.store.subscribe(() => visible.push(controller.store.getSnapshot().sessionModelSelection));
    assert.equal(await controller.selectSessionModel(selected), true);
    assert.deepEqual(visible, [available ? newer : selected]);
  }
});

test("Session and catalog model descriptions share one finite cache", async () => {
  const description = index => ({model:{deployment:"lab",model:String(index)},profile:{context_window_tokens:8192}});
  const profiles = Array.from({length:129}, (_, index) => description(index));
  let next;
  let reads = 0;
  const controller = new WorkbenchController({onStatusChange() {}, async call(path, input) {
    if (path.includes("models/describe")) { reads++; return profiles[Number(input.model)]; }
    if (path.includes("models/list")) return {models:[],has_more:false};
    return {body:{revision:{kind:"draft",revision:0},current_model:{
      selection:{model:next.model,reasoning_effort:null},availability:{status:"available",description:next},
    }}};
  }});
  await controller.setup.describeModel(profiles[0].model);
  for (next of profiles.slice(1)) await controller.refreshSessionModelAndRevision("session");
  assert.equal(await controller.setup.describeModel(profiles[128].model), profiles[128]);
  assert.equal(reads, 1);
  assert.equal(await controller.setup.describeModel(profiles[0].model), profiles[0]);
  assert.equal(reads, 2);
  await controller.setup.refreshConfiguredModels();
  assert.equal(await controller.setup.describeModel(profiles[128].model), profiles[128]);
  assert.equal(reads, 3);
});

test("a description response for another deployment cannot populate either route", async () => {
  const route = {deployment:"lab",model:"chat"};
  const foreign = {deployment:"other",model:"chat"};
  let calls = 0;
  const setup = new SetupController({async call() {
    return {model: ++calls === 1 ? foreign : route, profile:{context_window_tokens:8192}};
  }});
  assert.equal(await setup.describeModel(route), null);
  assert.equal(setup.cachedDescription("other / chat"), undefined);
  assert.deepEqual((await setup.describeModel(route)).model, route);
  assert.equal(calls, 2);
});

test("the picker reads one model snapshot and preserves its selection across catalog replacement", async () => {
  const route = {deployment:"lab",model:"chat"};
  const view = Promise.withResolvers();
  const sessionReads = [];
  const controller = new WorkbenchController({onStatusChange() {}, async call(path) {
    if (path.includes("/session/")) {
      sessionReads.push(path.split("/session/")[1]);
      return view.promise;
    }
    return {models:[route],has_more:false};
  }});
  const request = controller.refreshSessionModelAndRevision("session");
  await controller.setup.refreshConfiguredModels();
  const selection = {model:route,reasoning_effort:null};
  const revision = {kind:"durable",control_seq:3};
  view.resolve({body:{revision,current_model:{selection,availability:{status:"available",description:{
    model:route,profile:{context_window_tokens:8192},
  }}}}});
  await request;
  assert.equal(controller.setup.cachedDescription("lab / chat"),undefined);
  assert.deepEqual(controller.store.getSnapshot().sessionModelSelection,selection);
  assert.deepEqual(sessionReads,["model-selection/1/read"]);
});

test("opening a settled session takes its model from the first meter page and keeps the latest control", async () => {
  for (const mode of ["partial", "failed", "switched", "edited"]) {
    const reading = Promise.withResolvers();
    const selection = model => ({model:{deployment:"fixture", model}, reasoning_effort:null});
    const model = name => ({selection:selection(name), availability:{status:"unavailable", reason:"offline"}});
    const separate = [];
    let observed, expected;
    const controller = new WorkbenchController({
      connected:true, onStatusChange() {}, close() {},
      async call(path, req) {
        if (path.includes("/conversation-history/")) return {target:req.target, body:{
          entries:[], durable_control_seq:7, durable_seq:12, last_terminal_turn:"turn", running:false,
        }};
        if (path.includes("/metrics/")) return reading.promise;
        if (path.includes("/model-selection/")) {
          separate.push(req.target);
          return {body:{revision:{kind:"durable",control_seq:7}, current_model:model(req.target)}};
        }
        if (path.includes("/select-model/")) expected = req.input.expected_revision;
        return {};
      },
      subscribe(path, _req, handlers) {
        if (path.includes("/session/surface-observe/")) observed = handlers.onItem;
        return () => {};
      },
    });
    let meter;
    controller.store.subscribe(() => {
      const s = controller.store.getSnapshot();
      if (!meter && s.activeSessionId === "first" && s.historyLoaded) meter = controller.readSessionMetrics("first");
    });
    await controller.selectSession("first");
    assert.deepEqual(separate, []);
    observed({source:"history",target:"first",body:{kind:"control", durable_control_seq:8}});
    if (mode === "switched") await controller.selectSession("second");
    if (mode === "edited") await controller.selectSessionModel(selection("first"));
    if (mode === "failed") reading.reject(new Error("meter unavailable"));
    else reading.resolve({target:"first",body:{
      session_id:"first",complete:false,summary:{through_seq:2},current_model:model("meter"),
    }});
    await meter;
    const state = controller.store.getSnapshot();
    assert.deepEqual(state.sessionModelSelection, selection(mode === "partial" ? "meter" : mode === "switched" ? "second" : "first"));
    assert.equal(state.sessionModelUnavailableReason, "offline");
    assert.deepEqual(separate, mode === "partial" ? [] : [state.activeSessionId]);
    if (mode === "partial") await controller.selectSessionModel(selection("first"));
    if (mode === "partial" || mode === "edited") assert.deepEqual(expected, {kind:"durable",control_seq:8});
    controller.dispose();
  }
});

test("history resumes both streams and later controls advance the model predecessor without waking views", async () => {
  let observe, expected;
  const modelRead = Promise.withResolvers();
  const selection = {model:{deployment:"lab",model:"chat"},reasoning_effort:null};
  const controller = new WorkbenchController({
    connected:true, onStatusChange() {}, close() {},
    async call(path, req) {
      if (path.includes("/session/conversation-history/")) return {target:req.target,body:{entries:[],durable_control_seq:8,durable_seq:13,running:false}};
      if (path.includes("/model-selection/")) return modelRead.promise;
      if (path.includes("/select-model/")) expected = req.input.expected_revision;
      return {};
    },
    subscribe(path, {input}, handlers) {
      if (path.includes("/session/surface-observe/")) {
        assert.deepEqual(input, {chat:{control_seq:8,fact_seq:13}});
        observe = handlers.onItem;
      }
      return () => {};
    },
  });
  await controller.selectSession("here");
  let publications = 0;
  const unsubscribe = controller.store.subscribe(() => publications++);
  for (let seq = 9; seq <= 240; seq++) {
    observe({source:"history",target:"here",body:{kind:"control", record:{seq}, durable_control_seq:240}});
  }
  unsubscribe();
  modelRead.resolve({body:{revision:{kind:"durable",control_seq:7},current_model:{
    selection, availability:{status:"unavailable",reason:"offline"},
  }}});
  await new Promise(resolve => setImmediate(resolve));
  await controller.selectSessionModel(selection);
  assert.deepEqual({publications, expected}, {publications:0, expected:{kind:"durable",control_seq:240}});
  controller.dispose();
});

test("late model-selection replies belong to their original conversation", async () => {
  for (const outcome of ["confirmed", "reconciled", "refused"]) {
    const reply = Promise.withResolvers();
    const sent = Promise.withResolvers();
    const oldModel = {model:{deployment:"lab",model:"old"},reasoning_effort:null};
    const nextModel = {model:{deployment:"lab",model:"next"},reasoning_effort:null};
    const calls = [];
    let requestId;
    const controller = new WorkbenchController({onStatusChange() {}, async call(path, payload) {
      calls.push(path);
      if (path.includes("select-model")) {
        requestId = payload.input.request_id;
        sent.resolve();
        return reply.promise;
      }
      if (path.includes("command-status")) return {body:{request_id:requestId,command:"rsi.model-selection.command"}};
      if (path.includes("session/conversation-history")) return {target:payload.target, body:{entries:[],durable_control_seq:0, durable_seq:0,running:false}};
      if (path.includes("session/model-selection")) return {body:{
        revision:{kind:"durable",control_seq:9},
        current_model:{selection:payload.target==="old"?oldModel:nextModel,availability:{status:"unavailable",reason:"offline"}},
      }};
      return {};
    }});
    await controller.selectSession("old");
    const saving = controller.selectSessionModel(oldModel);
    await sent.promise;
    await controller.selectSession("next");
    await new Promise(resolve => setImmediate(resolve));
    const before = calls.filter(path => path.includes("session/model-selection")).length;
    if (outcome === "confirmed") reply.resolve({});
    else reply.reject(new MuxCallError(outcome==="refused" ? "domain" : "outcome_unknown","old reply"));
    assert.equal(await saving,outcome !== "refused");
    const state = controller.store.getSnapshot();
    assert.deepEqual(state.sessionModelSelection,nextModel);
    assert.equal(state.lastError,null);
    assert.equal(calls.filter(path => path.includes("session/model-selection")).length,before);
  }
});

test("an explicit retry of an uncertain model change preserves the dispatched command", async () => {
  const selection = { model: { deployment: "lab", model: "chat" }, reasoning_effort: null };
  for (const receipt of ["absent", "different request", "different command"]) {
    const requests = [];
    let control_seq = 2;
    const retry = Promise.withResolvers();
    const controller = new WorkbenchController({
      onStatusChange() {},
      async call(path, { input }) {
        if (path.includes("/model-selection/")) return {body:{revision:{kind:"durable",control_seq},
          current_model:{selection, availability:{status:"unavailable",reason:"offline"}}}};
        if (path.includes("select-model")) {
          requests.push(input);
          if (requests.length === 1) throw new MuxCallError("outcome_unknown", "disconnected");
          if (requests.length === 2) return retry.promise;
          return {};
        }
        if (path.includes("command-status")) return { body: receipt === "absent" ? null : {
          request_id: receipt === "different request" ? "another-request" : input,
          command: receipt === "different command" ? "another-command" : "rsi.model-selection.command",
        } };
        return { body: {} };
      },
    });
    controller.store.setState(s => ({...s, activeSessionId:"here", historyLoaded:true}));
    await controller.refreshSessionModelAndRevision("here");
    assert.equal(await controller.selectSessionModel(selection), false);
    assert.equal(requests.length, 1);
    control_seq = 5;
    await controller.refreshSessionModelAndRevision("here");
    const saving = controller.selectSessionModel(selection);
    retry.resolve({});
    assert.equal(await saving, true);
    assert.deepEqual(requests[1], requests[0]);
    assert.equal(requests[1].expected_revision.control_seq, 2);
    assert.equal(await controller.selectSessionModel(selection), true);
    assert.notEqual(requests[2].request_id, requests[1].request_id);
    assert.equal(requests[2].expected_revision.control_seq, 5);
  }
});

test("catalog enumeration stops when a continued page repeats its cursor", async () => {
  const models = Array.from({length:256}, (_,i) => ({deployment:"lab",model:String(i).padStart(3,"0")}));
  let reads = 0;
  const setup = new SetupController({async call() {
    assert(++reads <= 2);
    return {models,has_more:true};
  }});
  await assert.rejects(setup.refreshConfiguredModels(),/cursor did not advance/);
  assert.equal(reads,2);
  assert.deepEqual(setup.store.getSnapshot().configuredModels,[]);
});

test("request identifiers encode each random byte as two lowercase hex digits", () => {
  assert.match(randomHex(),/^[0-9a-f]{32}$/);
  assert.match(randomHex(5),/^[0-9a-f]{10}$/);
});

test("WebCrypto sha256Hex and GovernedModuleLoader live hot-swap work without page reload", async () => {
  for (const sample of ["", "abc", "RSIversi live capability 🚀\n".repeat(50)]) {
    const raw = Buffer.from(sample, "utf8");
    const expected = createHash("sha256").update(raw).digest("hex");
    assert.equal(await sha256Hex(raw), expected);
  }
  const shared = new Uint8Array(new SharedArrayBuffer(5));
  shared.set([0, 97, 98, 99, 0]);
  const abcDigest = createHash("sha256").update("abc").digest("hex");
  assert.equal(await sha256Hex(shared.subarray(1, 4)), abcDigest);
  assert.equal(await sha256Hex(new Uint8Array(shared).subarray(1, 4)), abcDigest);

  const slots = new SlotRegistry();
  const loader = new GovernedModuleLoader({ slots });

  // Live ESM plugin activation + hot-disposal without reload!
  let disposedCount = 0;
  let reloads = 0;
  const esmCode = `export function activate(ctx, cfg) {
    return ctx.slots.register({
      id: "dyn.btn",
      slot: "conversation.composer.toolbar",
      pluginId: "dyn",
      order: 1,
      render: (el) => { el.textContent = cfg.label; }
    });
  }`;
  const dataUrl = `data:text/javascript;base64,${Buffer.from(esmCode).toString("base64")}`;
  await loader.applyBootManifest(
    {
      revision: "r1",
      reload_required: false,
      trusted_inline_styles: false,
      desktop_bridge: DESKTOP_BRIDGE_PROTOCOL,
      modules: [
        {
          id: "dyn-plugin",
          abi: "rsi-esm-v1",
          entry_url: dataUrl,
          entry_sha256: "a".repeat(64),
          module_digest: "b".repeat(64),
          style_urls: [],
          config: { label: "Run Live Tool" },
        },
      ],
    },
    () => {
      reloads += 1;
    },
  );
  assert.equal(reloads, 0);
  assert.equal(slots.contributionsFor("conversation.composer.toolbar").length, 1);

  // Removing `dyn-plugin` in r2 hot-disposes its slot contribution without reloading!
  await loader.applyBootManifest(
    {
      revision: "r2",
      reload_required: false,
      trusted_inline_styles: false,
      desktop_bridge: DESKTOP_BRIDGE_PROTOCOL,
      modules: [],
    },
    () => {
      reloads += 1;
    },
  );
  assert.equal(reloads, 0);
  assert.equal(disposedCount, 0);
  assert.equal(slots.contributionsFor("conversation.composer.toolbar").length, 0);
});

test("MuxClient.httpCall retries 409 once only on epoch_stale and never replays generation_retired or outcome_unknown", async () => {
  const origFetch = globalThis.fetch;
  const seenEpochs = [];
  const bodies = [];
  const mediaTypes = [];
  const encoded = new TextEncoder().encode('x{"text":"界"}x');
  let describeCount = 0;
  let mode = "epoch_stale_once";
  let callCount = 0;

  globalThis.fetch = async (url, init) => {
    const path = String(url);
    if (path.includes("connection/describe")) {
      describeCount += 1;
      return new Response(
        JSON.stringify({ wire_version:2, host_epoch:String(describeCount).padStart(32,"0"), endpoint_id:"b".repeat(32) }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    callCount += 1;
    seenEpochs.push(init?.headers?.["x-rsi-host-epoch"]);
    bodies.push(init.body);
    mediaTypes.push(init.headers["content-type"]);
    if (mode === "encoded_epoch_stale" && callCount === 1) {
      encoded.fill(0);
      return Response.json({ code: "epoch_stale" }, { status: 409 });
    }
    if (mode === "epoch_stale_once" && callCount === 1) {
      return new Response(JSON.stringify({ code: "epoch_stale" }), {
        status: 409,
        headers: { "content-type": "application/json" },
      });
    }
    if (mode === "generation_retired") {
      return new Response(JSON.stringify({ code: "generation_retired" }), {
        status: 409,
        headers: { "content-type": "application/json" },
      });
    }
    if (mode === "outcome_unknown_500") {
      return new Response(JSON.stringify({ code: "outcome_unknown" }), {
        status: 500,
        headers: { "content-type": "application/json" },
      });
    }
    return new Response(JSON.stringify({ ok: true }), {
      status: 200,
      headers: { "content-type": "application/json" },
    });
  };

  try {
    const client = new MuxClient();
    const okRes = await client.httpCall(
      `/api/v2/${CONFIG_API}/provider-credentials/set/3/mutation`,
      { provider: "deepseek", slot: "default", secret: "sk-test" },
    );
    assert.deepEqual(okRes, { ok: true });
    assert.equal(bodies[0], JSON.stringify({ provider: "deepseek", slot: "default", secret: "sk-test" }));
    assert.equal(bodies[1], bodies[0]);
    assert.deepEqual(seenEpochs, ["1".padStart(32,"0"), "2".padStart(32,"0")], "epoch_stale must refresh epoch and retry once");

    mode = "encoded_epoch_stale";
    callCount = 0;
    bodies.length = 0;
    await client.httpCall("/read", encoded.subarray(1, -1));
    assert.equal(new TextDecoder().decode(bodies[0]), '{"text":"界"}');
    assert.equal(bodies[1], bodies[0]);
    assert.equal(mediaTypes.at(-1), "application/octet-stream");
    const archive = new Blob(['{"text":"界"}'], {type:"application/json"});
    await client.httpCall("/mutation", archive);
    assert.equal(bodies.at(-1), archive);
    assert.equal(mediaTypes.at(-1), "application/json");

    mode = "generation_retired";
    callCount = 0;
    await assert.rejects(
      () =>
        client.httpCall(
          `/api/v2/${CONFIG_API}/providers/replace/1/mutation`,
          {},
        ),
      err => err instanceof MuxCallError && err.kind === "api",
    );
    assert.equal(callCount, 1, "generation_retired must never trigger a retry");

    // 500 `outcome_unknown` maps to MuxCallError("outcome_unknown") without retry!
    mode = "outcome_unknown_500";
    callCount = 0;
    await assert.rejects(
      () =>
        client.httpCall(
          `/api/v2/${CONFIG_API}/providers/replace/1/mutation`,
          {},
        ),
      err => err instanceof MuxCallError && err.kind === "outcome_unknown",
    );
    assert.equal(callCount, 1);
  } finally {
    globalThis.fetch = origFetch;
  }
});

test("MuxClient.subscribe gates GrantCredit on async onItem completion and serializes StreamEnd", async () => {
  const origWebSocket = globalThis.WebSocket;
  const origLocation = globalThis.location;
  const origFetch = globalThis.fetch;
  let serverSocket = null;
  const sentFrames = [];

  class FakeWebSocket extends EventTarget {
    static OPEN = 1;
    readyState = 1;
    binaryType = "arraybuffer";
    constructor() {
      super();
      serverSocket = this;
      queueMicrotask(() => this.dispatchEvent(new Event("open")));
    }
    send(buf) {
      if (typeof buf === "string") {
        const nl = buf.indexOf("\n");
        const head = buf.slice(0, nl);
        const body = buf.slice(nl + 1);
        const kind = Number.parseInt(head.slice(0, 2), 16);
        sentFrames.push({ kind, head, body });
      } else {
        sentFrames.push(decodeMuxFrame(buf));
      }
    }
    close() {
      this.readyState = 3;
    }
  }

  globalThis.WebSocket = FakeWebSocket;
  globalThis.location = { protocol: "http:", host: "127.0.0.1:8787" };
  globalThis.fetch = async url => {
    if (String(url).includes("describe")) {
      return new Response(JSON.stringify({ wire_version:2, host_epoch:"1".repeat(32), endpoint_id:"b".repeat(32) }), { status: 200 });
    }
    return new Response(JSON.stringify({ kind:"device", device_id:"a".repeat(32) }), { status: 200 });
  };

  try {
    const client = new MuxClient();
    await client.connect();

    const trace = [];
    let sink = Promise.withResolvers();
    let streamEnded = false;

    client.subscribe(`/api/v2/${SESSION_API}/session/export/2/stream`, {}, {
      onItem: async item => {
        trace.push(`start:${item.seq}`);
        if (item.seq === 1 || item.seq === 33) await sink.promise;
        trace.push(`done:${item.seq}`);
      },
      onEnd: () => {
        trace.push("end");
        streamEnded = true;
      },
    });

    function deliverText(kindHex, muxId, payload) {
      const ev = new Event("message");
      Object.defineProperty(ev, "data", { value: `${kindHex}:${muxId}\n${payload}` });
      serverSocket.dispatchEvent(ev);
    }
    for (let seq = 1; seq <= 32; seq++) deliverText("85", 1, JSON.stringify({ seq }));

    assert.deepEqual(trace, ["start:1"], "item 2 must not start before item 1 resolves");
    assert.equal(
      sentFrames.filter(f => f.kind === MuxFrameKind.GrantCredit).length,
      0,
      "GrantCredit must not be sent before async onItem completes",
    );
    assert.equal(streamEnded, false);

    sink.resolve();
    await new Promise(setImmediate);
    const creditFrames = () => sentFrames.filter(f => f.kind === MuxFrameKind.GrantCredit);
    assert.equal(creditFrames().length, 1);
    assert.deepEqual(JSON.parse(creditFrames()[0].body), { credits: 32 });

    sink = Promise.withResolvers();
    for (let seq = 33; seq <= 36; seq++) deliverText("85", 1, JSON.stringify({ seq }));
    deliverText("88", 1, "");
    assert.equal(streamEnded, false);
    sink.resolve();
    await new Promise(setImmediate);
    const ordered = Array.from({length:36}, (_, i) => [`start:${i+1}`, `done:${i+1}`]).flat();
    assert.deepEqual(trace, [...ordered, "end"]);
    assert.equal(creditFrames().length, 1, "a retired stream cannot consume another credit grant");
    assert.equal(streamEnded, true);

    // Item-based replenishment only: large items below MUX_CREDIT_REPLENISH_ITEMS (32) do not emit premature GrantCredit frames.
    const bigPayload = JSON.stringify({ data: "x".repeat(140 * 1024) });
    client.subscribe(`/api/v2/${SESSION_API}/session/export/2/stream`, {}, {
      onItem: () => {},
    });
    deliverText("85", 2, bigPayload);
    deliverText("85", 2, bigPayload);
    assert.equal(creditFrames().length, 1);

    // Multi-chunk Text (90/91/92) + BinaryChunk (0x8a) reassembly delivers intact JSON + tight ArrayBuffer.
    const rawPromise = client.callRaw(`/api/v2/${FILES_API}/files/read-bytes/1/read`, { path: "a.bin" });
    const dispatchStr = s => {
      const ev = new Event("message");
      Object.defineProperty(ev, "data", { value: s });
      serverSocket.dispatchEvent(ev);
    };
    const dispatchBin = (muxId, bytes) => {
      const chunk = new Uint8Array(5 + bytes.length);
      chunk[0] = MuxFrameKind.BinaryChunk;
      new DataView(chunk.buffer).setUint32(1, muxId, false);
      chunk.set(bytes, 5);
      const ev = new Event("message");
      Object.defineProperty(ev, "data", { value: chunk.buffer });
      serverSocket.dispatchEvent(ev);
      return chunk;
    };
    dispatchStr('90:81:3:6\n{"mi');
    dispatchStr('91:3\nme":"');
    dispatchStr('92:3\nok"}');
    dispatchBin(3, new Uint8Array([1, 2, 3]));
    dispatchBin(3, new Uint8Array([4, 5, 6]));
    const reassembled = await rawPromise;
    assert.equal(reassembled.jsonText, '{"mime":"ok"}');
    assert.deepEqual(Array.from(reassembled.binaryBytes), [1, 2, 3, 4, 5, 6]);
    assert.equal(reassembled.binaryBytes.byteOffset, 0);
    assert.equal(reassembled.binaryBytes.buffer.byteLength, 6);

    const small = client.callRaw(`/api/v2/${FILES_API}/files/read-bytes/1/read`, { path: "b.bin" });
    dispatchStr('81:4:4\n"application/octet-stream"');
    const chunk = dispatchBin(4, [0, 128, 255, 42]);
    const { binaryBytes } = await small;
    assert.deepEqual([...binaryBytes], [0, 128, 255, 42]);
    assert.equal(binaryBytes.buffer, chunk.buffer);
    assert.equal(binaryBytes.byteOffset, 5);

    client.close();
  } finally {
    globalThis.WebSocket = origWebSocket;
    globalThis.location = origLocation;
    globalThis.fetch = origFetch;
  }
});

test("SetupController & WorkbenchController handle multi-page models, revisioned setup, no secret replay, and session vs turn model selection", async () => {
  const calls = [];
  let credSetMode = "unknown";
  let providersApplying = false;
  let catalogUnavailable = false;

  const page1Models = Array.from({ length: 256 }, (_, i) => ({
    deployment: "deepseek",
    model: `m-${String(i).padStart(3, "0")}`,
  }));
  const page2Models = [{ deployment: "deepseek", model: "m-256" }];

  const fakeMux = {
    connected: false,
    hostEpoch: "ep-1",
    deviceId: "dev-1",
    onStatusChange: () => () => {},
    ensureHostEpoch: async () => "ep-1",
    bootstrapIdentity: async () => ({ deviceId: "dev-1", hostEpoch: "ep-1" }),
    connect: async () => {},
    close: () => {},
    subscribe: () => () => {},
    call: async (path, payload) => {
      calls.push({ path, payload });
      if (path.includes("models/list/1")) {
        if (catalogUnavailable) throw Error("Catalog temporarily unavailable");
        if (!payload.after) {
          return { models: page1Models, has_more: true };
        }
        return { models: page2Models, has_more: false };
      }
      if (path.includes("models/describe/1")) {
        return {
          model: payload,
          profile: {
            context_window_tokens: 128_000,
            default_output_reserve_tokens: 4_096,
            max_output_reserve_tokens: 8_192,
            tool_dialect: "chat_completions",
            supports_freeform_tools: false,
            image_tool_result: "no",
            accepted_provider_extensions: [],
            reasoning_efforts: { supported: ["off", "low", "high", "max"], default: "high" },
          },
          config_generation: 1,
          endpoint_fingerprint: "sha256-test",
          protocol: "chat-completions",
          transport: "http",
          provider_family: "deepseek",
        };
      }
      if (path.includes("configuration/status/1")) {
        return { allowed: true };
      }
      if (path.includes("providers/read/1")) {
        return {
          desired_revision: "3",
          applied_revision: "3",
          deployments: [],
          applying: false,
          diagnostic: null,
        };
      }
      if (path.includes("provider-credentials/status/3")) {
        return payload.map(() => ({
          availability: { kind: "configured", source: { kind: "file" } },
          editable: true,
          store_path: null,
        }));
      }
      if (path.includes("provider-credentials/set/3")) {
        if (credSetMode === "unknown") {
          throw new MuxCallError("outcome_unknown", "Lost reply");
        }
        return { operation: "set" };
      }
      if (path.includes("providers/replace/1")) {
        const next = String(BigInt(payload.expected_revision) + 1n);
        return {
          desired_revision: next,
          applied_revision: providersApplying ? payload.expected_revision : next,
          deployments: payload.deployments,
          applying: providersApplying,
          diagnostic: providersApplying ? "Applying new route generation" : null,
        };
      }
      if (path.includes("settings/read/1")) {
        return {
          scope_id: "a".repeat(32),
          revision: 7,
          value: { default_model: null, default_reasoning_effort: null },
        };
      }
      if (path.includes("settings/set_fields/2")) {
        return {
          scope_id: "a".repeat(32),
          revision: 8,
          value: payload.fields,
        };
      }
      if (path.includes("session/model-selection/1")) {
        return {
          body: {
            revision: { kind: "durable", control_seq: 11 },
            current_model: {
              selection: {
                model: { deployment: "deepseek", model: "m-256" },
                reasoning_effort: null,
              },
              availability: { status: "unavailable", reason: "warming" },
            },
          },
        };
      }
      if (path.includes("session/select-model/1")) {
        return { ok: true };
      }
      if (path.includes("session/submit/8")) {
        return { ok: true };
      }
      return {};
    },
  };

  const controller = new WorkbenchController(fakeMux);
  await controller.setup.refreshProviderSettings();

  // Multi-page models/list/1 collected all 257 models!
  assert.equal(controller.setup.store.getSnapshot().configuredModels.length, 257);

  // Bare ModelRef describeModel caches result
  const d1 = await controller.setup.describeModel({ deployment: "deepseek", model: "m-256" });
  const d2 = await controller.setup.describeModel({ deployment: "deepseek", model: "m-256" });
  assert.equal(d1?.profile.reasoning_efforts.default, "high");
  assert.equal(d1, d2);
  assert.equal(calls.filter(c => c.path.includes("models/describe/1")).length, 1);
  const nestedModel = { deployment: "lab", model: "vendor/chat:v1" };
  const nestedDeployment = { deployment: "lab/vendor", model: "chat:v1" };
  const modelDescription = await controller.setup.describeModel(nestedModel);
  const deploymentDescription = await controller.setup.describeModel(nestedDeployment);
  assert.deepEqual(modelDescription?.model, nestedModel);
  assert.deepEqual(deploymentDescription?.model, nestedDeployment);

  // Credential outcome_unknown NEVER replays!
  const credOk = await saveCredential(controller.setup, "deepseek", "default", "sk-secret-1");
  assert.equal(credOk, false);
  assert.equal(calls.filter(c => c.path.includes("provider-credentials/set/3")).length, 1);
  assert.equal(controller.setup.store.getSnapshot().receipts[0]?.outcome, "unknown");

  // A provider write returns its committed revision while convergence is pending.
  providersApplying = true;
  const provPending = await saveProviderDeployment(
    controller.setup, {
      provider: "deepseek",
      config: {
        deployment: "deepseek",
        endpoint: "https://api.deepseek.com",
        credential: { owner: "rsi.ai.provider.deepseek", slot: "default" },
        protocol: "chat-completions",
        language_models: {
          "deepseek-chat": {
            context_window_tokens: 128_000,
            default_output_reserve_tokens: 4_096,
            max_output_reserve_tokens: 8_192,
          },
        },
      },
    },
    controller.setup.store.getSnapshot().providersSnapshot.desired_revision,
    null,
  );
  assert.equal(provPending.applying, true);
  assert.equal(controller.setup.store.getSnapshot().lastDiagnostic, null);
  assert.deepEqual(controller.setup.store.getSnapshot().receipts[0].message, [
    "settings.models.routeSaved", {deployment: "deepseek"},
  ]);
  assert.equal(provPending, controller.setup.store.getSnapshot().providersSnapshot);
  assert.equal(calls.filter(c => c.path.includes("settings/set_fields/2")).length, 0);
  const committedDefinition = provPending.deployments[0];
  assert.equal(await saveProviderDeployment(controller.setup, committedDefinition, "4", null), null);
  assert.equal(calls.filter(c => c.path.includes("providers/replace/1")).length, 1);
  providersApplying = false;
  catalogUnavailable = true;
  assert.equal((await saveProviderDeployment(controller.setup, committedDefinition, "4", "deepseek")).applying, false);
  const receipts = controller.setup.store.getSnapshot().receipts;
  assert.equal(receipts.length, 3);
  assert.deepEqual(receipts.slice(0, 2).map(r => [r.operation,r.outcome]), [
    ["models-list", "failed"], ["providers-replace", "confirmed"],
  ]);
  catalogUnavailable = false;

  // Active Session model selection vs inherited Turn submission vs explicit single-Turn override!
  await controller.selectSession("sess_m1");
  const selOk = await controller.selectSessionModel({
    model: { deployment: "deepseek", model: "m-256" },
    reasoning_effort: "high",
  });
  assert.equal(selOk, true);
  const selectCall = calls.findLast(c => c.path.includes("session/select-model/1"));
  assert.deepEqual(selectCall.payload.input.expected_revision, {
    kind: "durable",
    control_seq: 11,
  });
  assert.deepEqual(selectCall.payload.input.selection, {
    model: { deployment: "deepseek", model: "m-256" },
    reasoning_effort: "high",
  });
  assert.equal(
    calls.filter(c => c.path.includes("settings/set_fields/2")).length,
    0,
    "session-scoped selectSessionModel must not overwrite global rsi.agent defaults",
  );

  // Switching sessions refreshes session-level selection and ordinary submitPrompt inherits it (`model: null`).
  await controller.selectSession("sess_m2");
  await controller.submitPrompt("Hello inherited model");
  const subInherited = calls.findLast(c => c.path.includes("session/submit/8"));
  assert.equal(subInherited.payload.input.model, null);
  assert.equal(subInherited.payload.input.reasoning_effort, null);
});

test("export owns the selected file across connection failure, picker cancellation and open failure", async () => {
  let connects = 0;
  const controller = new WorkbenchController({
    onStatusChange() {},
    close() {},
    connected:false,
    async connect() { connects++; throw Error("Host disconnected"); },
  });
  controller.store.setState(s => ({...s, activeSessionId:"source", historyLoaded:true}));
  let aborted = 0;
  const writer = {abort:async () => { aborted++; }};
  assert.equal(await controller.exportActiveSession("json", {openWritable:async suggestedName => {
    assert.equal(suggestedName, "source.json");
    return writer;
  }}), null);
  assert.equal(connects, 1);
  assert.equal(aborted, 1);
  assert.equal(controller.store.getSnapshot().lastError, "Host disconnected");
  controller.store.setState(s => ({...s, lastError:null}));
  assert.equal(await controller.exportActiveSession("json", {openWritable:async () => null}), null);
  assert.equal(controller.store.getSnapshot().lastError, null);
  assert.equal(await controller.exportActiveSession("json", {openWritable:async () => {
    throw new DOMException("Selected file could not be opened", "AbortError");
  }}), null);
  assert.equal(controller.store.getSnapshot().lastError, "Selected file could not be opened");
  assert.equal(connects, 1);
  controller.dispose();
});

test("session exports buffer Blob chunks synchronously and await native and browser file writes", async () => {
  let exportFrames = [];
  const deferredFrames = [];

  const fakeMux = {
    connected: true,
    hostEpoch: "ep-exp",
    deviceId: "dev-exp",
    onStatusChange: () => () => {},
    ensureHostEpoch: async () => "ep-exp",
    bootstrapIdentity: async () => ({ deviceId: "dev-exp", hostEpoch: "ep-exp" }),
    connect: async () => {},
    close: () => {},
    call: async () => ({}),
    subscribe: (path, _payload, handlers) => {
      if (path.includes("session/export/2/stream")) {
        void (async () => {
          try {
            for (const f of exportFrames) {
              const pending = handlers.onItem(f);
              if (pending) {
                deferredFrames.push(f.type);
                await pending;
              }
            }
            await handlers.onEnd?.();
          } catch (err) {
            handlers.onError?.(
              err instanceof MuxCallError
                ? err
                : new MuxCallError("api", String(err?.message ?? err), err),
            );
          }
        })();
      }
      return () => {};
    },
  };

  const controller = new WorkbenchController(fakeMux);
  controller.store.setState(s => ({
    ...s,
    activeSessionId: "sess_exp",
    historyLoaded:true,
  }));

  // 1. Valid multi-chunk UTF-8 Browser export -> Blob download without retaining `text` in state!
  const part1 = "# Session Export\n\n";
  const part2 = "Assistant: 你好，验证流式导出！🎯\n";
  const b1 = Buffer.from(part1, "utf8");
  const b2 = Buffer.from(part2, "utf8");

  exportFrames = [
    { type: "start", session_id: "sess_exp", format: "markdown", filename: "sess_exp.md" },
    { type: "chunk", offset: "0", text: part1 },
    { type: "chunk", offset: String(b1.length), text: part2 },
    { type: "complete", bytes: String(b1.length + b2.length) },
  ];

  let downloaded = null;
  const beforeDownload = controller.store.getSnapshot();
  const receipt = await controller.exportActiveSession("markdown", {
    triggerDownload: (blob, filename) => {
      downloaded = { blob, filename };
    },
  });
  assert.ok(receipt);
  assert.equal(receipt.filename, "sess_exp.md");
  assert.equal(receipt.bytes, b1.length + b2.length);
  assert.strictEqual(controller.store.getSnapshot(), beforeDownload, "saving should not publish workbench state");
  assert.equal(downloaded.filename, "sess_exp.md");
  assert.equal(await downloaded.blob.text(), part1 + part2);
  assert.deepEqual(deferredFrames, []);

  // 2. Truncated stream (missing complete event) aborts writable stream and returns null without committing!
  let writableAborted = false;
  let writableClosed = false;
  exportFrames = [
    { type: "start", session_id: "sess_exp", format: "markdown", filename: "truncated.md" },
    { type: "chunk", offset: "0", text: part1 },
  ];
  const incompleteRes = await controller.exportActiveSession("markdown", {
    openWritable: async () => ({
      write: async () => {},
      close: async () => {
        writableClosed = true;
      },
      abort: async () => {
        writableAborted = true;
      },
    }),
  });
  assert.equal(incompleteRes, null);
  assert.equal(writableAborted, true);
  assert.equal(writableClosed, false);
  assert.match(controller.store.getSnapshot().lastError ?? "", /Incomplete export stream/);

  // 3. Upfront >32 MiB Browser Blob cap rejects before OOM!
  const oneMiB = "x".repeat(1024 * 1024);
  exportFrames = [
    { type: "start", session_id: "sess_exp", format: "json", filename: "huge.json" },
    ...Array.from({ length: 33 }, (_, idx) => ({
      type: "chunk",
      offset: String(idx * 1024 * 1024),
      text: oneMiB,
    })),
  ];
  assert.equal(33 * 1024 * 1024 > MAXIMUM_BROWSER_EXPORT_BYTES, true);
  const hugeRes = await controller.exportActiveSession("json", {
    triggerDownload: () => {
      throw new Error("must not download oversized unverified blob");
    },
  });
  assert.equal(hugeRes, null);
  assert.match(controller.store.getSnapshot().lastError ?? "", /32 MiB/);

  // The native reservation owns the file until finish or cancellation.
  const origWindow = globalThis.window;
  const bridgeCalls = [];
  const validToken = "a1".repeat(32);
  globalThis.window = {
    __RSI_DESKTOP_INVOKE__: async rawPayload => {
      const parsed = JSON.parse(rawPayload);
      assert.deepEqual(parsed.protocol, DESKTOP_BRIDGE_PROTOCOL);
      bridgeCalls.push(parsed.operation);
      if (parsed.operation.kind === "export_open") {
        return { token: validToken };
      }
      if (parsed.operation.kind === "export_finish") {
        if (bridgeCalls.at(-2)?.event?.type !== "complete") throw new Error("Incomplete native export");
        return { filename: "sess_exp.json", bytes: String(b1.length + b2.length) };
      }
      return null;
    },
    addEventListener: () => {},
    removeEventListener: () => {},
  };

  try {
    const desktopBridge = new DesktopBridgeClient();
    assert.equal(desktopBridge.isDesktop, true);
    controller.attachDesktopBridge(desktopBridge);

    const savedInvoke = globalThis.window.__RSI_DESKTOP_INVOKE__;
    globalThis.window.__RSI_DESKTOP_INVOKE__ = async () => { throw "Export cancelled"; };
    exportFrames = [{type:"start",session_id:"sess_exp",filename:"cancel.md"}];
    const beforeCancel = controller.store.getSnapshot();
    assert.equal(await controller.exportActiveSession("markdown"), null);
    assert.strictEqual(controller.store.getSnapshot(), beforeCancel, "closing the picker must not publish a failure");
    globalThis.window.__RSI_DESKTOP_INVOKE__ = async () => ({ token: "bad" });
    await assert.rejects(desktopBridge.exportOpen(exportFrames[0]), /Invalid native export reservation token/);
    globalThis.window.__RSI_DESKTOP_INVOKE__ = savedInvoke;

    exportFrames = [{type:"start",session_id:"other",filename:"other.json"}];
    assert.equal(await controller.exportActiveSession("json"), null);
    assert.equal(bridgeCalls.length, 0);

    exportFrames = [
      { type: "start", session_id: "sess_exp", format: "json", filename: "sess_exp.json" },
      { type: "chunk", offset: "0", text: part1 },
      { type: "chunk", offset: String(b1.length), text: part2 },
      { type: "complete", bytes: String(b1.length + b2.length) },
    ];
    const beforeNativeSave = controller.store.getSnapshot();
    const desktopRes = await controller.exportActiveSession("json");
    assert.strictEqual(controller.store.getSnapshot(), beforeNativeSave);
    assert.deepEqual(desktopRes, {
      format: "json",
      filename: "sess_exp.json",
      bytes: b1.length + b2.length,
    });
    assert.deepEqual(
      bridgeCalls.map(op => op.kind),
      ["export_open", "export_write", "export_write", "export_write", "export_finish"],
    );

    // EOF is delivered to the native reservation even when the stream is truncated.
    bridgeCalls.length = 0;
    exportFrames = [
      { type: "start", session_id: "sess_exp", format: "json", filename: "broken.json" },
      { type: "chunk", offset: "0", text: "partial" },
    ];
    // The native sink rejects EOF before completion and releases the reservation.
    const failedDesktop = await controller.exportActiveSession("json");
    assert.equal(failedDesktop, null);
    assert.deepEqual(
      bridgeCalls.map(op => op.kind),
      ["export_open", "export_write", "export_finish"],
    );
    assert.equal(bridgeCalls[2].token, validToken);

    // R15: Concurrent second Desktop export rejected in `export_open` must NOT cancel first export's active token!
    bridgeCalls.length = 0;
    let releaseFirstStream;
    const firstStreamGate = new Promise(r => {
      releaseFirstStream = r;
    });
    let openCalls = 0;
    globalThis.window.__RSI_DESKTOP_INVOKE__ = async rawPayload => {
      const parsed = JSON.parse(rawPayload);
      bridgeCalls.push(parsed.operation);
      if (parsed.operation.kind === "export_open") {
        openCalls += 1;
        if (openCalls === 1) return { token: validToken };
        throw new Error("desktop export already in progress");
      }
      if (parsed.operation.kind === "export_write" && parsed.operation.event.type === "chunk") {
        await firstStreamGate;
      }
      if (parsed.operation.kind === "export_finish") {
        return { filename: "sess_exp.json", bytes: String(b1.length + b2.length) };
      }
      return null;
    };
    exportFrames = [
      { type: "start", session_id: "sess_exp", format: "json", filename: "sess_exp.json" },
      { type: "chunk", offset: "0", text: part1 },
      { type: "chunk", offset: String(b1.length), text: part2 },
      { type: "complete", bytes: String(b1.length + b2.length) },
    ];
    const pFirst = controller.exportActiveSession("json");
    await new Promise(r => setTimeout(r, 10));
    const resBusySecond = await controller.exportActiveSession("json");
    assert.equal(resBusySecond, null);
    assert.equal(
      bridgeCalls.some(op => op.kind === "export_cancel"),
      false,
      "busy second export must never cancel first export's active token",
    );
    releaseFirstStream();
    const resFirst = await pFirst;
    assert.equal(resFirst?.bytes, b1.length + b2.length);
  } finally {
    globalThis.window = origWindow;
  }

  // 5. Browser export framing + >32 MiB streaming writable (`R9`)!
  const nonDesktopController = new WorkbenchController(fakeMux);
  nonDesktopController.store.setState(s => ({
    ...s,
    activeSessionId: "sess_exp",
    historyLoaded:true,
  }));

  // Incorrect completion length aborts writable without closing!
  let badLengthAborted = false;
  let badLengthClosed = false;
  exportFrames = [
    { type: "start", session_id: "sess_exp", format: "markdown", filename: "tampered.md" },
    { type: "chunk", offset: "0", text: part1 },
    { type: "complete", bytes: String(b1.length + 1) },
  ];
  const badLengthRes = await nonDesktopController.exportActiveSession("markdown", {
    openWritable: async () => ({
      write: async () => {},
      close: async () => {
        badLengthClosed = true;
      },
      abort: async () => {
        badLengthAborted = true;
      },
    }),
  });
  assert.equal(badLengthRes, null);
  assert.equal(badLengthAborted, true);
  assert.equal(badLengthClosed, false);

  // Non-contiguous chunk offset aborts writable without closing!
  let badOffAborted = false;
  exportFrames = [
    { type: "start", session_id: "sess_exp", format: "markdown", filename: "gap.md" },
    { type: "chunk", offset: "5", text: part1 },
  ];
  const badOffRes = await nonDesktopController.exportActiveSession("markdown", {
    openWritable: async () => ({
      write: async () => {},
      close: async () => {
        throw new Error("must not close on bad offset");
      },
      abort: async () => {
        badOffAborted = true;
      },
    }),
  });
  assert.equal(badOffRes, null);
  assert.equal(badOffAborted, true);

  // File-backed exports can exceed the Blob limit.
  exportFrames = [
    { type: "start", session_id: "sess_exp", format: "json", filename: "streamed33.json" },
    ...Array.from({ length: 33 }, (_, idx) => ({
      type: "chunk",
      offset: String(idx * 1024 * 1024),
      text: oneMiB,
    })),
    {
      type: "complete",
      bytes: String(33 * 1024 * 1024),
    },
  ];
  let streamedBytes = 0;
  let streamedClosed = false;
  deferredFrames.length = 0;
  const streamed33 = await nonDesktopController.exportActiveSession("json", {
    openWritable: async () => ({
      write: async bytes => {
        streamedBytes += bytes.byteLength;
      },
      close: async () => {
        streamedClosed = true;
      },
      abort: async () => {
        throw new Error("valid 33 MiB stream must not abort");
      },
    }),
  });
  assert.deepEqual(streamed33, {
    format: "json",
    filename: "streamed33.json",
    bytes: 33 * 1024 * 1024,
  });
  assert.equal(streamedBytes, 33 * 1024 * 1024);
  assert.equal(streamedClosed, true);
  assert.deepEqual(deferredFrames, Array(33).fill("chunk"));

  nonDesktopController.dispose();
  controller.dispose();
});

test("outcome_unknown status reconciliation treats { target, body: null } envelopes as absent (`R11`)", async () => {
  const mux = {
    connected: false,
    hostEpoch: "ep-r11",
    deviceId: "dev-r11",
    onStatusChange: () => () => {},
    ensureHostEpoch: async () => "ep-r11",
    connect: async () => {},
    close: () => {},
    subscribe: () => () => {},
    call: async path => {
      if (path.includes("session/model-selection/1")) {
        return { body: {
          revision: { kind: "durable", control_seq: 3 },
          current_model: {selection:{model:{deployment:"lab",model:"original"},reasoning_effort:null},availability:{status:"unavailable",reason:"offline"}},
        } };
      }
      if (path.includes("session/select-model/1") || path.includes("session/submit/8")) {
        throw new MuxCallError("outcome_unknown", "transport dropped after dispatch");
      }
      if (path.includes("session/command-status/1") || path.includes("session/message-status/4")) {
        return { target: "sess_r11", body: null };
      }
      return {};
    },
  };

  const controller = new WorkbenchController(mux);
  await controller.selectSession("sess_r11");

  const modelOk = await controller.selectSessionModel({
    model: { deployment: "deepseek", model: "deepseek-chat" },
    reasoning_effort: null,
  });
  assert.equal(modelOk, false, "{ target, body: null } must not report selectSessionModel success");
  assert.equal(controller.store.getSnapshot().sessionModelSelection.model.model, "original");

  const subOutcome = await controller.submitPrompt("Unaccepted turn");
  assert.equal(
    subOutcome.restoreText,
    "Unaccepted turn",
    "{ target, body: null } must restore prompt text rather than falsely reporting acceptance",
  );
  controller.dispose();
});
test("a failed desktop close hook vetoes its attempt and a later request can close", async () => {
  const previous = globalThis.window;
  const win = new EventTarget();
  win.top = win;
  globalThis.window = win;
  try {
    let ack;
    win.__RSI_DESKTOP_INVOKE__ = async payload => {
      const {operation} = JSON.parse(payload);
      if (operation.kind === "close") ack(operation);
    };
    const bridge = new DesktopBridgeClient();
    let drained = 0;
    const removeFailed = bridge.onBeforeClose(async () => { throw Error("Unavailable"); });
    bridge.onBeforeClose(async () => { drained++; });
    const dispose = bridge.bindLifecycle();
    async function request(attempt) {
      const done = new Promise(resolve => { ack = resolve; });
      win.dispatchEvent(new CustomEvent("rsi-native-close", { detail: attempt }));
      return done;
    }
    assert.deepEqual(await request(4), { kind: "close", attempt: 4, ready: false });
    removeFailed();
    assert.deepEqual(await request(5), { kind: "close", attempt: 5, ready: true });
    assert.equal(drained, 2);
    dispose();
  } finally {
    if (previous === undefined) delete globalThis.window;
    else globalThis.window = previous;
  }
});

test("HTTP JSON uses the response text once, including no-body replies and domain failures", async t => {
  const decoded = [];
  t.mock.method(globalThis, "fetch", async path => ({
    ok:path !== "/domain",
    status:path === "/domain" ? 422 : 200,
    text:async () => {
      decoded.push(path);
      if (path === "/lost/mutation") throw new Error("stream cut");
      if (path === "/domain") return '{"reason":"重试"}';
      return path === "/empty" ? "" : '{"greeting":"你好"}';
    },
    arrayBuffer:() => assert.fail("unexpected byte copy"),
  }));
  const mux = new MuxClient();
  assert.deepEqual(await mux.httpCall("/read",{},undefined,false),{greeting:"你好"});
  assert.equal(await mux.httpCall("/empty",{},undefined,false),null);
  await assert.rejects(mux.httpCall("/domain",{},undefined,false), {kind:"domain",detail:{reason:"重试"}});
  await assert.rejects(mux.httpCall("/lost/mutation",{},undefined,false), {kind:"outcome_unknown"});
  assert.deepEqual(decoded,["/read","/empty","/domain","/lost/mutation"]);
});

test("draft commands, projection cursors, and revision conflicts keep model selection in sync", async () => {
  let draftRevision = 0;
  let currentModel = { model: { deployment: "deepseek", model: "deepseek-flash" }, reasoning_effort: "high" };
  let emitSurface;
  const selectRevisions = [];
  const controller = new WorkbenchController({
    connected: true,
    onStatusChange() {},
    close() {},
    subscribe(path, _req, handlers) {
      if (path.includes("/surface-observe/")) emitSurface = handlers.onItem;
      return () => {};
    },
    async call(path, req) {
      if (path.includes("/session/create/")) {
        return {
          creation: { workspace_id: req.workspace_id, session_id: req.session_id },
          draft: {
            revision: draftRevision,
            header: {
              session_id: req.session_id,
              coordinates: { location: { kind: "local" }, path: "/repo" },
              agent_preset_id: "standard",
              fork_origin: null,
            },
          },
        };
      }
      if (path.includes("/session/conversation-history/")) {
        return { target: req.target, body: { entries: [], durable_control_seq: 0, durable_seq: 0, running: false } };
      }
      if (path.includes("/session/model-selection/")) {
        return {
          body: {
            revision: { kind: "draft", revision: draftRevision },
            current_model: { selection: currentModel, availability: { status: "unavailable", reason: "offline" } },
          },
        };
      }
      if (path.includes("/session/execute-command/")) {
        const expected = req.input.expected_revision;
        if (!expected || expected.kind !== "draft" || expected.revision !== draftRevision) {
          throw new MuxCallError("domain", "Domain operation failed: command_revision_conflict", {
            code: "command_revision_conflict",
            expected,
            actual: { kind: "draft", revision: draftRevision },
          });
        }
        draftRevision += 1;
        return { body: { command: req.input.command, request_id: req.input.request_id, outcome: { kind: "draft_changed", revision: draftRevision } } };
      }
      if (path.includes("/session/select-model/")) {
        const expected = req.input.expected_revision;
        selectRevisions.push(expected?.revision);
        if (!expected || expected.kind !== "draft" || expected.revision !== draftRevision) {
          throw new MuxCallError("domain", "Domain operation failed: command_revision_conflict", {
            code: "command_revision_conflict",
            expected,
            actual: { kind: "draft", revision: draftRevision },
          });
        }
        draftRevision += 1;
        currentModel = req.input.selection;
        return { body: { command: "rsi.model-selection.command", request_id: req.input.request_id, outcome: { kind: "draft_changed", revision: draftRevision } } };
      }
      return {};
    },
  });
  try {
    const ws = { id: "ws-1", name: "repo", path: "/repo", location: { kind: "local" } };
    controller.store.setState(s => ({ ...s, workspaces: [ws], activeWorkspaceId: ws.id, activeWorkspace: ws }));
    // 1. User changes permission on an unmaterialized draft (rev 0 -> 1), then switches model.
    assert.equal(await controller.executeSessionCommand("rsi.permission.select", "danger-full-access", null), true);
    const activeId = controller.store.getSnapshot().activeSessionId;
    assert.ok(activeId);
    const observations = observeSession(controller, activeId);
    observations.setScope("draft");

    const nextModel = { model: { deployment: "deepseek", model: "deepseek-v4-pro" }, reasoning_effort: "high" };
    assert.equal(await controller.selectSessionModel(nextModel), true, "model select after permission change must not conflict");
    assert.equal(controller.store.getSnapshot().lastError, null);
    assert.deepEqual(selectRevisions, [1]);

    // 2. Projection stream advances draft revision (e.g. another command or window: rev 2 -> 3).
    draftRevision = 3;
    emitSurface({ target: activeId, source: "projections", body: { cursor: { kind: "draft", revision: 3 }, entries: [] } });
    const thirdModel = { model: { deployment: "deepseek", model: "deepseek-flash" }, reasoning_effort: "low" };
    assert.equal(await controller.selectSessionModel(thirdModel), true);
    assert.equal(controller.store.getSnapshot().lastError, null);
    assert.deepEqual(selectRevisions, [1, 3]);

    // 3. Genuine concurrent race on Host (rev jumped 4 -> 5 without client seeing it yet): reconciles & succeeds.
    draftRevision = 5;
    const fourthModel = { model: { deployment: "deepseek", model: "deepseek-v4-pro" }, reasoning_effort: null };
    assert.equal(await controller.selectSessionModel(fourthModel), true, "concurrent revision conflict must reconcile once");
    assert.equal(controller.store.getSnapshot().lastError, null);
    assert.deepEqual(selectRevisions, [1, 3, 4, 5]);
    observations.dispose();
  } finally {
    controller.dispose();
  }
});

test("draft preset selection tracks latest command revision and reconciles one revision conflict", async () => {
  let draftRevision = 0;
  const presetExpected = [];
  const controller = new WorkbenchController({
    connected: true,
    onStatusChange() {},
    close() {},
    subscribe() { return () => {}; },
    async call(path, req) {
      if (path.includes("/session/create/")) {
        return {
          creation: { workspace_id: req.workspace_id, session_id: req.session_id },
          draft: {
            revision: draftRevision,
            header: {
              session_id: req.session_id,
              coordinates: { location: { kind: "local" }, path: "/repo" },
              agent_preset_id: "standard",
              fork_origin: null,
            },
          },
        };
      }
      if (path.includes("/session/execute-command/")) {
        draftRevision += 1;
        return { body: { command: req.input.command, request_id: req.input.request_id, outcome: { kind: "draft_changed", revision: draftRevision } } };
      }
      if (path.includes("/session/select-preset/")) {
        presetExpected.push(req.input.expected_revision);
        if (req.input.expected_revision !== draftRevision) {
          throw new MuxCallError("domain", "Domain operation failed: command_revision_conflict", {
            code: "command_revision_conflict",
            expected: { kind: "draft", revision: req.input.expected_revision },
            actual: { kind: "draft", revision: draftRevision },
          });
        }
        draftRevision += 1;
        return {
          target: req.target,
          body: {
            revision: draftRevision,
            header: { session_id: req.target, agent_preset_id: req.input.preset_id },
          },
        };
      }
      return {};
    },
  });
  try {
    const ws = { id: "ws-1", name: "repo", path: "/repo", location: { kind: "local" } };
    controller.store.setState(s => ({ ...s, workspaces: [ws], activeWorkspaceId: ws.id, activeWorkspace: ws }));
    await controller.executeSessionCommand("rsi.permission.select", "danger-full-access", null);
    const id = controller.store.getSnapshot().activeSessionId;
    // Caller holds a stale rev 0 from initial mount; controller already knows rev 1.
    assert.deepEqual(
      await controller.selectSessionPreset(id, "chat", { kind: "draft", revision: 0 }),
      { kind: "draft", revision: 2 },
    );
    // Simulate out-of-band advance (rev 2 -> 4): selectSessionPreset reconciles via actual and retries once.
    draftRevision = 4;
    assert.deepEqual(
      await controller.selectSessionPreset(id, "standard", { kind: "draft", revision: 2 }),
      { kind: "draft", revision: 5 },
    );
    assert.deepEqual(presetExpected, [1, 2, 4]);
  } finally {
    controller.dispose();
  }
});
