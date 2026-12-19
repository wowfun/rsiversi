// Loaded by the fixture into the reference Host, its Node descendants and workers.
import childProcess from 'node:child_process';
import crypto from 'node:crypto';
import {syncBuiltinESMExports} from 'node:module';
import {createConnection} from 'node:net';
import {fileURLToPath} from 'node:url';
import workers from 'node:worker_threads';
import zlib from 'node:zlib';

const pipe = process.env.RSI_COUNTER_PIPE;
const socket = createConnection(process.platform === 'win32' ? pipe : '\0' + pipe);
socket.unref();

const counts = Array(8).fill(0);
let suppressed = false;
function exclude(action) {
  const previous = suppressed;
  suppressed = true;
  try { return action(); } finally { suppressed = previous; }
}
function send(value) {
  exclude(() => socket.write(JSON.stringify(value) + '\n'));
}
send({pid:process.pid, thread:workers.threadId});
socket.on('data', () => {
  send(counts);
  counts.fill(0);
});
socket.on('error', () => socket.destroy());

function observe(owner, key, index, applies) {
  const original = owner?.[key];
  if (typeof original !== 'function') return;
  Object.defineProperty(owner, key, {value: function (...args) {
    if (!suppressed && (!applies || applies(args))) counts[index]++;
    return Reflect.apply(original, this, args);
  }});
}
for (const operation of ['createHash','hash']) observe(crypto, operation, 2);
observe(globalThis.SubtleCrypto?.prototype, 'digest', 2);
observe(crypto, 'verify', 5);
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

const preload = '--import=' + import.meta.url;
const spawn = childProcess.ChildProcess.prototype.spawn;
childProcess.ChildProcess.prototype.spawn = function (options) {
  const pairs = options.envPairs;
  if (pairs) {
    const index = pairs.findIndex(pair => pair.startsWith('NODE_OPTIONS='));
    if (index === -1) pairs.push('NODE_OPTIONS=' + preload);
    else if (!pairs[index].includes(preload)) pairs[index] += ' ' + preload;
    if (!pairs.some(pair => pair.startsWith('RSI_COUNTER_PIPE='))) pairs.push('RSI_COUNTER_PIPE=' + pipe);
  }
  const result = Reflect.apply(spawn, this, [options]);
  if (this.pid) send({child:this.pid});
  return result;
};

workers.Worker = class extends workers.Worker {
  constructor(filename, options = {}) {
    const execArgv = options.execArgv ?? process.execArgv;
    // Eval workers skip ESM preloads. Node can require this synchronous module.
    const hook = options.eval ? '--require=' + fileURLToPath(import.meta.url) : preload;
    const env = options.env && options.env !== workers.SHARE_ENV
      ? {...options.env, RSI_COUNTER_PIPE:pipe} : options.env;
    super(filename, {...options, env, execArgv:execArgv.includes(hook) ? execArgv : [...execArgv, hook]});
    send({worker:this.threadId});
  }
};
syncBuiltinESMExports();
