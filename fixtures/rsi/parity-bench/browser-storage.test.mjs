import assert from 'node:assert/strict';
import test from 'node:test';
import { browserFields } from './browser-storage.mjs';

test('browser census distinguishes durable keys, nested data and tab lifetime', () => {
  const snapshot = {
    cookies:[{expires:-1, value:'private'}, {expires:123, value:'private'}],
    origins:[{
      localStorage:[{name:'private', value:'plain'}, {name:'other', value:'{"x":[{"a":1},{"a":2}]}'}],
      indexedDB:[{stores:[{records:[{value:{y:1}}, {value:{y:2, z:{s:'private'}}}]}]}],
    }],
  };
  const report = browserFields(snapshot, {
    session:[{value:'{"private":1}'}, {value:'{literal'}],
    files:[{value:'{"bindings":{"private":"A"}}'}], unsupported:0,
  });
  assert.deepEqual(report, {
    fields:13, opfs:3, unsupported:0, local:4, persistent_cookies:1, indexed:5, records:2, encoded:0,
    session:3, session_cookies:1,
  });
  assert(!JSON.stringify(report).includes('private'));
});

test('unreadable structured values cannot pass as an empty store', () => {
  const empty = {cookies:[], origins:[]};
  const storage = {session:[], files:[], unsupported:0};
  assert.equal(browserFields(empty, storage).fields, 0);
  assert.equal(browserFields(empty, {...storage, unsupported:1}).fields, 'unknown');
  const records = [{valueEncoded:{b:'encoded data'}}];
  const origins = [{localStorage:[], indexedDB:[{stores:[{records}]}]}];
  assert.equal(browserFields({cookies:[], origins}, storage).fields, 'unknown');
});
