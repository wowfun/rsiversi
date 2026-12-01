import { createInterface } from 'node:readline';

const generation = process.argv[2];
let nextId = 1;
const pendingReverse = new Map();
const held = new Set();

function send(message) {
  process.stdout.write(`${JSON.stringify({ generation, message })}\n`);
}

function callHost(method, payload) {
  const id = nextId++;
  return new Promise((resolve, reject) => {
    pendingReverse.set(id, { resolve, reject });
    send({ kind: 'request', id, method, payload });
  });
}

async function resolvePagedBody(body) {
  if (body?.kind === 'inline') return body.value;
  if (body?.kind !== 'paged') throw new Error('expected inline or paged body');
  const chunks = [];
  let offset = 0;
  while (offset < body.bytes) {
    const frag = await callHost('body.read', { token: body.token, offset });
    const raw = Buffer.from(frag.data, 'base64');
    chunks.push(raw);
    offset += raw.length;
  }
  const merged = Buffer.concat(chunks);
  if (merged.length !== body.bytes) {
    throw new Error(`paged body length mismatch: ${merged.length} !== ${body.bytes}`);
  }
  return JSON.parse(merged.toString('utf8'));
}

createInterface({ input: process.stdin }).on('line', line => {
  if (!line) return;
  const { message } = JSON.parse(line);
  if (message.kind === 'reply') {
    const waiter = pendingReverse.get(message.id);
    if (!waiter) return;
    pendingReverse.delete(message.id);
    if (message.result.status === 'ok') waiter.resolve(message.result.value);
    else waiter.reject(new Error(String(message.result.value)));
    return;
  }
  if (message.kind === 'cancel') {
    if (held.delete(message.id)) {
      send({ kind: 'reply', id: message.id, result: { status: 'error', value: 'cancelled' } });
    }
    return;
  }
  if (message.kind !== 'request') return;

  void (async () => {
    try {
      if (message.method === 'extension.hello') {
        send({ kind: 'reply', id: message.id, result: { status: 'ok', value: { protocol: 3 } } });
        return;
      }
      if (message.method === 'extension.ping') {
        await callHost('ping', null);
        send({ kind: 'reply', id: message.id, result: { status: 'ok', value: null } });
        return;
      }
      if (message.method === 'extension.close') {
        for (const id of held) {
          send({ kind: 'reply', id, result: { status: 'error', value: 'closing' } });
        }
        held.clear();
        send({ kind: 'reply', id: message.id, result: { status: 'ok', value: null } });
        process.exit(0);
        return;
      }
      if (message.method === 'hold') {
        held.add(message.id);
        await callHost('entered', null);
        return;
      }
      if (message.method === 'pause-input') {
        process.stdin.pause();
        send({ kind: 'reply', id: message.id, result: { status: 'ok', value: null } });
        setTimeout(() => process.stdin.resume(), 1200);
        return;
      }
      if (message.method === 'echo-body') {
        const parsed = await resolvePagedBody(message.payload.body);
        const expected = message.payload.expected;
        const ok =
          typeof parsed?.text === 'string' &&
          ((expected === 'message' && parsed.text.length === 1024 * 1024) ||
            (expected === 'tool' && parsed.text.length === 1024 * 1024) ||
            (expected === 'application-limit' && parsed.text.length === 8 * 1024 * 1024 - 11));
        send({ kind: 'reply', id: message.id, result: { status: 'ok', value: ok } });
        return;
      }
      send({ kind: 'reply', id: message.id, result: { status: 'ok', value: message.payload } });
    } catch (err) {
      send({
        kind: 'reply',
        id: message.id,
        result: { status: 'error', value: String(err?.message ?? err) },
      });
    }
  })();
});

setInterval(() => {
  if (held.size >= 64) {
    void callHost('ping', null).catch(() => {});
  }
}, 200).unref();
