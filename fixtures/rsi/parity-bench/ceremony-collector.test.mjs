import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {once} from 'node:events';
import {createInterface} from 'node:readline';
import test from 'node:test';
import {createCollector, totals} from './ceremony-collector.mjs';

const empty = [0,0,0,0,0,0,0,0];
const document = {'JSON.parse': 1, 'IDBDatabase.transaction': 1, 'SubtleCrypto.digest': 2, 'TextEncoder.encode': 3};
const browser = {document, frames: [], workers: []};

test('counts active participants once per interval and retains gaps across a restart', () => {
  const previous = {browser: [browser], hosts: {'host:1': empty}};
  const next = {browser: [{document, frames: ['unknown'], workers: ['unknown']}], hosts: {'host:2': empty, 'host:1': 'unknown'}};
  const cells = totals([previous, next]);
  assert.equal(cells.locking.count, 2);
  assert.equal(cells.encoding.count, 6);
  assert.equal(cells.hashing.count, 4);
  assert.equal(cells.serialization.count, 2);
  const {missing_realms: missing} = cells.hashing.coverage;
  for (const prefix of ['frame:', 'worker:', 'host:1']) assert(missing.some(id => id.startsWith(prefix)));
});

test('an unflushed native process change leaves the retiring participant missing', async () => {
  const collector = await createCollector('native');
  let pid = process.pid;
  const service = {run(args) {
    assert.deepEqual(args, ['host', 'parity-counters', '--reset']);
    return {stdout:JSON.stringify({status:'parity_counters', pid, counts:empty})};
  }};
  await collector.hosts(service);
  const prev = pid++;
  const hosts = await collector.hosts(service);
  assert.equal(hosts['host:' + prev], 'unknown');
});

test('Node preload observes main, explicitly configured worker and child, including short-lived gaps', {timeout:15000}, async t => {
  const collector = await createCollector('reference');
  t.after(() => collector.close());
  const child = spawn(process.execPath, ['-e', `
    const {Worker} = require('node:worker_threads');
    const {spawn} = require('node:child_process');
    const {createHash, hash} = require('node:crypto');
    const worker = new Worker("const {parentPort} = require('node:worker_threads'); JSON.parse('42'); parentPort.postMessage(1);parentPort.on('message',()=>{});",
                               {eval:true, execArgv:[]});
    const nested = spawn(process.execPath, ['-e', "JSON.parse('123'); console.log('child'); process.stdin.resume();"],
                         {env:{},stdio:['pipe','pipe','inherit']});
    Promise.all([new Promise(resolve=>worker.once('message',resolve)),new Promise(resolve=>nested.stdout.once('data',resolve))])
      .then(()=>console.log('ready'));
    process.stdin.on('data', async data => {
      if (data[0] === 49) {
        JSON.parse(JSON.stringify(42));
        createHash('sha256').update('hash').digest();
        hash('sha256','value');
        await crypto.subtle.digest('SHA-256',new Uint8Array([1]));
        Buffer.from('hello','utf8').toString('base64');
        new TextDecoder().decode(new TextEncoder().encode('value'));
        console.log('observed');
      } else if (data[0] === 50) {
        await worker.terminate();
        nested.stdin.end();
        console.log('stopped');
      } else {
        const gap = spawn('/bin/sh', ['-c', 'exec "' + process.execPath + '" -e "console.log(1);process.stdin.resume();process.stdin.on(\\"end\\",()=>process.exit(0))"'],
                          {env:{}, stdio:['pipe','pipe','ignore']});
        gap.stdout.once('data', () => console.log('gap'));
      }
    });
  `], {env:{...collector.environment}, stdio: ['pipe', 'pipe', 'inherit']});
  collector.launched(child.pid);
  t.after(async () => {
    if (child.exitCode === null && child.signalCode === null) {
      child.kill();
      await once(child,'exit');
    }
  });
  const lines = createInterface({input:child.stdout})[Symbol.asyncIterator]();
  assert.equal((await lines.next()).value, 'ready');
  const initial = await collector.hosts();
  assert.equal(Object.keys(initial).length, 3);
  assert(Object.values(initial).every(counts => counts !== 'unknown'));
  assert(Object.values(initial).filter(counts => counts[3] >= 1).length >= 2);
  const key = 'host:' + child.pid;
  assert.deepEqual((await collector.hosts())[key], empty);
  child.stdin.write('1');
  assert.equal((await lines.next()).value, 'observed');
  const observed = (await collector.hosts())[key];
  assert.equal(observed[2], 3);
  assert.equal(observed[3], 2);
  assert(observed[4] >= 4);
  assert.deepEqual((await collector.hosts())[key], empty);
  child.stdin.write('2');
  assert.equal((await lines.next()).value, 'stopped');
  const retired = await collector.hosts();
  assert.equal(Object.keys(retired).length, 3);
  assert(Object.values(retired).every(counts => Array.isArray(counts)));
  if (process.platform !== 'win32') {
    child.stdin.write('3');
    assert.equal((await lines.next()).value, 'gap');
    assert(Object.values(await collector.hosts()).includes('unknown'));
  }
});
