import assert from "node:assert/strict";
import test from "node:test";
import { createStore } from "../src/kernel/store.ts";
import { orderedTasks, reflectCatalog, reflectLinkedSchedule } from "../src/models/schedule.ts";
import { assembleConversationTurns, projectFoldedChatItems } from "../src/features/conversation/process-folding.ts";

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
  const linked={id:"newly-linked",active:true,due_ms:100};
  const task={reminder:{id:"weekly",active:true,due_ms:200}};
  reflectLinkedSchedule(controller,"one",[linked]);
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
  reflectLinkedSchedule(controller,"one",[linked]);
  assert.equal(getSnapshot(),saved);
  reflectCatalog(controller,orderedTasks(groups,[{...reused,suspended:"workspace_not_found"}]));
  assert.deepEqual(getSnapshot().sessions[0].schedule,{id:"first",title:undefined,workspace:false,due_ms:70_000});
  reflectLinkedSchedule(controller,"one",[]);
  assert.equal(getSnapshot().sessions[0].schedule,undefined);
});

test("the Session's own task wins a tie with a reused Workspace destination in either stream", () => {
  const controller={store:createStore({canArchive:true,sessions:[{sessionId:"one"}]})};
  const mark=()=>controller.store.getSnapshot().sessions[0].schedule;
  const reused={reminder:{id:"workspace",active:true,due_ms:70_000},reused_session_id:"one"};
  const linked={id:"linked",active:true,due_ms:40_000,last_delivery:{available_ms:70_000}};
  reflectCatalog(controller,orderedTasks([],[reused]));
  assert.equal(mark().id,"workspace");
  reflectLinkedSchedule(controller,"one",[linked,{...linked,id:"later-in-page"}]);
  assert.deepEqual(mark(),{id:"linked",title:undefined,due_ms:70_000,workspace:false});
  const saved=controller.store.getSnapshot();
  reflectCatalog(controller,orderedTasks([[{position:{session_id:"one"},reminders:[{rule:linked}]}]],[reused]));
  assert.equal(controller.store.getSnapshot(),saved);
});
