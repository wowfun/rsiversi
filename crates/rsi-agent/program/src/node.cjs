'use strict';
// The Process sandbox owns isolation. The REPL supplies lexical scope and
// top-level await, including the final expression's completion value.
const { builtinModules, stripTypeScriptTypes } = require('node:module');
const { start: startRepl, REPL_MODE_STRICT } = require('node:repl');
const { PassThrough } = require('node:stream');
const { isModuleNamespaceObject } = require('node:util/types');
const { runInContext } = require('node:vm');
const write = process.stdout.write.bind(process.stdout);
const maximum = 1024 * 1024;
let length = 0, next = 1, started = false, finished = false;
const pending = new Map();
let maximumCalls = 0;
function send(json) {
  const size = Buffer.byteLength(json);
  if (size > maximum) throw new Error('program frame exceeds 1 MiB');
  const frame = Buffer.allocUnsafe(4 + size);
  frame.writeUInt32BE(size);
  frame.write(json, 4);
  write(frame);
}
function rpc(method, args = {}) {
  if (finished) return Promise.reject(new Error('program finished'));
  if (pending.size >= maximumCalls) return Promise.reject(new Error('program RPC capacity exceeded'));
  const id = next++;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    try { send(JSON.stringify({type: 'call', id, method, arguments: args})); }
    catch (error) { pending.delete(id); reject(error); }
  });
}
function names(server) {
  return new Promise((resolve, reject) => server.complete('', (error, result) => {
    if (error) reject(error); else resolve(result[0]);
  }));
}
async function snapshot(server, initial, result) {
  const keys = (await names(server)).filter(name =>
    !initial.has(name) && /^[$_\p{ID_Start}][$_\u200C\u200D\p{ID_Continue}]*$/u.test(name));
  if (!keys.length) return result;
  const locals = runInContext('({' + keys.join(',') + '})', server.context);
  const entries = [];
  const prefix = ',"bindings":{';
  // One separator per member also covers the object's final brace.
  let available = maximum - Buffer.byteLength(result) - prefix.length;
  for (const name of keys) {
    const value = locals[name];
    if (isModuleNamespaceObject(value)) continue;
    let encoded;
    try { encoded = JSON.stringify(value); } catch { continue; }
    if (encoded === undefined) continue;
    const entry = JSON.stringify(name) + ':' + encoded;
    const bytes = Buffer.byteLength(entry) + 1;
    if (bytes > available) continue;
    available -= bytes;
    entries.push(entry);
  }
  return entries.length ? result.slice(0, -1) + prefix + entries.join(',') + '}}' : result;
}
async function start(message) {
  if (started) throw new Error('duplicate program start');
  started = true;
  maximumCalls = message.maximum_calls;
  const tools = Object.freeze(Object.fromEntries(message.definitions.map(name =>
    [name, args => rpc(name, args)])));
  const output = new PassThrough();
  const server = startRepl({
    prompt: '', input: new PassThrough(), output, terminal: false,
    useGlobal: false, replMode: REPL_MODE_STRICT,
  });
  try {
    const context = server.context;
    // Keep module aliases out of the lexical completion list. User imports
    // are explicit and relative paths resolve against the admitted directory.
    for (const name of [...builtinModules, 'require', 'module', 'exports']) {
      if (name !== 'process') delete context[name];
    }
    context.console = console;
    Object.defineProperty(context, 'tools', {value: tools, configurable: false});
    const initial = message.bindings === undefined ? null : new Set(await names(server));
    if (message.bindings) {
      for (const [name, value] of Object.entries(message.bindings)) {
        if (!initial.has(name)) Object.defineProperty(context, name,
          {value, enumerable: true, writable: true, configurable: true});
      }
    }
    const code = stripTypeScriptTypes(message.script);
    const value = await new Promise((resolve, reject) => {
      // The default evaluator reports uncaught synchronous and awaited
      // exceptions to the REPL output, syntax errors to the callback.
      output.once('data', chunk => reject(new Error(chunk.toString().trim())));
      server.eval(code + '\n', context, 'run_code.ts', (error, result) =>
        error ? reject(error) : resolve(result));
    });
    if (pending.size) throw new Error('program returned with pending RPC calls');
    finished = true;
    const result = JSON.stringify({type: 'result', value: value === undefined ? null : value});
    // Lexical introspection, including a user-defined getter, is best effort.
    send(initial ? await snapshot(server, initial, result).catch(() => result) : result);
  } catch (error) {
    finished = true;
    send(JSON.stringify({type: 'error', message: String(error?.message ?? error).slice(0, 4096)}));
  } finally {
    server.close();
    process.stdin.destroy();
  }
}
for (const name of ['log', 'info', 'warn', 'error', 'debug']) console[name] = (...values) => process.stderr.write(values.map(String).join(' ') + '\n');
process.stdin.on('readable', () => {
  try {
    for (;;) {
      if (!length) {
        const prefix = process.stdin.read(4);
        if (!prefix) return;
        length = prefix.readUInt32BE();
        if (!length || length > maximum) throw new Error('invalid program frame length');
      }
      const body = process.stdin.read(length);
      if (!body) return;
      if (body.length !== length) throw new Error('incomplete program frame');
      length = 0;
      const message = JSON.parse(body.toString('utf8'));
      if (message.type === 'start') void start(message).catch(error => { console.error(error); process.exitCode = 1; process.stdin.destroy(); });
      else if (message.type === 'reply') {
        const waiter = pending.get(message.id);
        if (!waiter) throw new Error('unknown RPC reply');
        pending.delete(message.id);
        if (message.error !== undefined) waiter.reject(new Error(message.error)); else waiter.resolve(message.value);
      } else throw new Error('unknown program frame');
    }
  } catch (error) { console.error(error); process.exitCode = 1; process.stdin.destroy(); }
});
