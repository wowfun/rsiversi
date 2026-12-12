import assert from 'node:assert/strict';
import {decodeMuxFrame, MuxFrameKind} from '../../../apps/web/src/kernel/mux-client.ts';

/** Observe the current socket's model subscriptions without retaining model or tool text in the report. */
export function observeModelSocket(totals, onCall) {
  const subscriptions = new Set();
  const fragments = new Map();
  function observePage(json, binaryLength) {
    const page = JSON.parse(json).body;
    if (page.purpose !== 'conversation') return;
    assert.equal(binaryLength, 0, 'packed model page has a binary attachment');
    assert(!Object.hasOwn(page, 'data'), 'packed model page has inline binary data');
    assert(page.effect_id && page.encoded_bytes > 0);
    const records = page.records ?? [];
    assert(Array.isArray(records));
    totals.pages++;
    totals.records += records.length;
    totals.text_records += records.filter(record => record.k === 'text' || record.k === 'text_part').length;
  }
  return {
    sent({payload}) {
      if (typeof payload !== 'string' || !payload.startsWith('01:')) return;
      const header = payload.slice(0, payload.indexOf('\n'));
      const [, id, path] = header.split(':', 3);
      if (path.endsWith('/session/model-observe/5/stream')) subscriptions.add(Number(id));
      onCall(path);
    },
    received({payload}) {
      if (typeof payload !== 'string') {
        if (payload[0] !== MuxFrameKind.StreamItem) return;
        const frame = decodeMuxFrame(payload);
        if (subscriptions.has(frame.muxId)) observePage(Buffer.from(frame.jsonBytes).toString(), frame.binaryBytes.length);
        return;
      }
      const separator = payload.indexOf('\n');
      const [kind, first, second, third] = payload.slice(0, separator).split(':');
      const id = Number(kind === '90' ? second : first);
      if (!subscriptions.has(id)) return;
      if (kind === '85') observePage(payload.slice(separator + 1), Number(second ?? 0));
      else if (kind === '90' && first === '85') {
        fragments.set(id, {length:Number(third), chunks:[payload.slice(separator + 1)]});
      } else if ((kind === '91' || kind === '92') && fragments.has(id)) {
        const page = fragments.get(id);
        page.chunks.push(payload.slice(separator + 1));
        if (kind === '92') {
          fragments.delete(id);
          observePage(page.chunks.join(''), page.length);
        }
      } else if (kind === '88') {
        subscriptions.delete(id);
        fragments.delete(id);
      }
    },
  };
}
