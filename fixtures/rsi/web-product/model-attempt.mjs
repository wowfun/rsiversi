// Read-only fixture decoding of the Session protocol's version-2 packed JSON evidence.
// Derived events never replace canonical Facts in hashes or Store operations.
import assert from 'node:assert/strict';

const maximum = 32 * 1024 * 1024 - 4096;
const structuralTypes = new Set([
  'content_started',
  'content_finished',
  'usage',
  'source',
  'warning',
  'finished',
  'failed',
]);
const deltaKinds = {
  text: 'text',
  reasoning: 'reasoning',
  tool_args: 'tool_arguments',
};

export function* attemptEvents(attempt) {
  assert(attempt && typeof attempt === 'object' && !Array.isArray(attempt));
  assert.deepEqual(
    Object.keys(attempt).filter(key => key !== 'scheduled_retry').sort(),
    ['records', 'retain_context', 'v'],
  );
  assert.equal(attempt.v, 2);
  assert.equal(typeof attempt.retain_context, 'boolean');
  assert(Array.isArray(attempt.records) && attempt.records.length > 0);
  assert(Buffer.byteLength(JSON.stringify(attempt), 'utf8') <= maximum);

  let elapsed = 0n;
  let terminal = false;
  let previousDeltaKey = null;

  for (const record of attempt.records) {
    assert(record && typeof record === 'object' && !Array.isArray(record));
    const kind = record.k;
    if (kind in deltaKinds) {
      assert.deepEqual(
        Object.keys(record).filter(key => key !== 'dt').sort(),
        ['i', 'k', 's', 't0'],
      );
      const { i, t0, s } = record;
      const dt = record.dt ?? [];
      assert(Number.isSafeInteger(i) && i >= 0 && i <= 0xffffffff);
      assert(Number.isSafeInteger(t0) && t0 >= 0);
      assert(Array.isArray(s) && s.length > 0);
      assert(Array.isArray(dt) && dt.length === s.length - 1);
      const deltaKey = `${kind}:${i}`;
      assert.notEqual(previousDeltaKey, deltaKey, 'noncanonical uncoalesced delta run');
      assert(!terminal, 'event after terminal');
      const startElapsed = BigInt(t0);
      assert(startElapsed >= elapsed, 'clock moved backwards');
      elapsed = startElapsed;
      const deltaType = deltaKinds[kind];
      for (let idx = 0; idx < s.length; idx++) {
        const text = s[idx];
        assert.equal(typeof text, 'string');
        if (idx > 0) {
          const gap = dt[idx - 1];
          assert(Number.isSafeInteger(gap) && gap >= 0);
          elapsed += BigInt(gap);
          assert(elapsed <= (1n << 64n) - 1n);
        }
        yield {
          elapsed_ms: elapsed.toString(),
          event: { type: 'content_delta', index: i, delta: { type: deltaType, value: text } },
        };
      }
      previousDeltaKey = deltaKey;
    } else if (kind === 'event') {
      assert.deepEqual(Object.keys(record).sort(), ['e', 'k', 't']);
      const { t, e } = record;
      assert(Number.isSafeInteger(t) && t >= 0);
      assert(e && typeof e === 'object' && structuralTypes.has(e.type));
      assert(!terminal, 'event after terminal');
      const nextElapsed = BigInt(t);
      assert(nextElapsed >= elapsed, 'clock moved backwards');
      elapsed = nextElapsed;
      terminal = e.type === 'finished' || e.type === 'failed';
      previousDeltaKey = null;
      yield { elapsed_ms: elapsed.toString(), event: e };
    } else {
      assert.fail(`unknown attempt record kind: ${String(kind)}`);
    }
  }
  assert(terminal, 'missing attempt terminal');
}

export function* modelEvents(facts) {
  for (const fact of facts) {
    if (fact.type !== 'model_attempt_settled') continue;
    let event_index = 0;
    for (const record of attemptEvents(fact.attempt)) {
      yield {
        type: 'attempt_event',
        seq: fact.seq,
        turn_id: fact.turn_id,
        effect_id: fact.effect_id,
        purpose: fact.purpose,
        event_index: event_index++,
        ...record,
      };
    }
  }
}

export function assistantText(facts) {
  return [...modelEvents(facts)]
    .filter(record => record.purpose === 'conversation' && record.event.type === 'content_delta' && record.event.delta.type === 'text')
    .map(record => record.event.delta.value)
    .join('');
}
