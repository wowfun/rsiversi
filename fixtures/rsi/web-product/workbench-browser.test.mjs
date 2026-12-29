import assert from 'node:assert/strict';
import {test} from 'node:test';
import {mkdtemp, readFile, rm} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {launchWorkbenchBrowser, writeBrowserResult, protocols, readCallerIdentity, registerWorkspace, rsiApi} from './workbench-browser.mjs';

test('single-browser receipts use the running engine and preserve individual cases', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'rsi-browser-'));
  t.after(() => rm(dir, {recursive:true, force:true}));
  const file = join(dir, 'result.json');
  const browser = {browserType: () => ({name: () => 'firefox'}), version: () => '152.0'};
  await writeBrowserResult(file, browser, {results:[{focused:true}]});
  assert.deepEqual(JSON.parse(await readFile(file, 'utf8')), {
    engine:'firefox', browser:'152.0', results:[{focused:true}],
  });
});

test('single-browser launch rejects an unknown engine before starting Playwright', async t => {
  const previous = process.env.RSI_WEB_BROWSER;
  t.after(() => {
    if (previous === undefined) delete process.env.RSI_WEB_BROWSER;
    else process.env.RSI_WEB_BROWSER = previous;
  });
  process.env.RSI_WEB_BROWSER = 'unknown';
  await assert.rejects(launchWorkbenchBrowser(), /Unsupported RSI_WEB_BROWSER/);
});

const jsonResponse = (status, body) => ({status, rawText:JSON.stringify(body)});

test('the browser helper retries only stale epochs and keeps the accepted caller generation', async () => {
  const deviceId = '1'.repeat(32);
  const stale = 'a'.repeat(32);
  const current = 'b'.repeat(32);
  let epoch = stale;
  const calls = [];
  const page = {async evaluate(_, {targetPath, headers}) {
    if (targetPath.includes('describe')) {
      calls.push('describe');
      return jsonResponse(200, {wire_version:2, host_epoch:epoch, endpoint_id:deviceId});
    }
    const sent = headers['x-rsi-host-epoch'];
    calls.push(sent);
    epoch = current;
    if (sent !== current) return jsonResponse(409, {code:'epoch_stale'});
    if (targetPath.includes('caller')) return jsonResponse(200, {kind:'device',device_id:deviceId});
    return jsonResponse(409, {code:'conflict'});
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
    if (targetPath.includes('describe')) return jsonResponse(200, {wire_version:2, host_epoch:'a'.repeat(32)});
    if (targetPath.endsWith('/workspace/register/7/mutation') && ++writes === 2) return {status:503, rawText:''};
    return jsonResponse(200, record);
  }};
  const registered = await registerWorkspace(page, '/alias');
  await assert.rejects(registerWorkspace(page, '/alias'), /workspace register failed/);
  assert.deepEqual(registered, record);
});
