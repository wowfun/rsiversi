import assert from 'node:assert/strict';
import test from 'node:test';
import { fixtureReply } from '../web-product/service.mjs';
import { verifyFoldTurns, verifyStoredTurns, verifyStreamWarmup } from './conversation-open.mjs';

const prompts = ['first', 'last'];
const [first, reply, last, answer] = prompts.flatMap(text => [
  { role: 'user', text }, { role: 'assistant', text: fixtureReply(text) },
]);

test('committed history can split a pair across pages and include metadata-only pages', async () => {
  const pages = [
    { entries: [answer], next: 12 },
    { entries: [], next: 11 },
    { entries: [first, reply, last] },
  ];
  const reads = [];
  const result = await verifyStoredTurns(prompts, async (before, cursor) => {
    reads.push([before, cursor]);
    return { cursor: 15, ...pages.shift() };
  });
  assert.deepEqual(reads, [[undefined, undefined], [12, 15], [11, 15]]);
  assert.deepEqual(result, { verified_turns: 2, durable_seq: 15 });
});

test('context and prompt notices do not consume seeded positions or excuse a missing message', async () => {
  const notice = kind => ({role:'system',text:'',notice:{kind}});
  const verify = rows => verifyStoredTurns(prompts, async () => ({cursor:15, entries:rows}));
  const context = notice('context');
  const complete = [first,context,notice('system_prompt'),reply,last,context,answer];
  assert.equal((await verify(complete)).verified_turns,2);
  await assert.rejects(verify(complete.filter(entry => entry !== reply)), /conversation/);
  await assert.rejects(verify([...complete,notice('retry')]), /conversation/);
});

test('wrong, duplicated or missing committed messages and invalid cursors fail verification', async () => {
  for (const entries of [[last, answer], [last, answer, first, reply], [first, reply, last, reply],
    [first, reply, last, { ...answer, role: 'user' }], [first, first, reply, last, answer]]) {
    await assert.rejects(verifyStoredTurns(prompts, async () => ({ cursor: 15, entries })), /conversation/);
  }
  for (const second of [{ cursor: 15, next: 12 }, { cursor: 16 }]) {
    const pages = [{ cursor: 15, entries: [last, answer], next: 12 }, { entries: [first, reply], ...second }];
    await assert.rejects(verifyStoredTurns(prompts, async () => pages.shift()), /cursor/);
  }
});

test('folding needs every committed step on both products, including split pages', async () => {
  const turns = ['first', 'middle', 'last'].map((prompt, i) => ({
    prompt, stepReasoning:'inspect ' + i, reasoning:'summary ' + i, reply:'reply ' + i,
    toolName:'read', toolArgs:JSON.stringify({file_path:i + '.ts'}), toolOutput:'L1: ' + i + '\n',
  }));
  const entries = turns.flatMap((turn, i) => [
    {role:'user', text:turn.prompt},
    {role:'assistant', reasoning:turn.stepReasoning, text:''},
    {role:'tool', tool_name:'read', intent_seq:i*4+2, tool_result:{value:{path:i + '.ts'}, is_error:false,
      content:[{type:'text',text:turn.toolOutput}]}},
    {role:'assistant', reasoning:turn.reasoning, text:turn.reply},
  ]);
  async function check(rows, intents = []) {
    const pages = [{cursor:48, entries:rows.slice(6), next:25}, {cursor:48, entries:[], next:22, intents},
      {cursor:48, entries:rows.slice(0,6)}];
    return verifyFoldTurns(turns, async () => pages.shift());
  }
  assert.equal((await check(entries)).verified_turns, turns.length);
  const split = entries.with(6, {...entries[6], turn_id:'t2', effect_id:'e', tool_name:'tool', intent_seq:undefined});
  const intent = {turn_id:'t2', effect_id:'e', name:'read'};
  assert.equal((await check(split, [intent])).verified_reads, turns.length);
  for (const wrong of [[], [{...intent,turn_id:'t1'}], [{...intent,effect_id:'unrelated'}], [{...intent,name:'write'}]]) {
    await assert.rejects(check(split, wrong));
  }
  const reference = entries.map((entry, i) => {
    const index = Math.floor(i / 4);
    if (i % 4 === 1) return {...entry, call:{type:'tool-call', id:'call-'+index, name:'read', arguments:turns[index].toolArgs}};
    if (i % 4 === 2) return {role:'tool', callId:'call-'+index, tool_result:{...entry.tool_result, value:undefined}};
    return entry;
  });
  assert.equal((await check(reference)).verified_turns, turns.length);
  for (const changed of [
    entries.filter(({role}) => role !== 'tool'),
    entries.with(1, {...entries[1],reasoning:''}),
    entries.with(5, entries[1]),
    entries.with(6, entries[2]),
    entries.with(7, {...entries[7],text:turns[1].reply.slice(1)}),
    reference.with(5, {...reference[5],call:reference[1].call}),
    reference.with(6, {...reference[6],callId:'unrelated'}),
    reference.with(6, {...reference[6],tool_result:{...reference[6].tool_result,is_error:true}}),
  ]) await assert.rejects(check(changed));
});

test('stream timing requires exactly one committed warmup in a clean session', async () => {
  const prompt = 'STREAM_ATTACH_WARMUP';
  const warmup = [{ role: 'user', text: prompt }, { role: 'assistant', text: 'Ack: ' }];
  const verify = entries => verifyStreamWarmup(prompt, async () => ({ cursor: 20, entries }));
  await verify(warmup);
  for (const entries of [[], [first, reply, ...warmup], [first, warmup[1]], [warmup[0], reply]]) {
    await assert.rejects(verify(entries));
  }
});
