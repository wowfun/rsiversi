import assert from "node:assert/strict";
import test from "node:test";
import {WorkbenchController} from "../src/models/session-store.ts";
import {requestStage} from "../src/models/model-requests.ts";

test("a paged request joins its live silent Tool call and reads exact evidence only on demand", async () => {
  let observe;
  const reads = [];
  const head = {turn_id:"one",effect_id:"call"};
  const intent = {...head, seq:11, timestamp_ms:100, intent_seq:11, purpose:"conversation", model:"fixture"};
  const start = {...head, seq:12, timestamp_ms:101, started_seq:12};
  const controller = new WorkbenchController({
    connected:true, onStatusChange:() => () => {}, close() {},
    subscribe(path, _, handlers) {
      if (path.includes("/session/surface-observe/")) observe = handlers.onItem;
      return () => {};
    },
    async call(path,{target,input}={}) {
      if (path.includes("/session/conversation-history/")) {
        return {target,body:{entries:[],durable_seq:12,durable_control_seq:1,
          ...(input.before ? {model_requests:[intent]} : {model_requests:[start],next_before_seq:12})}};
      }
      if (path.includes("/session/evidence/1/read")) {
        reads.push(input);
        return {target,body:{intent_seq:11,section:input.section,content:{availability:"available",text:"exact",start:0,total_bytes:5}}};
      }
      return {body:[]};
    },
  });
  try {
    await controller.selectSession("s");
    const rows = () => controller.store.getSnapshot().modelRequests;
    assert.deepEqual(rows(),[start]);
    const emit = fact => observe({source:"history",target:"s",body:{kind:"fact",durable_fact_seq:fact.seq,fact}});
    emit({...head,seq:13,timestamp_ms:133,type:"model_attempt_settled",purpose:"conversation",
      attempt:{v:2,records:[
        {k:"tool_args",i:0,t0:7,s:['{"path":"test"}']},
        {k:"event",t:31,e:{type:"usage",usage:{input_tokens:21,output_tokens:8}}},
        {k:"event",t:32,e:{type:"finished",reason:"tool_calls"}},
      ]}});
    assert.equal(controller.store.getSnapshot().entries.length,0);
    await controller.loadEarlierHistory();
    assert.deepEqual(rows(),[{...intent,started_seq:12,settled_seq:13,first_output_ms:7,elapsed_ms:32,
      finish_reason:"tool_calls",tokens:{input_tokens:21,output_tokens:8}}]);
    const prepared = {type:"model_intent",turn_id:"two",effect_id:"call",seq:14,timestamp_ms:140,
      purpose:{kind:"conversation"},snapshot:{deployment_id:"second",model:"fixture"},
      evidence:{availability:"available",system:{text:"private instruction"}}};
    emit(prepared);
    emit({type:"model_started",turn_id:"two",effect_id:"call",seq:15,timestamp_ms:141});
    emit({type:"model_attempt_settled",turn_id:"two",effect_id:"call",purpose:"conversation",seq:16,timestamp_ms:149,
      attempt:{v:2,scheduled_retry:{effect_id:"next",number:1,delay_ms:500},records:[
        {k:"event",t:8,e:{type:"failed",error:{kind:"timeout",safe_summary:"Timed out",provider_code:"private detail"}}},
      ]}});
    assert.equal(rows().length,2);
    assert.equal(rows()[1].intent_seq,14);
    assert.equal(rows()[1].first_output_ms,undefined);
    assert.equal(rows()[1].failure.safe_summary,"Timed out");
    assert.deepEqual(rows()[1].retry,{effect_id:"next",number:1,delay_ms:500});
    assert.doesNotMatch(JSON.stringify(rows()),/private/);
    assert.deepEqual(reads,[]);
    const signal = new AbortController().signal;
    assert.equal((await controller.requestEvidence(11,"system",signal)).text,"exact");
    assert.deepEqual(reads,[{intent_seq:11,section:"system",tool_summary:false,offset:0,maximum_bytes:262144}]);
    await assert.rejects(controller.requestEvidence(14,"system",signal));
  } finally {
    controller.dispose();
  }
});

test("history keeps the request but omits usage that JavaScript cannot represent exactly", async t => {
  const settled = {seq:3, turn_id:"t", effect_id:"e", timestamp_ms:33, settled_seq:3, purpose:"conversation"};
  const controller = new WorkbenchController({
    connected:false, onStatusChange:() => () => {}, close() {},
    async call(path,{target}) {
      if (!path.includes("/session/conversation-history/")) return {body:[]};
      return {target, body:{durable_seq:3, durable_control_seq:0, entries:[],
        model_requests:[{...settled, tokens:{input_tokens:Number.MAX_SAFE_INTEGER, output_tokens:1}}]}};
    },
  });
  t.after(() => controller.dispose());
  await controller.selectSession("s");
  assert.deepEqual(controller.store.getSnapshot().modelRequests, [settled]);
});

test("manual compaction carries its real trigger without fabricating a Turn or saving source spans", () => {
  const row = requestStage({type:"manual_compaction",effect_id:"summary",event:{
    stage:"prepared",snapshot:{deployment_id:"offline",model:"fixture"},evidence:{availability:"unavailable",reason:"budget"},
    plan:{trigger:{kind:"manual"},original_bytes:2012,through_seq:48,sources:["omitted"]},
  }},49,200);
  assert.equal(row.intent_seq,49);
  assert.equal(row.turn_id,undefined);
  assert.equal(row.purpose,"context_compaction");
  assert.equal(row.unavailable,"budget");
  assert.deepEqual(row.compaction,{trigger:{kind:"manual"},original_bytes:2012,through_seq:48});
  assert.equal(requestStage({type:"manual_compaction",effect_id:"summary",event:{stage:"installed"}},52,220),undefined);
});

test("live triggers and child outcomes use recorded metadata instead of message text", async t => {
  const {turnTrigger} = await import("../src/features/conversation/recorded-notice.ts");
  const {assembleConversationTurns} = await import("../src/features/conversation/process-folding.ts");
  let publish;
  const controller = new WorkbenchController({
    connected:true,onStatusChange:()=>()=>{},close() {},
    subscribe(path,_,handlers) {
      if (path.includes("/session/surface-observe/")) publish = handlers.onItem;
      return () => {};
    },
    async call(path,{target}={}) {
      return path.includes("/session/conversation-history/")
        ? {target,body:{durable_control_seq:0,durable_seq:0,entries:[],running:false}}
        : {body:[]};
    },
  });
  t.after(() => controller.dispose());
  await controller.selectSession("one");
  let seq = 0;
  for (const [input,expected] of [
    [{type:"command",source:{command:"rsi.schedule.run"}},"schedule"],
    [{type:"continuation",source:{domain:{id:"rsi.schedule"}}},"schedule"],
    [{type:"continuation",source:{domain:{id:"rsi.goal"}}},"goal"],
    [{type:"continuation",source:{domain:{id:"unrecognized"}}},"continuation"],
    [{type:"agent"},"agent"],
    [{type:"completion",outcome:{status:"completed"}},"completion"],
    [{type:"completion",outcome:{status:"failed"}},"completion_failed"],
    [{type:"completion",outcome:{status:"cancelled"}},"completion_cancelled"],
    [{type:"application",attribution:{source:{kind:"tool-jobs"}}},"job"],
    [{type:"application",attribution:{source:{kind:"schedule"}}},"schedule"],
    [{type:"application",attribution:{source:{kind:"team-message"}}},"team"],
    [{type:"application",attribution:{source:{kind:"plugin"}}},"plugin"],
    [{type:"application",attribution:{source:{kind:"webhook",provider:"github"}}},"github"],
    [{type:"application",attribution:{source:{kind:"webhook"}}},"webhook"],
    [{type:"application",attribution:{source:null}},"application"],
  ]) {
    const turn_id = "turn-" + ++seq;
    const fact = {seq,type:"input_message_claimed",timestamp_ms:seq,turn_id,source:input,
      content:[{type:"text",text:"Background job failed and cancelled"}]};
    publish({source:"history",target:"one",body:{kind:"fact",fact}});
    const entry = controller.store.getSnapshot().entries.at(-1);
    assert.deepEqual(entry.notice,{kind:"context",source:expected});
    assert.equal(entry.text,"");
    assert(turnTrigger(entry));
    assert.equal(assembleConversationTurns([entry])[0].triggerEntry,entry);
  }
});

test("retry transitions follow the scheduled effect in the same Turn", async () => {
  const {liveRetry} = await import("../src/features/conversation/running-status.ts");
  const failed = {turn_id:"one",effect_id:"a",settled_seq:3,retry:{number:1,effect_id:"b",delay_ms:1000}};
  const attempt = {turn_id:"one",effect_id:"b",started_seq:4};
  assert.equal(liveRetry([failed]).waiting,true);
  assert.equal(liveRetry([failed,attempt]).waiting,false);
  assert.equal(liveRetry([failed,{...attempt,settled_seq:5}]),undefined);
  assert.equal(liveRetry([failed,{...attempt,turn_id:"two"}]),undefined);
});
