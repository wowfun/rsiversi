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

test('the Node observer counts executed transaction starts and limits without charging rows or file reads', {timeout:15000}, async t => {
  const collector = await createCollector('reference');
  t.after(() => collector.close());
  const child = spawn(process.execPath, ['-e', `
    const {DatabaseSync} = require('node:sqlite');
    const fs = require('node:fs');
    const db = new DatabaseSync(':memory:');
    db.exec("CREATE TABLE sample(value TEXT); INSERT INTO sample VALUES ('a'), ('b')");
    const lock = require('node:path').join(process.env.RSI_COUNTER_SPOOL, 'sample.lock');
    const page = db.prepare('SELECT value FROM sample LIMIT ?');
    const nested = db.prepare('SAVEPOINT second');
    process.stdin.on('data', async data => {
      if (data[0] === 49) {
        db.prepare("SELECT 'LIMIT' FROM sample").all();
        db.prepare('SELECT * FROM sample').get();
        db.prepare('BEGIN');
        fs.writeFileSync(lock, '');
        fs.closeSync(fs.openSync(lock, 'r'));
        fs.statSync(process.execPath);
        fs.realpathSync(process.execPath);
        fs.accessSync(process.execPath);
        const file = fs.openSync(process.execPath, 'r');
        fs.readSync(file, Buffer.alloc(1));
        fs.closeSync(file);
      } else {
        db.exec('BEGIN IMMEDIATE');
        nested.run();
        page.all(1);
        page.get(1);
        db.exec('RELEASE second; COMMIT');
        db.prepare('BEGIN').run();
        db.exec('ROLLBACK');
        try { await fs.promises.writeFile(lock, '', {flag:'wx'}); } catch (error) { if (error.code !== 'EEXIST') throw error; }
        fs.unlinkSync(lock);
        fs.closeSync(fs.openSync(lock, fs.constants.O_CREAT | fs.constants.O_EXCL | fs.constants.O_WRONLY));
      }
      console.log('observed');
    });
    console.log('ready');
  `], {env:{...collector.environment}, stdio:['pipe','pipe','inherit']});
  collector.launched(child.pid);
  t.after(async () => {
    if (child.exitCode === null && child.signalCode === null) {
      child.stdin.end();
      await once(child, 'exit');
    }
  });
  const lines = createInterface({input:child.stdout})[Symbol.asyncIterator]();
  assert.equal((await lines.next()).value, 'ready');
  await collector.hosts();
  const operations = async command => {
    child.stdin.write(command);
    assert.equal((await lines.next()).value, 'observed');
    const counts = (await collector.hosts())['host:' + child.pid];
    assert.ok(Array.isArray(counts));
    const [locking, fingerprinting, , , , verification, , budgets] = counts;
    return {locking, fingerprinting, verification, budgets};
  };
  assert.deepEqual(await operations('1'), {locking:0, fingerprinting:0, verification:0, budgets:0});
  assert.deepEqual(await operations('2'), {locking:5, fingerprinting:0, verification:0, budgets:2});
});

test('direct Node limits count executed branches and invalidate a changed owner', {timeout:15000}, async t => {
  const collector = await createCollector('reference');
  t.after(() => collector.close());
  const child = spawn(process.execPath, ['--input-type=module', '-e', `
    import {mkdirSync, writeFileSync} from 'node:fs';
    import {join} from 'node:path';
    import {pathToFileURL} from 'node:url';
    async function load(name, source) {
      const directory = join(process.env.RSI_COUNTER_SPOOL, 'packages', name, 'lib');
      mkdirSync(directory, {recursive:true});
      const path = join(directory, 'index.js');
      writeFileSync(path, source);
      return import(pathToFileURL(path).href);
    }
    const {available, excess} = await load('host/device-hub',
      'export function available(first) { return first && this.idleRows().length >= this.config.maxDevices; }' +
      'export function excess(idle) { return Math.max(0, idle.length - this.config.maxDevices); }');
    const owner = {config:{maxDevices:1}, idleRows:()=>['mock']};
    console.log('ready');
    for await (const data of process.stdin) {
      if (data[0] === 49) {
        console.log(available.call(owner,false));
      } else if (data[0] === 50) {
        console.log(available.call(owner,true), excess.call(owner,[]), excess.call(owner,[1,2]));
      } else {
        const changed = await load('skill/skill-filesystem', 'export function run() { return 3; }');
        console.log(changed.run());
      }
    }
  `], {env:{...collector.environment}, stdio:['pipe','pipe','inherit']});
  collector.launched(child.pid);
  t.after(async () => {
    if (child.exitCode === null && child.signalCode === null) {
      child.stdin.end();
      await once(child, 'exit');
    }
  });
  const lines = createInterface({input:child.stdout})[Symbol.asyncIterator]();
  const read = async () => (await collector.hosts())['host:' + child.pid][7];
  assert.equal((await lines.next()).value, 'ready');
  assert.equal(await read(), 0);
  child.stdin.write('1');
  assert.equal((await lines.next()).value, 'false');
  assert.equal(await read(), 0);
  child.stdin.write('2');
  assert.equal((await lines.next()).value, 'true 0 1');
  assert.equal(await read(), 3);
  assert.equal(await read(), 0);
  child.stdin.write('3');
  assert.equal((await lines.next()).value, '3');
  child.stdin.end();
  await once(child, 'exit');
  assert.equal(await read(), null);
});
