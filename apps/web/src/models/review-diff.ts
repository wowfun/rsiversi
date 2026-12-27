import { utf8Bytes, utf8Prefix } from "../kernel/utf8.ts";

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

export class StreamingDiffParser {
  // null skips the rest of an oversized line through the next newline.
  #pending: string | null = "";
  #measuredBytes = 0;
  readonly #hunks: ParsedDiffHunk[] = [];
  #currentHunk: ParsedDiffHunk | null = null;
  #oldCursor = 0;
  #newCursor = 0;

  readonly #keepMetadata: boolean;
  constructor({keepMetadata = false} = {}) {
    this.#keepMetadata = keepMetadata;
  }

  pushChunk(chunk: string): void {
    let start = 0;
    while (start < chunk.length) {
      const end = chunk.indexOf("\n", start);
      if (this.#pending !== null) {
        const part = chunk.slice(start, end < 0 ? chunk.length : end);
        const line = this.#pending + part;
        if (this.#tooLong(line, part)) {
          this.#emitTruncatedLine(utf8Prefix(line, 256));
          this.#pending = null;
        } else {
          this.#pending = line;
        }
      }
      if (end < 0) return;
      this.#flushLine();
      start = end + 1;
    }
  }

  finish(): ParsedDiffHunk[] {
    if (this.#pending !== "") this.#flushLine();
    return this.#hunks;
  }

  #tooLong(line: string, part: string): boolean {
    // At most three UTF-8 bytes per UTF-16 code unit. Measure only ambiguous
    // lines, counting each new fragment once after the first measurement.
    if (line.length * 3 <= MAXIMUM_DIFF_LINE_BYTES) return false;
    if (line.length > MAXIMUM_DIFF_LINE_BYTES) return true;
    const unmeasured = this.#measuredBytes ? part : line;
    this.#measuredBytes += utf8Bytes(unmeasured, MAXIMUM_DIFF_LINE_BYTES - this.#measuredBytes);
    return this.#measuredBytes > MAXIMUM_DIFF_LINE_BYTES;
  }

  #flushLine(): void {
    const line = this.#pending;
    if (line !== null) this.#processLine(line.endsWith("\r") ? line.slice(0, -1) : line);
    this.#pending = "";
    this.#measuredBytes = 0;
  }

  #emitTruncatedLine(preview: string): void {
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
        this.#metadata(line);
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

  #metadata(text: string) {
    if (!this.#keepMetadata) return;
    const previous = this.#hunks.at(-1);
    if (previous) previous.lines.push({kind:"meta", text, oldLine:null, newLine:null, truncated:false});
    else this.#hunks.push({header:text, oldStart:0, oldLines:0, newStart:0, newLines:0, lines:[], truncation:"none"});
  }

  #appendBody(line: string, truncated: boolean): void {
    const hunk = this.#currentHunk;
    if (!hunk) return this.#metadata(line);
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
      return this.#metadata(line);
    }
    if (truncated) hunk.truncation = "line_too_long";
    hunk.lines.push({kind: truncated ? "meta" : kind,
      text: truncated ? line + "…" : kind === "meta" ? line : line.slice(1),
      oldLine, newLine, truncated,
    });
  }
}
