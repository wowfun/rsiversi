// A delivered frame retains its input or takes the assembled buffer.
// Later pushes never overwrite it. Only incomplete records need scratch.
export class FrameReader {
  constructor(maximum, delimiter) {
    this.maximum = maximum;
    this.delimiter = delimiter;
    this.partial = null;
    this.used = 0;
  }
  push(chunk, receive) {
    let at = 0;
    while (at < chunk.length) {
      const end = chunk.indexOf(this.delimiter, at);
      const stop = end < 0 ? chunk.length : end;
      const next = this.used + stop - at;
      if (next > this.maximum) throw new Error('helper frame exceeds bound');
      if (!this.partial && end >= 0) {
        receive(chunk.subarray(at, end));
      } else {
        if (!this.partial || next > this.partial.length) {
          const capacity = Math.min(this.maximum, Math.max(next, this.used * 2));
          const buffer = Buffer.allocUnsafe(capacity);
          this.partial?.copy(buffer, 0, 0, this.used);
          this.partial = buffer;
        }
        chunk.copy(this.partial, this.used, at, stop);
        this.used = next;
        if (end < 0) return;
        const frame = this.partial.subarray(0, this.used);
        this.partial = null;
        this.used = 0;
        receive(frame);
      }
      at = end + 1;
    }
  }
}
