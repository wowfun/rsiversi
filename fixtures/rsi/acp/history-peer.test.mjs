import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {tmpdir} from 'node:os';
import {Readable, Writable} from 'node:stream';
import test from 'node:test';
import {fileURLToPath} from 'node:url';
import {ClientSideConnection, ndJsonStream, PROTOCOL_VERSION} from '@agentclientprotocol/sdk';

test('the history peer returns distinct session markers outside the checkout', async t => {
  const cwd = tmpdir();
  const child = spawn(process.execPath,[fileURLToPath(new URL('./history-peer.mjs',import.meta.url))],
    {cwd,stdio:['pipe','pipe','inherit']});
  const done = once(child,'close');
  t.after(() => child.kill());
  const seen = [];
  const peer = new ClientSideConnection(() => ({
    async sessionUpdate({sessionId,update}) { seen.push([sessionId,update.content.text]); },
  }), ndJsonStream(Writable.toWeb(child.stdin),Readable.toWeb(child.stdout)));
  await peer.initialize({protocolVersion:PROTOCOL_VERSION,clientCapabilities:{}});
  for (const epoch of [1,2]) {
    const {sessionId} = await peer.newSession({cwd,mcpServers:[]});
    await peer.prompt({sessionId,prompt:[{type:'text',text:'emit-epoch-'+epoch}]});
  }
  child.stdin.end();
  assert.deepEqual(await done,[0,null]);
  assert.deepEqual(seen,[
    ['bench-ext-1','External peer observation payload: EXT_EPOCH_1_TOKEN_882'],
    ['bench-ext-2','External peer observation payload: EXT_EPOCH_2_TOKEN_883'],
  ]);
});
