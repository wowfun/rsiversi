import assert from 'node:assert/strict';
import test from 'node:test';
import {observeJsonStream, observeModelSocket} from './model-stream-probe.mjs';

test('only complete conversation records on the observed subscription count', () => {
  const totals = {pages:0,records:0,text_records:0,fact_heads:0};
  const calls = [];
  const probe = observeModelSocket(totals, path => calls.push(path));
  const path = '/api/v2/fixture/session/surface-observe/11/stream';
  probe.sent({payload:'01:3:' + path + '\n{"input":{"chat":{"control_seq":0,"fact_seq":0}}}'});
  assert.deepEqual(calls, [path]);
  const page = JSON.stringify({source:'model',body:{effect_id:'a',purpose:'conversation',index:0,offset:0,after_seq:7,encoded_bytes:43,records:[{k:'text'}]}});
  const receive = payload => probe.received({payload});
  receive('85:4:0\n' + page);
  receive('85:3:0\n' + page.replace('model','history'));
  receive('85:3:0\n' + page.replace('conversation', 'title'));
  receive('90:85:3:0\n' + page.slice(0, 10));
  receive('91:3\n' + page.slice(10, 17));
  assert.equal(totals.pages, 0);
  receive('92:3\n' + page.slice(17));
  const next = JSON.parse(page);
  delete next.body.after_seq;
  next.body.offset = 1;
  receive('85:3:0\n' + JSON.stringify(next));
  next.body.after_seq = 7;
  assert.throws(() => receive('85:3:0\n' + JSON.stringify(next)));
  assert.throws(() => receive('85:3:2\n' + page), /binary attachment/);
  receive('88:3\n');
  receive('85:3:0\n' + page);
  assert.deepEqual(totals, {pages:2,records:2,text_records:2,fact_heads:1});
});

test('JSON stream observation checks the opening request body and scopes items to one socket', () => {
  const pages = [];
  const probe = () => observeJsonStream(
    (path, body) => path === '/observe' && JSON.parse(body).workspace_id === 'chosen',
    json => pages.push(JSON.parse(json).body),
  );
  const socket = probe();
  socket.sent({payload:'01:4:/observe\n{"workspace_id":"chosen"}'});
  socket.sent({payload:'01:5:/observe\n{"workspace_id":"other"}'});
  socket.received({payload:'85:5:0\n{"body":0}'});
  probe().received({payload:'85:4:0\n{"body":0}'});
  socket.received({payload:Buffer.from([0x8a, 0, 0, 0, 4, 0xff])});
  socket.received({payload:'85:4:0\n{"body":1}'});
  assert.deepEqual(pages, [1]);
});
