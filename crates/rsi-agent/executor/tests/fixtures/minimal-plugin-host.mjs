import { createHash } from 'node:crypto';
import { createInterface } from 'node:readline';

const generation = process.argv[2];
let nextId = 1;
const pendingReverse = new Map();
const sessions = new Map();
const abortedSessions = [];
let failNextLoadEvents = false;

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

async function resolveBody(sessionId, operationId, body) {
  if (body?.kind === 'inline') return body.value;
  if (body?.kind !== 'paged') throw new Error('expected inline or paged body');
  const chunks = [];
  let offset = 0;
  while (offset < body.bytes) {
    const frag = await callHost('agent.request-body.read', {
      session_id: sessionId,
      operation_id: operationId,
      token: body.token,
      offset,
    });
    const raw = Buffer.from(frag.data, 'base64');
    chunks.push(raw);
    offset += raw.length;
  }
  return JSON.parse(Buffer.concat(chunks).toString('utf8'));
}

function ensureSession(sessionId) {
  let state = sessions.get(sessionId);
  if (!state) {
    state = { revision: 0, events: [], receipts: [] };
    sessions.set(sessionId, state);
  }
  return state;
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
  if (message.kind !== 'request') return;

  void (async () => {
    try {
      const { method, payload } = message;
      if (method === 'extension.hello') {
        send({ kind: 'reply', id: message.id, result: { status: 'ok', value: { protocol: 3 } } });
        return;
      }
      if (method === 'extension.ping') {
        send({ kind: 'reply', id: message.id, result: { status: 'ok', value: null } });
        return;
      }
      if (method === 'extension.close') {
        send({ kind: 'reply', id: message.id, result: { status: 'ok', value: null } });
        process.exit(0);
        return;
      }
      if (method === 'agent.catalog') {
        send({
          kind: 'reply',
          id: message.id,
          result: {
            status: 'ok',
            value: {
              protocol: 6,
              tools: [
                {
                  definition: {
                    name: 'ext_note_write',
                    description: 'Writes a structured external note into the session journal',
                    input_schema: {
                      type: 'object',
                      properties: { text: { type: 'string' } },
                      required: ['text'],
                      additionalProperties: false,
                    },
                  },
                  interaction: { kind: 'execution', timeout_ms: 15000 },
                },
              ],
              commands: [],
            },
          },
        });
        return;
      }
      if (method === 'agent.load.begin') {
        const state = ensureSession(payload.session_id);
        if (!payload.reload && payload.revision > 0 && state.revision === payload.revision) {
          send({ kind: 'reply', id: message.id, result: { status: 'ok', value: 'current' } });
        } else {
          state.events = [];
          state.pendingRevision = payload.revision;
          send({ kind: 'reply', id: message.id, result: { status: 'ok', value: 'transfer' } });
        }
        return;
      }
      if (method === 'agent.load.events') {
        if (failNextLoadEvents || payload.session_id === 'fail-load-session') {
          failNextLoadEvents = false;
          throw new Error('simulated load events failure');
        }
        const state = ensureSession(payload.session_id);
        const events = await resolveBody(payload.session_id, 'load', payload.events);
        state.events.push(...events);
        send({ kind: 'reply', id: message.id, result: { status: 'ok', value: null } });
        return;
      }
      if (method === 'agent.load.finish') {
        const state = ensureSession(payload.session_id);
        state.revision = state.pendingRevision ?? state.revision;
        send({ kind: 'reply', id: message.id, result: { status: 'ok', value: null } });
        return;
      }
      if (method === 'agent.load.abort') {
        sessions.delete(payload.session_id);
        abortedSessions.push(payload.session_id);
        send({ kind: 'reply', id: message.id, result: { status: 'ok', value: null } });
        return;
      }
      if (method === 'agent.tool') {
        const state = ensureSession(payload.session_id);
        const args = await resolveBody(payload.session_id, payload.operation_id, payload.arguments);
        const token = createHash('sha256')
          .update(`${payload.session_id}:${payload.operation_id}`)
          .digest('hex');
        const isErr = typeof args?.text !== 'string' || args.text.length === 0;
        const event = {
          seq: state.events.length,
          time: Date.now(),
          type: 'ext/note',
          data: { callId: payload.operation_id, ok: !isErr, len: args?.text?.length ?? 0 },
        };
        const resultValue = isErr
          ? {
              value: { ok: false },
              content: [{ type: 'text', text: 'invalid arguments: text is required' }],
              is_error: true,
              enforcement: [],
            }
          : {
              value: { ok: true, length: args.text.length },
              content: [{ type: 'text', text: `saved:${args.text.length}` }],
              is_error: false,
              enforcement: [],
            };
        send({
          kind: 'reply',
          id: message.id,
          result: {
            status: 'ok',
            value: {
              kind: 'staged',
              operation_id: payload.operation_id,
              expected_revision: state.revision,
              token,
              events: [event],
              checkpoint: { schemaVersion: 1, count: state.events.length + 1 },
              result: { kind: 'inline', value: resultValue },
              conclude_turn: false,
            },
          },
        });
        state.stagedEvent = event;
        return;
      }
      if (method === 'operation.receipt') {
        const state = ensureSession(payload.sessionId);
        state.receipts.push(payload);
        if (payload.outcome === 'committed') {
          state.revision = payload.revision;
          if (state.stagedEvent) {
            state.events.push(state.stagedEvent);
            state.stagedEvent = null;
          }
        } else {
          state.stagedEvent = null;
        }
        send({ kind: 'reply', id: message.id, result: { status: 'ok', value: null } });
        return;
      }
      if (method === 'fixture.fail_next_load') {
        failNextLoadEvents = true;
        send({ kind: 'reply', id: message.id, result: { status: 'ok', value: { armed: true } } });
        return;
      }
      if (method === 'fixture.inspect') {
        const state = sessions.get(payload.session_id) ?? { revision: 0, events: [], receipts: [] };
        send({
          kind: 'reply',
          id: message.id,
          result: {
            status: 'ok',
            value: {
              present: sessions.has(payload.session_id),
              revision: state.revision,
              events: state.events,
              receipts: state.receipts,
              aborted: abortedSessions,
            },
          },
        });
        return;
      }
      send({ kind: 'reply', id: message.id, result: { status: 'ok', value: null } });
    } catch (err) {
      send({
        kind: 'reply',
        id: message.id,
        result: { status: 'error', value: String(err?.message ?? err) },
      });
    }
  })();
});
