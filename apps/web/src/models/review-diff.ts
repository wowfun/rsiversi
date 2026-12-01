/**
 * Bounded cross-page Unified Diff Hunk parser matching `crates/rsi/workspace-review-api/src/hunk_parser.rs`.
 * Enforces the 256 KiB single-line ceiling (`LineTooLong`) without unbounded memory growth.
 */
export const MAXIMUM_DIFF_LINE_BYTES = 256 * 1024;

export type DiffLineKind = "context" | "add" | "del" | "meta";

export interface ParsedDiffLine {
  kind: DiffLineKind;
  text: string;
  oldLine: number | null;
  newLine: number | null;
  truncated: boolean;
}

export interface ParsedDiffHunk {
  header: string;
  oldStart: number;
  oldLines: number;
  newStart: number;
  newLines: number;
  lines: ParsedDiffLine[];
  truncation: "none" | "line_too_long";
}

const HUNK_HEADER_RE = /^@@\s+-(\d+)(?:,(\d+))?\s+\+(\d+)(?:,(\d+))?\s+@@(.*)$/;
const utf8Decoder = new TextDecoder("utf-8", { fatal: false });
const utf8Encoder = new TextEncoder();

export class StreamingDiffParser {
  #carry = new Uint8Array(0);
  #discardingOversizedLine = false;
  readonly #hunks: ParsedDiffHunk[] = [];
  #currentHunk: ParsedDiffHunk | null = null;
  #oldCursor = 0;
  #newCursor = 0;

  pushChunk(chunk: string | Uint8Array): void {
    const bytes = typeof chunk === "string" ? utf8Encoder.encode(chunk) : chunk;
    let offset = 0;

    while (offset < bytes.byteLength) {
      const nlIndex = bytes.indexOf(0x0a, offset);
      if (this.#discardingOversizedLine) {
        if (nlIndex === -1) return;
        this.#discardingOversizedLine = false;
        offset = nlIndex + 1;
        continue;
      }

      if (nlIndex === -1) {
        const remaining = bytes.subarray(offset);
        if (this.#carry.byteLength + remaining.byteLength > MAXIMUM_DIFF_LINE_BYTES) {
          this.#emitTruncatedLine(this.#concatPrefix(remaining));
          this.#carry = new Uint8Array(0);
          this.#discardingOversizedLine = true;
        } else {
          const nextCarry = new Uint8Array(this.#carry.byteLength + remaining.byteLength);
          nextCarry.set(this.#carry, 0);
          nextCarry.set(remaining, this.#carry.byteLength);
          this.#carry = nextCarry;
        }
        return;
      }

      const slice = bytes.subarray(offset, nlIndex);
      offset = nlIndex + 1;

      if (this.#carry.byteLength + slice.byteLength > MAXIMUM_DIFF_LINE_BYTES) {
        this.#emitTruncatedLine(this.#concatPrefix(slice));
        this.#carry = new Uint8Array(0);
        continue;
      }

      let fullLine: Uint8Array;
      if (this.#carry.byteLength === 0) {
        fullLine = slice;
      } else {
        fullLine = new Uint8Array(this.#carry.byteLength + slice.byteLength);
        fullLine.set(this.#carry, 0);
        fullLine.set(slice, this.#carry.byteLength);
        this.#carry = new Uint8Array(0);
      }

      if (fullLine.byteLength > 0 && fullLine[fullLine.byteLength - 1] === 0x0d) {
        fullLine = fullLine.subarray(0, fullLine.byteLength - 1);
      }
      this.#processLine(utf8Decoder.decode(fullLine));
    }
  }

  finish(): ParsedDiffHunk[] {
    if (!this.#discardingOversizedLine && this.#carry.byteLength > 0) {
      let tail = this.#carry;
      if (tail[tail.byteLength - 1] === 0x0d) {
        tail = tail.subarray(0, tail.byteLength - 1);
      }
      this.#processLine(utf8Decoder.decode(tail));
    }
    this.#carry = new Uint8Array(0);
    this.#discardingOversizedLine = false;
    return this.#hunks;
  }

  #concatPrefix(extra: Uint8Array): Uint8Array {
    const cap = Math.min(256, MAXIMUM_DIFF_LINE_BYTES);
    const out = new Uint8Array(cap);
    const first = Math.min(cap, this.#carry.byteLength);
    out.set(this.#carry.subarray(0, first), 0);
    if (first < cap) {
      const second = Math.min(cap - first, extra.byteLength);
      out.set(extra.subarray(0, second), first);
      return out.subarray(0, first + second);
    }
    return out;
  }

  #emitTruncatedLine(prefixBytes: Uint8Array): void {
    const preview = utf8Decoder.decode(prefixBytes);
    let oldLine: number | null = null;
    let newLine: number | null = null;
    if (!this.#currentHunk) {
      this.#currentHunk = {
        header: "@@ truncated @@",
        oldStart: 1,
        oldLines: 1,
        newStart: 1,
        newLines: 1,
        lines: [],
        truncation: "line_too_long",
      };
      this.#hunks.push(this.#currentHunk);
    } else {
      this.#currentHunk.truncation = "line_too_long";
      const firstByte = prefixBytes[0];
      if (firstByte === 0x2b) {
        newLine = this.#newCursor++;
      } else if (firstByte === 0x2d) {
        oldLine = this.#oldCursor++;
      } else if (firstByte === 0x20) {
        oldLine = this.#oldCursor++;
        newLine = this.#newCursor++;
      }
    }
    this.#currentHunk.lines.push({
      kind: "meta",
      text: `${preview}… [>256 KiB truncated]`,
      oldLine,
      newLine,
      truncated: true,
    });
  }

  #processLine(line: string): void {
    const headerMatch = HUNK_HEADER_RE.exec(line);
    if (headerMatch) {
      const oldStart = Number(headerMatch[1]);
      const oldLines = headerMatch[2] !== undefined ? Number(headerMatch[2]) : 1;
      const newStart = Number(headerMatch[3]);
      const newLines = headerMatch[4] !== undefined ? Number(headerMatch[4]) : 1;
      this.#oldCursor = oldStart;
      this.#newCursor = newStart;
      this.#currentHunk = {
        header: line,
        oldStart,
        oldLines,
        newStart,
        newLines,
        lines: [],
        truncation: "none",
      };
      this.#hunks.push(this.#currentHunk);
      return;
    }

    if (!this.#currentHunk) return;
    if (line.startsWith("+")) {
      this.#currentHunk.lines.push({
        kind: "add",
        text: line.slice(1),
        oldLine: null,
        newLine: this.#newCursor++,
        truncated: false,
      });
    } else if (line.startsWith("-")) {
      this.#currentHunk.lines.push({
        kind: "del",
        text: line.slice(1),
        oldLine: this.#oldCursor++,
        newLine: null,
        truncated: false,
      });
    } else if (line.startsWith(" ")) {
      this.#currentHunk.lines.push({
        kind: "context",
        text: line.slice(1),
        oldLine: this.#oldCursor++,
        newLine: this.#newCursor++,
        truncated: false,
      });
    } else if (line.startsWith("\\")) {
      this.#currentHunk.lines.push({
        kind: "meta",
        text: line,
        oldLine: null,
        newLine: null,
        truncated: false,
      });
    }
  }
}
