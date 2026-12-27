// Loaded by the fixture into the reference Host, its Node descendants and workers.
import childProcess from 'node:child_process';
import crypto from 'node:crypto';
import {channel} from 'node:diagnostics_channel';
import fs from 'node:fs';
import {syncBuiltinESMExports} from 'node:module';
import {createConnection} from 'node:net';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import { DatabaseSync, StatementSync } from 'node:sqlite';
import workers from 'node:worker_threads';
import zlib from 'node:zlib';
import {observeNodeOwners} from './ceremony-node-owners.mjs';

const pipe = process.env.RSI_COUNTER_PIPE;
const spoolDir = process.env.RSI_COUNTER_SPOOL;
const socket = createConnection(process.platform === 'win32' ? pipe : '\0' + pipe);

const counts = new Float64Array(8);
const countsBytes = new Uint8Array(counts.buffer);
let suppressed = false;
function exclude(action) {
  const previous = suppressed;
  suppressed = true;
  try { return action(); } finally { suppressed = previous; }
}
const sampleOwners = observeNodeOwners();
let spoolFd = -1;
let connected = false;
function writeSpool() {
  if (spoolFd < 0) return;
  exclude(() => {
    try { fs.writeSync(spoolFd, countsBytes, 0, 64, 0); } catch {}
  });
}
if (spoolDir) {
  exclude(() => {
    const spoolFile = join(spoolDir, `${process.pid}_${workers.threadId}.bin`);
    try {
      spoolFd = fs.openSync(spoolFile, 'r+');
      const existing = Buffer.allocUnsafe(64);
      if (fs.readSync(spoolFd, existing, 0, 64, 0) === 64) {
        const prev = new Float64Array(existing.buffer, existing.byteOffset, 8);
        for (let i = 0; i < 8; i++) counts[i] += prev[i];
      }
    } catch {
      try {
        spoolFd = fs.openSync(spoolFile, 'w+', 0o600);
      } catch {
        spoolFd = -1;
      }
    }
    if (spoolFd >= 0) {
      try { fs.writeSync(spoolFd, countsBytes, 0, 64, 0); } catch {}
    }
  });
}
function bump(index, delta = 1) {
  counts[index] += delta;
  writeSpool();
}
function send(value, callback) {
  exclude(() => socket.write(JSON.stringify(value) + '\n', callback));
}
socket.on('connect', () => {
  connected = true;
  writeSpool();
});
send({pid:process.pid, thread:workers.threadId}, () => socket.unref());
let exited = false;
function flushFinal() {
  if (exited) return;
  exited = true;
  exclude(() => sampleOwners(counts));
  writeSpool();
  const snapshot = Array.from(counts);
  counts.fill(0);
  exclude(() => {
    const line = JSON.stringify({finalPid:process.pid, thread:workers.threadId, final:snapshot}) + '\n';
    try {
      if (spoolFd >= 0) {
        try { fs.closeSync(spoolFd); } catch {}
        spoolFd = -1;
      }
      const fd = socket._handle?.fd;
      if (connected && typeof fd === 'number' && fd >= 0) fs.writeSync(fd, line);
      else if (connected) socket.write(line);
    } catch {}
  });
}
process.on('beforeExit', flushFinal);
process.on('exit', flushFinal);
socket.on('data', () => {
  exclude(() => sampleOwners(counts));
  send(Array.from(counts));
  counts.fill(0);
  writeSpool();
});
socket.on('error', () => {
  connected = false;
  socket.destroy();
});

function observe(owner, key, index, applies) {
  const original = owner?.[key];
  if (typeof original !== 'function') return;
  const wrapped = function (...args) {
    if (!suppressed && (!applies || applies(args))) {
      bump(index);
    }
    return Reflect.apply(original, this, args);
  };
  for (const prop of Reflect.ownKeys(original)) {
    if (prop === 'length' || prop === 'name' || prop === 'arguments' || prop === 'caller' || prop === 'prototype') {
      continue;
    }
    const desc = Object.getOwnPropertyDescriptor(original, prop);
    if (desc) Object.defineProperty(wrapped, prop, desc);
  }
  if (typeof wrapped.native === 'function') observe(wrapped, 'native', index, applies);
  Object.defineProperty(owner, key, {value: wrapped});
}
for (const operation of ['createHash','hash']) observe(crypto, operation, 2);
observe(crypto, 'randomUUID', 1);
observe(globalThis.SubtleCrypto?.prototype, 'digest', 2);
observe(crypto, 'verify', 5);
observe(crypto, 'timingSafeEqual', 5);
observe(globalThis.SubtleCrypto?.prototype, 'verify', 5);
// YAML delegates document and scalar formatting to toString and JSON.
// Observe the outer call, including direct Document.toString and refusals.
let inYaml = false;
for (const operation of ['parse','stringify']) observe(JSON, operation, 3, () => !inYaml);
function observeYaml(owner, key) {
  const original = owner?.[key];
  if (typeof original !== 'function') {
    counts[3] = NaN;
    return;
  }
  owner[key] = function (...args) {
    if (inYaml || suppressed) return Reflect.apply(original, this, args);
    bump(3);
    inYaml = true;
    try { return Reflect.apply(original, this, args); } finally { inYaml = false; }
  };
}
channel('tracing:module.require:end').subscribe(({id, parentFilename, result}) => {
  if (id !== './public-api.js' && id !== './doc/Document.js') return;
  if (!/[\\/]node_modules[\\/]yaml[\\/]dist[\\/]index\.js$/.test(parentFilename)) return;
  if (id === './doc/Document.js') observeYaml(result.Document?.prototype, 'toString');
  else for (const entry of ['parse', 'parseDocument', 'parseAllDocuments', 'stringify']) observeYaml(result, entry);
});
observe(TextEncoder.prototype, 'encode', 4);
observe(TextEncoder.prototype, 'encodeInto', 4);
observe(TextDecoder.prototype, 'decode', 4);
observe(Buffer, 'from', 4, ([input]) => typeof input === 'string');
observe(Buffer.prototype, 'toString', 4);
observe(Buffer, 'byteLength', 6, ([input]) => typeof input === 'string');
for (const name of ['atob','btoa','encodeURI','decodeURI','encodeURIComponent','decodeURIComponent']) {
  observe(globalThis, name, 4);
}
for (const name of ['zstdCompress','zstdDecompress','zstdCompressSync','zstdDecompressSync',
                    'createZstdCompress','createZstdDecompress']) observe(zlib, name, 4);
const exclusive = fs.constants.O_CREAT | fs.constants.O_EXCL;
const isLockCreation = ([target, flags]) =>
  typeof target === 'string' && target.endsWith('.lock') &&
  (typeof flags === 'string' ? flags.includes('x') : typeof flags === 'number' && (flags & exclusive) === exclusive);
observe(fs, 'open', 0, isLockCreation);
observe(fs, 'openSync', 0, isLockCreation);
observe(fs.promises, 'open', 0, isLockCreation);
observe(fs.promises, 'writeFile', 0, ([target, , options]) => isLockCreation([target, options?.flag]));

// SessionWriteLease uses a separate POSIX flock after opening session.lock.
// Observe the addon's lazy binding only when the application actually loads it.
const dlopen = process.dlopen;
process.dlopen = function (module, path, ...rest) {
  const result = Reflect.apply(dlopen, this, [module, path, ...rest]);
  if (typeof path === 'string' && path.endsWith('/system.node')) observe(module.exports, 'tryLock', 0);
  return result;
};

// Inspect execution, including a prepared statement used more than once.
// The pinned SQL uses explicit transactions and parameterized LIMIT clauses.
function observeSql(sql) {
  if (typeof sql !== 'string' || !/\b(?:BEGIN|SAVEPOINT|LIMIT|max_page_count|cache_size)\b/i.test(sql)) return;
  const source = sql.replace(/'(?:''|[^'])*'|"(?:""|[^"])*"|--[^\n]*|\/\*[\s\S]*?\*\//g, ' ');
  for (const statement of source.split(';')) {
    if (/^\s*(?:BEGIN|SAVEPOINT)\b/i.test(statement)) bump(0);
    if (/\bLIMIT\b/i.test(statement) || /^\s*PRAGMA\s+(?:max_page_count|cache_size)\s*[=(]/i.test(statement)) bump(7);
  }
}
for (const method of ['exec','run','get','all','iterate']) {
  const proto = method === 'exec' ? DatabaseSync.prototype : StatementSync.prototype;
  const original = proto[method];
  Object.defineProperty(proto, method, {value: function (...args) {
    if (!suppressed) observeSql(method === 'exec' ? args[0] : this.sourceSQL);
    return Reflect.apply(original, this, args);
  }});
}

function isNodeChildSpawn(options) {
  const file = String(options?.file ?? '');
  if (file === process.execPath || /(?:^|[\\/])node(?:\.exe)?$/i.test(file)) return true;
  return Array.isArray(options?.envPairs) && options.envPairs.includes('ELECTRON_RUN_AS_NODE=1');
}

const preload = '--import=' + import.meta.url;
const spawn = childProcess.ChildProcess.prototype.spawn;
childProcess.ChildProcess.prototype.spawn = function (options) {
  const isNode = isNodeChildSpawn(options);
  const pairs = options.envPairs;
  if (isNode && pairs) {
    const index = pairs.findIndex(pair => pair.startsWith('NODE_OPTIONS='));
    if (index === -1) pairs.push('NODE_OPTIONS=' + preload);
    else if (!pairs[index].includes(preload)) pairs[index] += ' ' + preload;
    if (!pairs.some(pair => pair.startsWith('RSI_COUNTER_PIPE='))) pairs.push('RSI_COUNTER_PIPE=' + pipe);
    if (spoolDir && !pairs.some(pair => pair.startsWith('RSI_COUNTER_SPOOL='))) {
      pairs.push('RSI_COUNTER_SPOOL=' + spoolDir);
    }
  }
  const result = Reflect.apply(spawn, this, [options]);
  if (isNode && this.pid) send({child:this.pid});
  return result;
};

workers.Worker = class extends workers.Worker {
  constructor(filename, options = {}) {
    const execArgv = options.execArgv ?? process.execArgv;
    // Eval workers skip ESM preloads. Node can require this synchronous module.
    const hook = options.eval ? '--require=' + fileURLToPath(import.meta.url) : preload;
    const env = options.env && options.env !== workers.SHARE_ENV
      ? {...options.env, RSI_COUNTER_PIPE:pipe, ...(spoolDir ? {RSI_COUNTER_SPOOL:spoolDir} : {})} : options.env;
    super(filename, {...options, env, execArgv:execArgv.includes(hook) ? execArgv : [...execArgv, hook]});
    send({worker:this.threadId});
  }
};
syncBuiltinESMExports();
