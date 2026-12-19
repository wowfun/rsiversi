import assert from "node:assert/strict";

export function decodeTerminalInput(frame) {
  assert(frame instanceof Uint8Array);
  const view = new DataView(frame.buffer, frame.byteOffset, frame.byteLength);
  let offset = 20;
  const read = length => new TextDecoder("ascii").decode(frame.subarray(offset, offset += length));
  const target = read(view.getUint16(0));
  const terminal = read(frame[2]);
  const attachment = read(frame[3]);
  const epoch = Number(view.getBigUint64(4));
  const sequence = Number(view.getBigUint64(12));
  const bytes = frame.subarray(offset);
  assert(bytes.length > 0 && bytes.length <= 65536);
  return {target, terminal, attachment, epoch, sequence, bytes};
}
