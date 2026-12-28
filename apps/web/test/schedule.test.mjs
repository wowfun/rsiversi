import assert from "node:assert/strict";
import test from "node:test";
import { createStore } from "../src/kernel/store.ts";
import { orderedTasks, reflectCatalog, reflectLinkedSchedule, sameReminder } from "../src/models/schedule.ts";
import { observeSession } from "../src/models/session-observations.ts";
import { assembleConversationTurns, projectFoldedChatItems } from "../src/features/conversation/process-folding.ts";

test("a linked reminder keeps its edit base across page replacements until its rule changes", () => {
  const rule={id:"daily",prompt:"Review",active:true,consumed:false,anchor_ms:60_000,due_ms:120_000,
    recurrence:{kind:"weekly",time:"09:00",time_zone:"UTC",weekdays_mask:31},
    last_delivery:{message_id:"first",delivered_ms:60_000,available_ms:120_000}};
  assert(sameReminder(rule,structuredClone(rule)));
  for (const edit of [{prompt:"Revised"},{anchor_ms:30_000},{new_session_interval_secs:60},
    {recurrence:{...rule.recurrence,weekdays_mask:127}},{recurrence:{kind:"once"}},
    {last_delivery:{...rule.last_delivery,message_id:"second"}}]) {
    assert(!sameReminder(rule,{...rule,...edit}));
  }
});

test("only settled creation results expose task links in folded Turns", () => {
  const task={id:"created",title:"After the release",due_ms:61_000};
  const tool=(id,value,isError=false)=>({
    id,turnId:"one",role:"tool",toolName:"schedule_create",text:"",toolResult:{value},isError,
  });
  const turns=assembleConversationTurns([
    tool("failed",{status:"created_armed",task},true),
    tool("unknown",{status:"persistence_unknown",request_id:"pending"}),
    tool("saved",{status:"created_armed",task}),
    {id:"reply",turnId:"one",role:"assistant",text:"Added."},
  ]);
  const policy={viewMode:"compact",collapseTiming:"immediate",foldedReplies:"final"};
  const items=running=>projectFoldedChatItems(turns,policy,new Map(),{lastTurnRunning:running});
  assert(!items(true).some(row=>row.tail?.schedules));
  assert.deepEqual(items(false).find(row=>row.tail?.schedules).tail.schedules,[{...task,armed:true}]);
});

test("one chronological list interleaves pages and workspace tasks after delivery cooldowns", () => {
  const group=(id,due_ms)=>({position:{session_id:id},reminders:[{rule:{id,due_ms,active:true}}]});
  const pages=[[group("late",300)], [group("soon",100),group("tie",200)]];
  const delayed={reminder:{id:"delayed",due_ms:50,active:true},last_delivery:{available_ms:250}};
  const ready={reminder:{id:"next",due_ms:150,active:true}};
  const tied={reminder:{id:"tied",due_ms:200,active:true}};
  const tasks=orderedTasks(pages,[delayed,ready,tied]);
  assert.deepEqual(tasks.map(t=>t.rule.id),["soon","next","tie","tied","delayed","late"]);
  assert.equal(tasks[4].nextRun,250);
  assert.equal(tasks[4].rule,delayed.reminder);
  assert.equal(pages[0][0].reminders[0].rule.id,"late");
});

test("Workspace updates respect newer Session reminders while linked pages are arriving", () => {
  const controller={store:createStore({canArchive:true,sessions:[{sessionId:"one"},{sessionId:"two"}]})};
  const {getSnapshot}=controller.store;
  const linked={id:"newly-linked",workspace:false,due_ms:100};
  const task={reminder:{id:"weekly",active:true,due_ms:200}};
  reflectLinkedSchedule(controller,"one",linked);
  const live=getSnapshot();
  reflectCatalog(controller,orderedTasks([],[task]),[]);
  assert.equal(getSnapshot(),live);
  const reused={...task,reused_session_id:"one"};
  reflectCatalog(controller,orderedTasks([],[reused]),[task]);
  assert.equal(getSnapshot(),live);
  const moved={...reused,reused_session_id:"two"};
  reflectCatalog(controller,orderedTasks([],[moved]),[reused]);
  assert.equal(getSnapshot().sessions[0],live.sessions[0]);
  assert.equal(getSnapshot().sessions[1].schedule.id,"weekly");
  const held={...moved,archived:true};
  reflectCatalog(controller,orderedTasks([],[held]),[moved]);
  assert.equal(getSnapshot().sessions[1].schedule,undefined);
  reflectCatalog(controller,orderedTasks([],[moved]),[held]);
  assert.equal(getSnapshot().sessions[1].schedule.id,"weekly");
  reflectCatalog(controller,[],[moved]);
  assert.equal(getSnapshot().sessions[1].schedule,undefined);
  assert.equal(getSnapshot().sessions[0],live.sessions[0]);
  reflectCatalog(controller,[]);
  assert.equal(getSnapshot().sessions[0].schedule,undefined);
});

test("clock marks reflect the earliest eligible task, its source and its explicit title", () => {
  const controller={store:createStore({canArchive:true,sessions:[{sessionId:"one"},{sessionId:"two"}]})};
  const {getSnapshot}=controller.store;
  const linked={id:"first",active:true,prompt:"private instruction",due_ms:61_000,last_delivery:{available_ms:70_000}};
  const reused={reminder:{id:"second",title:"Report",active:true,due_ms:68_000},reused_session_id:"one"};
  const groups=[[{position:{session_id:"one"},reminders:[{rule:linked}]}]];
  reflectCatalog(controller,orderedTasks(groups,[reused]));
  const saved=getSnapshot();
  const mark=saved.sessions[0].schedule;
  assert.deepEqual(mark,{id:"second",workspace:true,title:"Report",due_ms:68_000});
  assert(!saved.sessions[1].schedule);
  reflectLinkedSchedule(controller,"one",{id:"first",workspace:false,due_ms:70_000});
  assert.equal(getSnapshot(),saved);
  reflectCatalog(controller,orderedTasks(groups,[{...reused,suspended:"workspace_not_found"}]));
  assert.deepEqual(getSnapshot().sessions[0].schedule,{id:"first",title:undefined,workspace:false,due_ms:70_000});
  reflectLinkedSchedule(controller,"one",undefined);
  assert.equal(getSnapshot().sessions[0].schedule,undefined);
});

test("the Session's own task wins a tie with a reused Workspace destination in either stream", () => {
  const controller={store:createStore({canArchive:true,sessions:[{sessionId:"one"}]})};
  const mark=()=>controller.store.getSnapshot().sessions[0].schedule;
  const reused={reminder:{id:"workspace",active:true,due_ms:70_000},reused_session_id:"one"};
  const linked={id:"linked",active:true,due_ms:40_000,last_delivery:{available_ms:70_000}};
  reflectCatalog(controller,orderedTasks([],[reused]));
  assert.equal(mark().id,"workspace");
  reflectLinkedSchedule(controller,"one",{id:"linked",workspace:false,due_ms:70_000});
  assert.deepEqual(mark(),{id:"linked",due_ms:70_000,workspace:false});
  const saved=controller.store.getSnapshot();
  reflectCatalog(controller,orderedTasks([[{position:{session_id:"one"},reminders:[{rule:linked}]}]],[reused]));
  assert.equal(controller.store.getSnapshot(),saved);
});

test("a captured Session clock clears on hold and resolves equal catalog times like the Host", () => {
  const stale={id:"previous",workspace:false,due_ms:70_000};
  const store=createStore({canArchive:true,sessions:[{sessionId:"one",schedule:stale}]});
  let channel;
  const subscription=observeSession({store, observeCommandRevision(){}, mux:{
    subscribe(_path, _request, callbacks){channel=callbacks; return () => {};},
  }}, "one");
  subscription.setScope("published");
  const emit=(seq,value)=>channel.onItem({target:"one",source:"projections",body:{
    cursor:{kind:"durable",control_seq:seq,fact_seq:1},
    entries:[{producer:"rsi.schedule.next",content:{kind:"value",value}}],
  }});
  const mark=()=>store.getSnapshot().sessions[0].schedule;
  emit(1,null);
  assert.equal(mark(),undefined);
  const current={id:"a",workspace:false,due_ms:75_000,title:"Automatic"};
  emit(2,current);
  assert.deepEqual(mark(),current);
  const groups=[[{position:{session_id:"one"},reminders:[
    {rule:{id:"before-in-list",active:true,due_ms:75_000}},
    ...["b","a"].map(id=>({rule:{
      id, title:"Automatic", active:true, due_ms:50_000, last_delivery:{available_ms:75_000},
    }})),
  ]}]];
  const saved=store.getSnapshot();
  reflectCatalog({store},orderedTasks(groups,[]));
  assert.equal(store.getSnapshot(),saved);
  emit(3,null);
  assert.equal(mark(),undefined);
  subscription.dispose();
});
