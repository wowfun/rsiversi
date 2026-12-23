// Loaded by the fixture into the reference Host, its Node descendants and workers.
import childProcess from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import {createRequire, syncBuiltinESMExports} from 'node:module';
import {createConnection} from 'node:net';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import workers from 'node:worker_threads';
import zlib from 'node:zlib';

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
  writeSpool();
  const snapshot = Array.from(counts);
  counts.fill(0);
  const line = JSON.stringify({finalPid:process.pid, thread:workers.threadId, final:snapshot}) + '\n';
  exclude(() => {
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
for (const operation of ['parse','stringify']) observe(JSON, operation, 3);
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
const isLockPath = ([target]) => typeof target === 'string' && /\.lock(?:\.|$)/i.test(target);
observe(fs, 'open', 0, isLockPath);
observe(fs, 'openSync', 0, isLockPath);
observe(fs.promises, 'open', 0, isLockPath);
for (const name of ['stat','statSync','lstat','lstatSync']) observe(fs, name, 1);
for (const name of ['stat','lstat']) observe(fs.promises, name, 1);
for (const name of ['realpath','realpathSync','access','accessSync']) observe(fs, name, 5);
for (const name of ['realpath','access']) observe(fs.promises, name, 5);
const hasBoundedLength = (args) => args.some(arg => typeof arg === 'number' && arg > 0) ||
  args.some(arg => arg && typeof arg === 'object' && typeof arg.length === 'number' && arg.length > 0);
observe(fs, 'read', 7, hasBoundedLength);
observe(fs, 'readSync', 7, hasBoundedLength);
try {
  const sqlite = createRequire(import.meta.url)('node:sqlite');
  const txDepth = new WeakMap();
  const depthOf = db => txDepth.get(db) ?? 0;
  const adjustTx = (db, sql) => {
    if (typeof sql !== 'string') return;
    if (/^\s*(?:BEGIN|SAVEPOINT)\b/i.test(sql)) {
      if (!suppressed) bump(0);
      txDepth.set(db, depthOf(db) + 1);
    } else if (/^\s*(?:COMMIT|END|ROLLBACK|RELEASE)\b/i.test(sql)) {
      txDepth.set(db, Math.max(0, depthOf(db) - 1));
    } else if (depthOf(db) === 0 && !suppressed) {
      bump(0);
    }
    if (!suppressed && /\b(?:LIMIT|max_page_count|cache_size)\b/i.test(sql)) bump(7);
  };
  const origExec = sqlite.DatabaseSync?.prototype?.exec;
  if (typeof origExec === 'function') {
    Object.defineProperty(sqlite.DatabaseSync.prototype, 'exec', {value: function (sql, ...rest) {
      adjustTx(this, sql);
      return Reflect.apply(origExec, this, [sql, ...rest]);
    }});
  }
  const origPrepare = sqlite.DatabaseSync?.prototype?.prepare;
  if (typeof origPrepare === 'function') {
    Object.defineProperty(sqlite.DatabaseSync.prototype, 'prepare', {value: function (sql, ...rest) {
      if (!suppressed) bump(5);
      const stmt = Reflect.apply(origPrepare, this, [sql, ...rest]);
      const db = this;
      for (const method of ['run','get','all','iterate']) {
        const fn = stmt?.[method];
        if (typeof fn !== 'function') continue;
        Object.defineProperty(stmt, method, {value: function (...args) {
          adjustTx(db, sql);
          const out = Reflect.apply(fn, this, args);
          if (!suppressed) {
            if (method === 'all' && Array.isArray(out)) bump(5, Math.max(1, out.length));
            else if (method === 'get' && out !== undefined) bump(5);
          }
          return out;
        }});
      }
      return stmt;
    }});
  }
} catch {}
try {
  const entry = process.argv[1];
  if (entry && /^[\\/\w.-]/.test(entry) && fs.existsSync(entry)) {
    const req = createRequire(entry);
    const zod = req('zod');
    const proto = zod?.ZodType?.prototype ?? zod?.z?.ZodType?.prototype;
    if (proto) {
      let inZod = false;
      for (const method of ['parse','safeParse','parseAsync','safeParseAsync']) {
        const orig = proto[method];
        if (typeof orig !== 'function') continue;
        Object.defineProperty(proto, method, {value: function (...args) {
          if (inZod || suppressed) return Reflect.apply(orig, this, args);
          inZod = true;
          bump(5);
          bump(7);
          try { return Reflect.apply(orig, this, args); } finally { inZod = false; }
        }});
      }
    }
  }
} catch {}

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
