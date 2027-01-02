import assert from "node:assert/strict";
import test from "node:test";
import { setLocale } from "../src/kernel/i18n.ts";
import { SetupController, visibleModes } from "../src/models/setup-store.ts";
import { clientPreferences } from "../src/models/client-preferences.ts";
import { observeSession } from "../src/models/session-observations.ts";
import { WorkbenchController } from "../src/models/session-store.ts";
import { transcript } from "../src/models/conversation-entries.ts";

const revision = n => ({scope_id:"catalog", revision:n});
const system = (id, visibility = "offered") => ({id, visibility, name:id, description:id, source:"system"});
const catalog = {default:"ptc", version:revision(2), legacy_enabled:false, presets:[
  system("ptc"), system("chat"), system("standard","legacy"), system("minimal","hidden"), system("deploy-check","hidden"),
]};

test("the Host classifies system and custom modes independently of coding view", () => {
  const ids = (roster,chat) => visibleModes(roster,"picker",chat).map(row => row.id);
  assert.deepEqual(ids(catalog),["ptc"]);
  assert.deepEqual(ids({...catalog,default:"chat"}),["ptc","chat"]);
  assert.deepEqual(ids(catalog,false),["ptc"]);
  assert.deepEqual(ids({...catalog,legacy_enabled:true},true),["ptc","chat","standard"]);
  for (const id of ["standard","minimal","deploy-check","chat","creator"]) {
    const custom = {...system(id), name:"Private mode", source:"user"};
    assert.equal(visibleModes({...catalog,presets:[custom]},"picker")[0],custom);
  }
  try {
    for (const [locale,labels] of [
      ["en",["Agent Mode","Chat mode","Legacy mode"]],
      ["zh-CN",["智能体模式","聊天模式","传统模式"]],
    ]) {
      setLocale(locale);
      assert.deepEqual(visibleModes({...catalog,legacy_enabled:true},"picker",true).map(row => row.name),labels);
      assert.equal(catalog.presets[0].name,"ptc");
    }
  } finally { setLocale("en"); }
});

test("only Settings exposes mode sources that cannot start a Session", () => {
  const broken = {...system("notes"), source:"user", broken:"Invalid preset source"};
  const roster = {...catalog,presets:[...catalog.presets,broken]};
  assert.deepEqual(visibleModes(roster,"picker").map(row => row.id), ["ptc"]);
  assert.equal(visibleModes(roster,"settings").at(-1),broken);
});

test("the hero, hint and menu share one read and reuse the Host revision after each edit", async () => {
  const calls = [];
  const setup = new SetupController({async call(path, request) {
    calls.push(request);
    if (path.endsWith("/agent-presets/list/3/read")) return catalog;
    if (path.endsWith("/agent-presets/set-legacy/1/mutation")) return revision(4);
    assert(path.endsWith("/settings/set_fields/2/mutation"));
    return {...revision(3),value:{default:"notes"}};
  }});
  await Promise.all([setup.readAgentPresets(), setup.readAgentPresets()]);
  const current = await setup.readAgentPresets();
  await setup.setDefaultPreset("notes", current.version);
  await setup.setLegacy(true, setup.presetRoster.getSnapshot().version);
  assert.deepEqual(await setup.readAgentPresets(), {...catalog,default:"notes",version:revision(4),legacy_enabled:true});
  assert.deepEqual(calls, [{}, {namespace:"rsi.agent-presets",expected:revision(2),fields:{default:"notes"}},
    {enabled:true,version:revision(3)}]);
});

test("a late list refreshes mode sources without rolling back a newer choice or visibility", async () => {
  const listed = Promise.withResolvers();
  let reads = 0;
  const setup = new SetupController({async call(path) {
    if (path.endsWith("/agent-presets/list/3/read")) return ++reads === 1 ? catalog : listed.promise;
    if (path.endsWith("/agent-presets/set-legacy/1/mutation")) return revision(4);
    return {...revision(3),value:{default:"notes"}};
  }});
  await setup.readAgentPresets();
  const pending = setup.readAgentPresets(true);
  await setup.setDefaultPreset("notes",revision(2));
  await setup.setLegacy(true,revision(3));
  const presets = [...catalog.presets,{id:"notes",source:"user",name:"Revised"}];
  listed.resolve({...catalog,presets});
  assert.deepEqual(await pending, {default:"notes",version:revision(4),legacy_enabled:true,presets});
  assert.equal(await setup.readAgentPresets(),await pending);
  assert.equal(reads,2);
});

test("late mode receipts cannot replace a later revision or cross Settings scopes", async () => {
  for (const version of [revision(4),{scope_id:"replacement",revision:1}]) {
    const receipt = Promise.withResolvers();
    const fresh = {...catalog,default:"notes",legacy_enabled:true,version};
    let reads = 0;
    const setup = new SetupController({async call(path) {
      if (path.endsWith("/agent-presets/list/3/read")) return ++reads === 1 ? catalog : fresh;
      return receipt.promise;
    }});
    await setup.readAgentPresets();
    const update = setup.setDefaultPreset("chat",catalog.version);
    await setup.readAgentPresets(true);
    receipt.resolve({...revision(3),value:{default:"chat"}});
    await update;
    assert.equal(setup.presetRoster.getSnapshot(),fresh);
  }
});

test("a roster from a disconnected Host cannot replace the live one", async () => {
  const deferred = Promise.withResolvers();
  let reads = 0;
  const setup = new SetupController({async call() { return ++reads === 1 ? deferred.promise : catalog; }});
  const first = setup.readAgentPresets();
  setup.forgetPresets();
  await setup.readAgentPresets();
  deferred.resolve({...catalog,default:"stale"});
  await first;
  assert.equal(setup.presetRoster.getSnapshot().default,"ptc");
});

const web = {submit_key:"enter", busy_submit:"queue"};
test("opening Chat or presetless imported history enables Chat once, preserving explicit opt-outs", async t => {
  for (const [selected, imported, enabled, shouldSave] of [
    ["chat",false,undefined,true],[undefined,true,undefined,true],["ptc",true,undefined,false],
    [undefined,false,undefined,false],["chat",false,false,false],[undefined,true,false,false],["chat",false,true,false],
  ]) {
    let onItem;
    const writes = [];
    const controller = new WorkbenchController({
      onStatusChange() {}, close() {},
      subscribe(_path,_request,handler) { onItem = handler.onItem; return () => {}; },
      async call(_path,request) {
        writes.push(request.fields);
        return {...revision(2),value:{web, ...request.fields}};
      },
    },{...revision(1),value:{web,chat_enabled:enabled}});
    t.after(() => controller.dispose());
    const entries = transcript(Array(150).fill({imported:imported ? {source:"deepseek"} : undefined}));
    controller.store.setState(s => ({...s,activeSessionId:"one",entries}));
    const view = observeSession(controller, "one");
    view.setScope("published");
    for (const fact_seq of [150,151]) onItem({target:"one",source:"projections",body:{
      cursor:{kind:"durable",control_seq:2,fact_seq}, selected_preset:selected ?? null, has_imported_exchange:imported, entries:[],
    }});
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(writes, shouldSave ? [{chat_enabled:true}] : []);
    view.dispose();
  }
});

test("an explicit Chat opt-out wins during initial preference loading and queued saves", async () => {
  const writes = [];
  let observe;
  const prefs = clientPreferences({
    subscribe(_path, _request, handler) { observe = handler.onItem; return () => {}; },
    async call(_path, request) {
      writes.push(request.fields);
      return {...revision(request.expected.revision + 1),value:{web,...request.fields}};
    },
  },assert.fail);
  prefs.connect();
  prefs.rememberChat();
  observe({...revision(1),value:{web,chat_enabled:false}});
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(writes,[]);
  observe({...revision(2),value:{web}});
  await Promise.all([prefs.setChatEnabled(false), prefs.rememberChat()]);
  assert.deepEqual(writes,[{chat_enabled:false}]);
  assert.equal(prefs.store.getSnapshot().chat_enabled,false);
  prefs.disconnect();
});

test("preset observation and paged history may arrive in either order without guessing imports",async t=>{
  for (const imported of [true,false]) for (const historyFirst of [true,false]) {
    const writes=[];
    let emit;
    const controller=new WorkbenchController({
      onStatusChange(){}, close(){},
      subscribe(_path,_request,handler){emit=handler.onItem;return ()=>{};},
      async call(_path,request){
        writes.push(request.fields);
        return {...revision(2),value:{web,...request.fields}};
      },
    },{...revision(1),value:{web}});
    t.after(()=>controller.dispose());
    controller.store.setState(s=>({...s,activeSessionId:"one"}));
    const view=observeSession(controller,"one");
    view.setScope("published");
    const surface=()=>emit({target:"one",source:"projections",body:{
      cursor:{kind:"durable",control_seq:2,fact_seq:501},selected_preset:null,has_imported_exchange:imported,entries:[],
    }});
    const history=()=>controller.store.setState(s=>({...s,entries:transcript(Array(150).fill({}))}));
    if(historyFirst) history();
    controller.observeCommandRevision("one",{kind:"durable",control_seq:2});
    assert.deepEqual(writes,[]);
    surface();
    if(!historyFirst) history();
    view.dispose();
    emit({target:"one",source:"projections",body:{
      cursor:{kind:"durable",control_seq:3,fact_seq:502},selected_preset:"chat",has_imported_exchange:true,entries:[],
    }});
    await new Promise(resolve=>setImmediate(resolve));
    assert.deepEqual(writes,imported?[{chat_enabled:true}]:[]);
  }
});
