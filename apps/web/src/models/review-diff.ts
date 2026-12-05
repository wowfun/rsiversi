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
    if (typeof chunk !== "string") {
      this.#pushBytes(chunk);
      return;
    }
    let start = 0;
    for (let end = chunk.indexOf("\n"); end >= 0; end = chunk.indexOf("\n", start)) {
      if (this.#discardingOversizedLine) {
        this.#discardingOversizedLine = false;
      } else if (!this.#carry.length && (end - start) * 3 <= MAXIMUM_DIFF_LINE_BYTES) {
        // A UTF-16 code unit encodes to at most three bytes. A complete line that
        // fits even at that width already has the text the review pane needs.
        const last = end > start && chunk[end - 1] === "\r" ? end - 1 : end;
        this.#processLine(chunk.slice(start, last));
      } else {
        this.#pushBytes(utf8Encoder.encode(chunk.slice(start, end + 1)));
      }
      start = end + 1;
    }
    if (start < chunk.length && !this.#discardingOversizedLine) {
      this.#pushBytes(utf8Encoder.encode(chunk.slice(start)));
    }
  }

  #pushBytes(bytes: Uint8Array): void {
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
    const preview = new TextDecoder().decode(prefixBytes, {stream:true});
    if (this.#currentHunk) {
      this.#appendBody(preview, true);
      return;
    }
    this.#hunks.push({
      header: "@@ truncated @@", oldStart: 1, oldLines: 1, newStart: 1, newLines: 1,
      truncation: "line_too_long",
      lines: [{kind:"meta", text:preview + "…", oldLine:null, newLine:null, truncated:true}],
    });
  }

  #processLine(line: string): void {
    const headerMatch = HUNK_HEADER_RE.exec(line);
    if (headerMatch) {
      const oldStart = Number(headerMatch[1]);
      const oldLines = headerMatch[2] !== undefined ? Number(headerMatch[2]) : 1;
      const newStart = Number(headerMatch[3]);
      const newLines = headerMatch[4] !== undefined ? Number(headerMatch[4]) : 1;
      if (!Number.isSafeInteger(oldStart + oldLines) || !Number.isSafeInteger(newStart + newLines)) {
        this.#currentHunk = null;
        return;
      }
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

    this.#appendBody(line, false);
  }

  #appendBody(line: string, truncated: boolean): void {
    const hunk = this.#currentHunk;
    if (!hunk) return;
    const prefix = line[0];
    let kind: DiffLineKind;
    let oldLine: number | null = null;
    let newLine: number | null = null;
    const hasOld = this.#oldCursor < hunk.oldStart + hunk.oldLines;
    const hasNew = this.#newCursor < hunk.newStart + hunk.newLines;
    if (prefix === "+" && hasNew) {
      kind = "add";
      newLine = this.#newCursor++;
    } else if (prefix === "-" && hasOld) {
      kind = "del";
      oldLine = this.#oldCursor++;
    } else if (prefix === " " && hasOld && hasNew) {
      kind = "context";
      oldLine = this.#oldCursor++;
      newLine = this.#newCursor++;
    } else if (prefix === "\\") {
      kind = "meta";
    } else {
      this.#currentHunk = null;
      return;
    }
    if (truncated) hunk.truncation = "line_too_long";
    hunk.lines.push({kind: truncated ? "meta" : kind,
      text: truncated ? line + "…" : kind === "meta" ? line : line.slice(1),
      oldLine, newLine, truncated,
    });
  }
}
