import assert from 'node:assert/strict';
import test from 'node:test';
import { fixtureUsage, reviewedToolReply } from '../web-product/service.mjs';
import { messagesProvider, scaleSeed } from './messages-provider.mjs';

test('a visual turn completes only after its offered tool returns successfully', async t => {
  const seed = 'send the notes';
  const tool = {name:'present', input:{files:[{path:'notes.txt'}]}};
  const held = 'wait before presenting';
  let edits = 0;
  const provider = await messagesProvider(held, {seed, tool, onToolResult() { edits++; }});
  t.after(() => provider.close());
  const send = (content, tools = []) => fetch(provider.origin + '/v1/messages', {
    method:'POST', body:JSON.stringify({messages:[{role:'user', content}], tools}),
  });
  const events = async response => {
    assert.equal(response.status, 200);
    const frames = (await response.text()).split('\n').filter(line => line.startsWith('data: '));
    const data = frames.map(line => JSON.parse(line.slice(6)));
    assert.equal(data[0].message.usage.input_tokens, fixtureUsage.prompt_tokens);
    assert.equal(data[0].message.usage.cache_read_input_tokens, fixtureUsage.prompt_tokens_details.cached_tokens);
    assert.equal(data.at(-2).usage.output_tokens, fixtureUsage.completion_tokens);
    return data;
  };
  const response = await send(held);
  provider.release();
  const ordinary = await events(response);
  assert.equal(ordinary[1].content_block.type, 'text');
  assert.equal(ordinary.at(-2).delta.stop_reason, 'end_turn');
  assert.equal((await send(seed)).status, 400);
  const first = await events(await send(seed, [{name:tool.name}]));
  const call = first[1].content_block;
  assert.equal(call.type, 'tool_use');
  assert.equal(call.name, tool.name);
  assert.deepEqual(JSON.parse(first[2].delta.partial_json), tool.input);
  assert.equal(first.at(-2).delta.stop_reason, 'tool_use');
  const result = {type:'tool_result', tool_use_id:call.id, content:'done'};
  for (const invalid of [{...result, is_error:true}, {...result, content:'UNKNOWN_TOOL'}]) {
    assert.equal((await send([invalid])).status, 400);
  }
  const other = await events(await send([{...result, tool_use_id:'other'}]));
  assert.notEqual(other[2].delta.text, reviewedToolReply);
  assert.equal(edits, 0, 'a failed or unrelated result must leave the workspace untouched');
  const last = await events(await send([result]));
  assert.equal(edits, 1);
  assert.equal(last[2].delta.text, reviewedToolReply);
  assert.equal(last.at(-2).delta.stop_reason, 'end_turn');
  assert.deepEqual(provider.requests, [held, seed, 'auxiliary', 'tool-result']);
});

test('a delegated reply can wait for the initial review without blocking that review', async t => {
  const {promise, resolve} = Promise.withResolvers();
  const provider = await messagesProvider(undefined, {
    seed:'review', tool:{name:'subagent'}, children:[{prompt:'inspect', answer:promise}],
  });
  t.after(() => provider.close());
  const send = content => fetch(provider.origin + '/v1/messages', {
    method:'POST', body:JSON.stringify({messages:[{role:'user', content}], tools:[{name:'subagent'}]}),
  });
  const start = await send('review');
  const id = (await start.text()).match(/"id":"(fixture-tool-[0-9-]+)"/)[1];
  const child = await send('inspect');
  const parent = await send([{type:'tool_result', tool_use_id:id, content:'started'}]);
  assert((await parent.text()).includes(reviewedToolReply));
  resolve('inspection complete');
  assert((await child.text()).includes('inspection complete'));
  assert.deepEqual(provider.requests, ['review', 'inspect', 'tool-result']);
});

test('scale seeding ignores quoted prompts and injected context after a read', () => {
  const seed = 'FOLD_SEED_TURN_007: stage';
  const search = 'History Session 0040 — FTS_SEED_0040: inspect';
  const input = {role:'user',content:seed};
  const context = {role:'user',content:'workspace'};
  const tools = [{type:'function',function:{name:'read'}}];
  for (const text of [seed, search, 'REVOKED_SCOPE_SEED']) {
    assert.equal(scaleSeed({messages:[{role:'user',content:text}, context], tools}), text);
  }
  assert.equal(scaleSeed({messages:[input, {role:'assistant',tool_calls:[{}]}, {role:'tool'}, context], tools}), seed);
  assert.equal(scaleSeed({messages:[input, {role:'user', content:'Summarize the transcript'}]}), '');
  assert.equal(scaleSeed({messages:[input, {role:'assistant',content:'done'}, context], tools}), '');
  assert.equal(scaleSeed({messages:[{role:'user', content:[{type:'text',text:'STREAM_100K_ROUND_3'}]}]}), 'STREAM_100K_ROUND_3');
});
