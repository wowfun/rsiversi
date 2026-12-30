import assert from 'node:assert/strict';
import {test} from 'node:test';
import {fixtureCalls, verifySettled} from './fixture-tools.mjs';

const tools = [{name:'ask_user'}, {name:'run_code', parameters:{$defs:{read:{}}}}];
const script = {calls:[{name:'ask_user', input:{}}, {name:'read', input:{path:'note.txt'}}]};

for (const reference of [false, true]) {
  test('settle mixed operations by call identity (' + (reference ? 'reference' : 'native') + ')', async () => {
    const calls = fixtureCalls(tools, script, 'fixture', reference);
    const [direct, program] = calls;
    assert.equal(direct.name, 'ask_user');
    assert.equal(program.name, 'run_code');
    let observed;
    const invoke = new (async function(){}).constructor('tools', 'inspect',
      (reference ? '' : 'return ') + program.input.code);
    const result = await invoke({read:async args => {
      assert.equal(args.path, 'note.txt');
      return {is_error:false};
    }}, output => { observed = output; });
    const id = reference ? 'tool_use_id' : 'tool_call_id';
    const items = [{[id]:program.id, content:result ?? observed}, {[id]:direct.id, content:'ok'}];
    verifySettled(calls, items);
    assert.throws(() => verifySettled(calls, items.slice(0, 1)), /incomplete/);
    assert.throws(() => verifySettled(calls, [items[0], items[0]]), /missing fixture/);
    assert.throws(() => verifySettled(calls, [items[0], {...items[1], is_error:true}]), /failed/);
    items[0].content = 'UNKNOWN_TOOL';
    assert.throws(() => verifySettled(calls, items));
    items[0].content = 'returned without calling the SDK';
    assert.throws(() => verifySettled(calls, items), /nested settlement/);
  });
}
test('missing SDK and hidden bindings are unavailable', () => {
  assert.throws(() => fixtureCalls(tools.slice(0,1), script, 'x'), /unavailable/);
  assert.throws(() => fixtureCalls(tools, {name:'write', input:{}}, 'x'), /unavailable/);
});
