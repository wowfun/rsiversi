import assert from 'node:assert/strict';
import {test} from 'node:test';
import {protocols, readCallerIdentity, registerWorkspace, rsiApi} from './workbench-browser.mjs';

test('the browser helper retries only stale epochs and keeps the accepted caller generation', async () => {
  const deviceId = '1'.repeat(32);
  const stale = 'a'.repeat(32);
  const current = 'b'.repeat(32);
  let epoch = stale;
  const calls = [];
  const page = {async evaluate(_, {targetPath, headers}) {
    if (targetPath.includes('describe')) {
      calls.push('describe');
      return {status:200,body:{wire_version:2, host_epoch:epoch, endpoint_id:deviceId}};
    }
    const sent = headers['x-rsi-host-epoch'];
    calls.push(sent);
    epoch = current;
    if (sent !== current) return {status:409,body:{code:'epoch_stale'}};
    if (targetPath.includes('caller')) return {status:200,body:{kind:'device',device_id:deviceId}};
    return {status:409,body:{code:'conflict'}};
  }};
  assert.deepEqual(await readCallerIdentity(page), {deviceId,host_epoch:current});
  assert.deepEqual(calls.splice(0), ['describe', stale, 'describe', current]);
  for (const headers of [{}, {'x-rsi-host-epoch':stale}]) {
    const reply = await rsiApi(page, protocols.session, 'session', 'submit', 8, 'mutation', {}, headers);
    assert.equal(reply.status, 409);
  }
  assert.deepEqual(calls, [current,stale]);
});

test('registration returns the canonical record and cannot hide a failed mutation behind a prior match', async () => {
  const record = {id:'one', coordinates:{path:'/canonical'}};
  let writes = 0;
  const page = {async evaluate(_, {targetPath}) {
    if (targetPath.includes('describe')) return {status:200, body:{wire_version:2, host_epoch:'a'.repeat(32)}};
    if (targetPath.endsWith('/workspace/register/6/mutation') && ++writes === 2) return {status:503};
    return {status:200, body:record};
  }};
  const registered = await registerWorkspace(page, '/alias');
  await assert.rejects(registerWorkspace(page, '/alias'), /workspace register failed/);
  assert.deepEqual(registered, record);
});
