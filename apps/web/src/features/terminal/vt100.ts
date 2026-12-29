// Pure TypeScript typed-array VT100 terminal screen buffer and coalesced DOM projector.
// Zero third-party dependencies; bounded to 1..=500 cols, 1..=200 rows, <= 1,000 scrollback lines,
// and constant-space OSC/DCS/APC/PM/SOS discard.

import { AnsiStyle, ATTR_INVERSE, cellColor, classNamesFor, packedRgb, MAX_CSI_PARAMS } from "../../primitives/ansi.ts";

export const MIN_COLS = 1;
export const MAX_COLS = 500;
export const MIN_ROWS = 1;
export const MAX_ROWS = 200;
export const DEFAULT_SCROLLBACK = 1000;
const SPACE = 0x20;
const WIDE_TAIL = 0xffff_ffff;
const HAS_WIDE = 1;
const WRAP = 2;
const WRAP_PAD = 4;

const ParseState = {
  Ground: 0,
  Escape: 1,
  EscapeIntermediate: 2,
  CsiEntry: 3,
  CsiParam: 4,
  CsiIgnore: 5,
  OscString: 6,
  DcsString: 7,
} as const;
type ParseStateValue = (typeof ParseState)[keyof typeof ParseState];

export function clampCols(cols: number): number {
  const n = Math.trunc(Number.isFinite(cols) ? cols : 80);
  return n < MIN_COLS ? MIN_COLS : n > MAX_COLS ? MAX_COLS : n;
}

export function clampRows(rows: number): number {
  const n = Math.trunc(Number.isFinite(rows) ? rows : 24);
  return n < MIN_ROWS ? MIN_ROWS : n > MAX_ROWS ? MAX_ROWS : n;
}

export function charCellWidth(cp: number): 0 | 1 | 2 {
  if (cp >= 0x20 && cp < 0x7f) return 1;
  if (cp < 0x20 || (cp >= 0x7f && cp < 0xa0)) return 0;
  // Zero-width combining marks and format characters.
  if (
    (cp >= 0x0300 && cp <= 0x036f) ||
    (cp >= 0x1ab0 && cp <= 0x1aff) ||
    (cp >= 0x1dc0 && cp <= 0x1dff) ||
    (cp >= 0x200b && cp <= 0x200f) ||
    (cp >= 0x20d0 && cp <= 0x20ff) ||
    (cp >= 0xfe00 && cp <= 0xfe0f) ||
    (cp >= 0xfe20 && cp <= 0xfe2f) ||
    (cp >= 0xe0100 && cp <= 0xe01ef)
  ) {
    return 0;
  }
  // East Asian Wide / Fullwidth + emoji blocks.
  if (
    cp >= 0x1100 && (
      cp <= 0x115f ||
      cp === 0x2329 || cp === 0x232a ||
      (cp >= 0x2e80 && cp <= 0x303e) ||
      (cp >= 0x3041 && cp <= 0x33ff) ||
      (cp >= 0x3400 && cp <= 0x4dbf) ||
      (cp >= 0x4e00 && cp <= 0x9fff) ||
      (cp >= 0xa000 && cp <= 0xa4cf) ||
      (cp >= 0xa960 && cp <= 0xa97f) ||
      (cp >= 0xac00 && cp <= 0xd7a3) ||
      (cp >= 0xf900 && cp <= 0xfaff) ||
      (cp >= 0xfe10 && cp <= 0xfe19) ||
      (cp >= 0xfe30 && cp <= 0xfe6f) ||
      (cp >= 0xff00 && cp <= 0xff60) ||
      (cp >= 0xffe0 && cp <= 0xffe6) ||
      (cp >= 0x1f300 && cp <= 0x1faff) ||
      (cp >= 0x20000 && cp <= 0x3fffd)
    )
  ) {
    return 2;
  }
  return 1;
}

interface SavedCursor {
  row: number;
  col: number;
  fgFlags: number;
  bg: number;
  wrapPending: boolean;
}

type MarkedRow = (string | undefined)[];

interface ScreenBuffer {
  capRows: number;
  dispTop: number;
  sbCount: number;
  codes: Uint32Array;
  fgFlags: Uint32Array;
  bg: Uint32Array;
  rowFlags: Uint8Array;
  graphemes: (MarkedRow | undefined)[] | null;
}

function createBuffer(cols: number, capRows: number): ScreenBuffer {
  const size = cols * capRows;
  return {
    capRows,
    dispTop: 0,
    sbCount: 0,
    // C0 controls never become glyphs. Zero is an unwritten space.
    codes: new Uint32Array(size),
    fgFlags: new Uint32Array(size),
    bg: new Uint32Array(size),
    rowFlags: new Uint8Array(capRows),
    graphemes: null,
  };
}

export interface TerminalAppearance {
  title?: string;
  foreground?: number[];
  background?: number[];
  cursor?: number[];
  palette?: Record<string,number[]>;
}

export class Vt100Screen {
  shellTitle?: string;
  viewportClass = "rsi-terminal-view";
  #palette?: Uint32Array;
  #cols: number;
  #rows: number;
  #maxScrollback: number;

  #primary: ScreenBuffer;
  #alt: ScreenBuffer | null = null;
  #altActive = false;

  // Cursor and SGR state.
  #row = 0;
  #col = 0;
  #wrapPending = false;
  readonly #style = new AnsiStyle();
  #scrollTop = 0;
  #scrollBottom: number;
  #autoWrap = true;
  #cursorVisible = true;
  #bracketedPaste = false;
  #applicationCursor = false;
  #sgrMouse = false;
  #mouseTracking = 0;
  #historyOffset = 0;
  #savedPrimary: SavedCursor | null = null;
  #savedAlt: SavedCursor | null = null;

  // Incremental parser state.
  #state: ParseStateValue = ParseState.Ground;
  #csiPrivate = 0;
  #reports = "";
  #csiParams = new Int32Array(MAX_CSI_PARAMS);
  #csiParamCount = 0;
  #csiParamHasDigit = false;
  #csiParamVal = 0;
  #stringEscape = false;

  // Incremental UTF-8 decoder state.
  #utf8Code = 0;
  #utf8Need = 0;
  #utf8Min = 0;

  // Dirty row tracking for macrotask DOM projection.
  #dirtyRows: Uint8Array;
  #allDirty = true;
  #anyDirty = true;
  #lastCursorRow = 0;
  #lastCursorCol = 0;

  constructor(cols = 80, rows = 24, maxScrollback = DEFAULT_SCROLLBACK) {
    this.#cols = clampCols(cols);
    this.#rows = clampRows(rows);
    this.#maxScrollback = Math.max(0, Math.min(DEFAULT_SCROLLBACK, Math.trunc(maxScrollback)));
    this.#primary = createBuffer(this.#cols, this.#maxScrollback + this.#rows);
    this.#scrollBottom = this.#rows - 1;
    this.#dirtyRows = new Uint8Array(this.#rows);
  }

  /** The PTY filter supplies complete display overrides, never raw control payloads. */
  setAppearance({title, foreground, background, cursor, palette}: TerminalAppearance) {
    if (title !== undefined && (typeof title !== "string" || title.length > 240 ||
      /[\x00-\x1f\x7f-\x9f]/.test(title) || [...title].length > 120)) throw Error("Invalid terminal title");
    let colors: Uint32Array | undefined;
    if (palette) {
      colors = new Uint32Array(256);
      for (const key in palette) {
        const index = Number(key);
        if (!Number.isInteger(index) || index < 0 || index > 255) throw Error("Invalid terminal palette index");
        colors[index] = packedRgb(palette[key]!);
      }
    }
    this.viewportClass = "rsi-terminal-view" +
      (foreground ? cellColor("fg", packedRgb(foreground)) : "") +
      (background ? cellColor("bg", packedRgb(background)) : "") +
      (cursor ? cellColor("cursor", packedRgb(cursor)) : "");
    this.shellTitle = title;
    if (this.#palette || colors) this.#markAllDirty();
    this.#palette = colors;
  }

  get cols(): number { return this.#cols; }
  get rows(): number { return this.#rows; }
  get cursorRow(): number { return this.#row; }
  get cursorCol(): number { return this.#col; }
  get cursorVisible(): boolean { return this.#cursorVisible; }
  get altScreenActive(): boolean { return this.#altActive; }
  get bracketedPaste(): boolean { return this.#bracketedPaste; }
  get scrollbackLength(): number { return this.#primary.sbCount; }
  get applicationCursor(): boolean { return this.#applicationCursor; }
  get mouseTracking(): number { return this.#sgrMouse ? this.#mouseTracking : 0; }
  get historyOffset(): number { return this.#altActive ? 0 : this.#historyOffset; }

  scrollHistory(lines: number): boolean {
    if (this.#altActive) return false;
    const offset = Math.max(0, Math.min(this.#primary.sbCount, this.#historyOffset + lines));
    if (offset === this.#historyOffset) return false;
    this.#historyOffset = offset;
    this.#markAllDirty();
    return true;
  }

  #active(): ScreenBuffer {
    return this.#altActive && this.#alt ? this.#alt : this.#primary;
  }

  #physRow(buf: ScreenBuffer, visibleRow: number): number {
    const p = buf.dispTop + visibleRow;
    return p < 0 ? p + buf.capRows : p >= buf.capRows ? p - buf.capRows : p;
  }

  #markRow(row: number): void {
    if (row >= 0 && row < this.#rows) {
      this.#dirtyRows[row] = 1;
      this.#anyDirty = true;
    }
  }

  #markAllDirty(): void {
    this.#allDirty = true;
    this.#anyDirty = true;
  }

  #clearRowPhys(buf: ScreenBuffer, phys: number, bg: number, cols = this.#cols): void {
    const base = phys * cols;
    const end = base + cols;
    buf.codes.fill(SPACE, base, end);
    buf.fgFlags.fill(0, base, end);
    buf.bg.fill(bg, base, end);
    buf.rowFlags[phys] = 0;
    if (buf.graphemes?.[phys]) buf.graphemes[phys] = undefined;
  }

  reset(): void {
    this.#altActive = false;
    this.#alt = null;
    this.#primary.dispTop = 0;
    this.#primary.sbCount = 0;
    const visCells = this.#rows * this.#cols;
    this.#primary.codes.fill(SPACE, 0, visCells);
    this.#primary.fgFlags.fill(0, 0, visCells);
    this.#primary.bg.fill(0, 0, visCells);
    this.#primary.rowFlags.fill(0, 0, this.#rows);
    this.#primary.graphemes = null;
    this.#row = 0;
    this.#col = 0;
    this.#wrapPending = false;
    this.#style.fgFlags = 0;
    this.#style.bg = 0;
    this.#scrollTop = 0;
    this.#scrollBottom = this.#rows - 1;
    this.#autoWrap = true;
    this.#cursorVisible = true;
    this.#bracketedPaste = false;
    this.#applicationCursor = this.#sgrMouse = false;
    this.#mouseTracking = this.#historyOffset = 0;
    this.#savedPrimary = null;
    this.#savedAlt = null;
    this.#state = ParseState.Ground;
    this.#csiPrivate = 0;
    this.#csiParamCount = 0;
    this.#csiParamHasDigit = false;
    this.#csiParamVal = 0;
    this.#stringEscape = false;
    this.#utf8Code = 0;
    this.#utf8Need = 0;
    this.#utf8Min = 0;
    this.#markAllDirty();
  }

  resize(nextCols: number, nextRows: number): void {
    const cols = clampCols(nextCols);
    const rows = clampRows(nextRows);
    if (cols === this.#cols && rows === this.#rows) return;
    const cursor = this.#altActive ? this.#savedPrimary?.row ?? this.#row : this.#row;
    const primary = this.#resizeGrid(this.#primary, cols, rows, cursor);
    this.#primary = primary.buffer;
    if (this.#altActive) {
      if (this.#savedPrimary) this.#savedPrimary.row = primary.cursor;
    } else {
      this.#row = primary.cursor;
    }
    if (this.#alt) this.#alt = this.#resizeGrid(this.#alt, cols, rows, 0).buffer;
    this.#cols = cols;
    this.#rows = rows;
    this.#scrollTop = 0;
    this.#scrollBottom = rows - 1;
    if (this.#row >= rows) this.#row = rows - 1;
    if (this.#col >= cols) this.#col = cols - 1;
    this.#wrapPending = false;
    this.#dirtyRows = new Uint8Array(rows);
    this.#markAllDirty();
  }

  #resizeGrid(old: ScreenBuffer, cols: number, rows: number, cursor: number) {
    const primary = old === this.#primary;
    const history = primary ? this.#maxScrollback : 0;
    const capacity = rows + history;
    const oldCols = this.#cols;
    const reuse = oldCols === cols && capacity <= old.capRows;
    const buffer = reuse ? old : createBuffer(cols, capacity);
    let before = old.sbCount + cursor;
    let liveTop = old.sbCount;
    let viewedTop = liveTop - this.#historyOffset;

    if (!reuse) {
      // Repack completed lines directly into the bounded ring. A full-screen
      // app and the cursor line own exact cell positions, not flowed text.
      let output = 0;
      let used = 0;
      for (let row = -old.sbCount; row < cursor; row++) {
        if (row === 0) liveTop = output;
        if (row === -this.#historyOffset) viewedTop = output;
        const source = this.#physRow(old, row);
        const flags = old.rowFlags[source]!;
        const start = source * oldCols;
        const continued = (flags & WRAP) !== 0 && row + 1 < cursor;
        let end = oldCols;
        if ((flags & WRAP_PAD) && old.codes[start + end - 1]! <= SPACE) end--;
        if (!continued) {
          while (end > 0 && old.codes[start + end - 1]! <= SPACE && !old.bg[start + end - 1]
            && !old.fgFlags[start + end - 1] && !old.graphemes?.[source]?.[end - 1]) end--;
        }
        let from = 0;
        while (from < end) {
          const dest = output % capacity;
          if (used === 0 && output >= capacity) this.#clearRowPhys(buffer, dest, 0, cols);
          let length = Math.min(end - from, cols - used);
          const split = from + length < end && old.codes[start + from + length] === WIDE_TAIL;
          if (split && cols === 1) {
            from += 2;
            continue;
          }
          if (split) length--;
          this.#copyCells(old, source, from, buffer, dest, used, length, cols);
          from += length;
          used += length;
          if (from < end) {
            buffer.rowFlags[dest] = buffer.rowFlags[dest]! | WRAP | (split ? WRAP_PAD : 0);
            used = 0;
            output++;
          }
        }
        if (!continued) {
          if (!used && output >= capacity) this.#clearRowPhys(buffer, output % capacity, 0, cols);
          output++;
          used = 0;
        }
      }
      before = output;
    }
    // Shrink unused space below the cursor first. Pull rows from history
    // when the viewport grows or completed lines combine on a wider grid.
    const addedRows = cursor === this.#rows - 1 ? Math.max(0, rows - this.#rows) : 0;
    const occupied = cursor === 0 ? 0 : Math.max(cursor, before - liveTop);
    const visible = Math.min(rows - 1, before, occupied + addedRows);
    const top = before - visible;
    buffer.dispTop = reuse ? this.#physRow(old, cursor - visible) : top % capacity;
    buffer.sbCount = Math.min(history, top);
    if (primary && this.#historyOffset) {
      this.#historyOffset = Math.max(0, Math.min(buffer.sbCount, top - viewedTop));
    }
    for (let i = 0; i < rows - visible; i++) {
      const dest = this.#physRow(buffer, visible + i);
      if (cursor + i >= this.#rows) {
        if (reuse || before + i >= capacity) this.#clearRowPhys(buffer, dest, 0, cols);
      } else if (!reuse) {
        if (before + i >= capacity) this.#clearRowPhys(buffer, dest, 0, cols);
        const src = this.#physRow(old, cursor + i);
        const split = cols < oldCols && old.codes[src * oldCols + cols] === WIDE_TAIL;
        this.#copyCells(old, src, 0, buffer, dest, 0, split ? cols - 1 : Math.min(cols, oldCols), cols);
      }
    }
    return { buffer, cursor: visible };
  }

  #copyCells(
    old: ScreenBuffer, src: number, from: number,
    next: ScreenBuffer, dest: number, offset: number,
    length: number, cols: number,
  ): void {
    const srcStart = src * this.#cols + from;
    const dstStart = dest * cols + offset;
    for (let i = 0; i < length; i++) {
      next.codes[dstStart + i] = old.codes[srcStart + i]!;
      next.fgFlags[dstStart + i] = old.fgFlags[srcStart + i]!;
      next.bg[dstStart + i] = old.bg[srcStart + i]!;
    }
    if (old.rowFlags[src]! & HAS_WIDE) next.rowFlags[dest] = HAS_WIDE;
    const marks = old.graphemes?.[src];
    if (marks) {
      const target = (next.graphemes ??= [])[dest] ??= [];
      for (let i = 0; i < length; i++) target[offset + i] = marks[from + i];
    }
  }

  writeText(text: string): void {
    const encoder = sharedEncoder;
    this.writeBytes(encoder.encode(text));
  }

  writeBytes(bytes: Uint8Array): string {
    const len = bytes.length;
    let i = 0;
    while (i < len) {
      // Ultra-fast Ground ASCII printable + CR/LF run loop using O(1) circular row ring.
      if (this.#state === ParseState.Ground && this.#utf8Need === 0) {
        const buf = this.#active();
        const codes = buf.codes;
        const fgArr = buf.fgFlags;
        const bgArr = buf.bg;
        const rowFlags = buf.rowFlags;
        const cols = this.#cols;
        const capRows = buf.capRows;
        const fg = this.#style.fgFlags;
        const bg = this.#style.bg;
        const graphemes = buf.graphemes;
        const autoWrap = this.#autoWrap;
        let r = this.#row;
        let c = this.#col;
        let wrap = this.#wrapPending;
        let phys = buf.dispTop + r;
        if (phys >= capRows) phys -= capRows;
        let rowBase = phys * cols;
        while (i < len) {
          let b = bytes[i]!;
          if (b >= 0x20 && b < 0x7f) {
            if (!wrap && !(rowFlags[phys]! & HAS_WIDE) && !graphemes?.[phys]) {
              let limit = i + (cols - c);
              if (limit > len) limit = len;
              let idx = rowBase + c;
              const startI = i;
              do {
                codes[idx] = b;
                fgArr[idx] = fg;
                bgArr[idx] = bg;
                idx++;
                i++;
                if (i >= limit) break;
                b = bytes[i]!;
              } while (b >= 0x20 && b < 0x7f);
              const written = i - startI;
              c += written;
              if (!this.#allDirty) this.#dirtyRows[r] = 1;
              this.#anyDirty = true;
              if (c >= cols) {
                c = cols - 1;
                if (autoWrap) wrap = true;
              }
              continue;
            }
            if (wrap) {
              rowFlags[phys] = rowFlags[phys]! | WRAP;
              wrap = false;
              c = 0;
              this.#row = r;
              this.#col = 0;
              this.#wrapPending = false;
              this.#lineFeed();
              r = this.#row;
              phys = buf.dispTop + r;
              if (phys >= capRows) phys -= capRows;
              rowBase = phys * cols;
            }
            const idx = rowBase + c;
            this.#clearCell(buf, phys, c);
            codes[idx] = b;
            fgArr[idx] = fg;
            bgArr[idx] = bg;
            if (!this.#allDirty) this.#dirtyRows[r] = 1;
            this.#anyDirty = true;
            if (c + 1 >= cols) {
              if (autoWrap) wrap = true;
            } else {
              c++;
            }
            i++;
            continue;
          }
          if (b === 0x0d) {
            wrap = false;
            c = 0;
            i++;
            continue;
          }
          if (b === 0x0a) {
            wrap = false;
            i++;
            if (r === this.#scrollBottom) {
              if (this.#scrollTop === 0 && this.#scrollBottom === this.#rows - 1) {
                const nextTop = buf.dispTop + 1;
                buf.dispTop = nextTop === capRows ? 0 : nextTop;
                if (!this.#altActive) {
                  if (buf.sbCount < this.#maxScrollback) buf.sbCount++;
                  if (this.#historyOffset && this.#historyOffset < buf.sbCount) this.#historyOffset++;
                }
                phys = buf.dispTop + r;
                if (phys >= capRows) phys -= capRows;
                rowBase = phys * cols;
                codes.fill(SPACE, rowBase, rowBase + cols);
                fgArr.fill(0, rowBase, rowBase + cols);
                bgArr.fill(bg, rowBase, rowBase + cols);
                rowFlags[phys] = 0;
                if (graphemes?.[phys]) graphemes[phys] = undefined;
                this.#allDirty = true;
                this.#anyDirty = true;
              } else {
                this.#row = r;
                this.#col = c;
                this.#wrapPending = false;
                this.#scrollUp(this.#scrollTop, this.#scrollBottom, 1);
                r = this.#row;
                phys = buf.dispTop + r;
                if (phys >= capRows) phys -= capRows;
                rowBase = phys * cols;
              }
            } else if (r + 1 < this.#rows) {
              r++;
              phys = buf.dispTop + r;
              if (phys >= capRows) phys -= capRows;
              rowBase = phys * cols;
            }
            continue;
          }
          break;
        }
        this.#row = r;
        this.#col = c;
        this.#wrapPending = wrap;
        if (i >= len) break;
      }

      const b = bytes[i++]!;
      // Fast-path UTF-8 continuation bytes when in Ground state.
      if (this.#state === ParseState.Ground) {
        if (this.#utf8Need > 0) {
          if ((b & 0xc0) === 0x80) {
            this.#utf8Code = (this.#utf8Code << 6) | (b & 0x3f);
            this.#utf8Need--;
            if (this.#utf8Need === 0) {
              const cp = this.#utf8Code;
              const min = this.#utf8Min;
              this.#utf8Code = 0;
              this.#utf8Min = 0;
              if (cp < min || cp > 0x10ffff || (cp >= 0xd800 && cp <= 0xdfff)) {
                this.#putCodePoint(0xfffd);
              } else {
                this.#putCodePoint(cp);
              }
            }
            continue;
          }
          // Malformed continuation: emit replacement and reprocess current byte.
          this.#utf8Need = 0;
          this.#utf8Code = 0;
          this.#utf8Min = 0;
          this.#putCodePoint(0xfffd);
          i--;
          continue;
        }
        if (b >= 0x80) {
          if ((b & 0xe0) === 0xc0) {
            this.#utf8Code = b & 0x1f;
            this.#utf8Need = 1;
            this.#utf8Min = 0x80;
          } else if ((b & 0xf0) === 0xe0) {
            this.#utf8Code = b & 0x0f;
            this.#utf8Need = 2;
            this.#utf8Min = 0x800;
          } else if ((b & 0xf8) === 0xf0) {
            this.#utf8Code = b & 0x07;
            this.#utf8Need = 3;
            this.#utf8Min = 0x10000;
          } else {
            this.#putCodePoint(0xfffd);
          }
          continue;
        }
      } else if (this.#utf8Need > 0) {
        this.#utf8Need = 0;
        this.#utf8Code = 0;
        this.#utf8Min = 0;
      }

      this.#handleByte(b);
    }
    const reports = this.#reports;
    this.#reports = "";
    return reports;
  }

  #handleByte(b: number): void {
    switch (this.#state) {
      case ParseState.Ground:
        if (b === 0x1b) {
          this.#state = ParseState.Escape;
        } else if (b < 0x20) {
          this.#executeC0(b);
        } else if (b >= 0x20 && b < 0x7f) {
          this.#putCodePoint(b);
        }
        return;

      case ParseState.Escape:
        if (b === 0x5b) { // '['
          this.#state = ParseState.CsiEntry;
          this.#csiPrivate = 0;
          this.#csiParamCount = 0;
          this.#csiParamHasDigit = false;
          this.#csiParamVal = 0;
        } else if (b === 0x5d) { // ']' OSC
          this.#state = ParseState.OscString;
        } else if (b === 0x50 || b === 0x5f || b === 0x5e || b === 0x58) { // P _ ^ X (DCS/APC/PM/SOS)
          this.#state = ParseState.DcsString;
        } else if (b >= 0x20 && b <= 0x2f) { // charset / intermediate
          this.#state = ParseState.EscapeIntermediate;
        } else if (b === 0x37) { // '7' DECSC
          this.#saveCursor();
          this.#state = ParseState.Ground;
        } else if (b === 0x38) { // '8' DECRC
          this.#restoreCursor();
          this.#state = ParseState.Ground;
        } else if (b === 0x44) { // 'D' IND
          this.#wrapPending = false;
          this.#lineFeed();
          this.#state = ParseState.Ground;
        } else if (b === 0x45) { // 'E' NEL
          this.#wrapPending = false;
          this.#col = 0;
          this.#lineFeed();
          this.#state = ParseState.Ground;
        } else if (b === 0x4d) { // 'M' RI
          this.#wrapPending = false;
          if (this.#row === this.#scrollTop) {
            this.#scrollDown(this.#scrollTop, this.#scrollBottom, 1);
          } else if (this.#row > 0) {
            this.#row--;
          }
          this.#state = ParseState.Ground;
        } else if (b === 0x63) { // 'c' RIS
          this.reset();
        } else if (b === 0x1b) {
          // Stay in Escape.
        } else {
          this.#state = ParseState.Ground;
        }
        return;

      case ParseState.EscapeIntermediate:
        if (b >= 0x30 && b <= 0x7e) {
          this.#state = ParseState.Ground;
        } else if (b === 0x1b) {
          this.#state = ParseState.Escape;
        } else if (b < 0x20) {
          this.#executeC0(b);
        }
        return;

      case ParseState.CsiEntry:
        if (b === 0x3f || b === 0x3e || b === 0x3d || b === 0x21) { // ? > = !
          this.#csiPrivate = b;
          this.#state = ParseState.CsiParam;
          return;
        }
        this.#state = ParseState.CsiParam;
        this.#handleCsiParam(b);
        return;

      case ParseState.CsiParam:
        this.#handleCsiParam(b);
        return;

      case ParseState.CsiIgnore:
        if (b >= 0x40 && b <= 0x7e) {
          this.#state = ParseState.Ground;
        } else if (b === 0x1b) {
          this.#state = ParseState.Escape;
        }
        return;

      case ParseState.OscString:
      case ParseState.DcsString:
        if (b === 0x18 || b === 0x1a || (this.#stringEscape && b === 0x5c) ||
            (b === 0x07 && this.#state === ParseState.OscString)) {
          this.#state = ParseState.Ground;
        }
        this.#stringEscape = b === 0x1b;
        return;
    }
  }

  #handleCsiParam(b: number): void {
    if (b >= 0x30 && b <= 0x39) {
      this.#csiParamHasDigit = true;
      const next = this.#csiParamVal * 10 + (b - 0x30);
      this.#csiParamVal = next > 65535 ? 65535 : next;
      return;
    }
    if (b === 0x3b || b === 0x3a) { // ';' or ':'
      if (this.#csiParamCount < MAX_CSI_PARAMS) {
        this.#csiParams[this.#csiParamCount++] = this.#csiParamHasDigit ? this.#csiParamVal : -1;
      }
      this.#csiParamHasDigit = false;
      this.#csiParamVal = 0;
      return;
    }
    if (b >= 0x40 && b <= 0x7e) {
      if (this.#csiParamHasDigit || this.#csiParamCount > 0) {
        if (this.#csiParamCount < MAX_CSI_PARAMS) {
          this.#csiParams[this.#csiParamCount++] = this.#csiParamHasDigit ? this.#csiParamVal : -1;
        }
      }
      this.#dispatchCsi(b);
      this.#state = ParseState.Ground;
      return;
    }
    if (b === 0x1b) {
      this.#state = ParseState.Escape;
      return;
    }
    if (b < 0x20) {
      this.#executeC0(b);
      return;
    }
    this.#state = ParseState.CsiIgnore;
  }

  #param(index: number, fallback: number): number {
    if (index >= this.#csiParamCount) return fallback;
    const v = this.#csiParams[index]!;
    return v <= 0 ? fallback : v;
  }

  #paramZero(index: number): number {
    if (index >= this.#csiParamCount) return 0;
    const v = this.#csiParams[index]!;
    return v < 0 ? 0 : v;
  }

  #executeC0(b: number): void {
    switch (b) {
      case 0x08: // BS
        this.#wrapPending = false;
        if (this.#col > 0) this.#col--;
        return;
      case 0x09: { // TAB
        this.#wrapPending = false;
        const next = ((this.#col >> 3) + 1) << 3;
        this.#col = next >= this.#cols ? this.#cols - 1 : next;
        return;
      }
      case 0x0a: // LF
      case 0x0b: // VT
      case 0x0c: // FF
        this.#wrapPending = false;
        this.#lineFeed();
        return;
      case 0x0d: // CR
        this.#wrapPending = false;
        this.#col = 0;
        return;
      default:
        return;
    }
  }

  #putCodePoint(cp: number): void {
    const width = charCellWidth(cp);
    const buf = this.#active();
    const cols = this.#cols;
    if (width === 0) {
      // Attach combining mark to preceding cell when present.
      const targetCol = this.#wrapPending ? this.#col : this.#col - 1;
      if (targetCol >= 0) {
        let c = targetCol;
        const phys = this.#physRow(buf, this.#row);
        let idx = phys * cols + c;
        if (buf.codes[idx] === WIDE_TAIL && c > 0) {
          c--;
          idx--;
        }
        const base = buf.codes[idx]!;
        if (base > SPACE && base !== WIDE_TAIL) {
          const row = ((buf.graphemes ??= [])[phys] ??= []);
          const existing = row[c] ?? String.fromCodePoint(base);
          if (existing.length < 16) {
            row[c] = existing + String.fromCodePoint(cp);
            this.#markRow(this.#row);
          }
        }
      }
      return;
    }

    if (width === 2 && cols < 2) {
      // Narrow 1-column terminal cannot fit a 2-column glyph cleanly.
      return;
    }

    if (this.#wrapPending) {
      const previous = this.#physRow(buf, this.#row);
      buf.rowFlags[previous] = buf.rowFlags[previous]! | WRAP;
      this.#wrapPending = false;
      this.#col = 0;
      this.#lineFeed();
    }

    if (width === 2 && this.#col === cols - 1) {
      // Double-width glyph at last column wraps to column 0 of next row.
      const edgePhys = this.#physRow(buf, this.#row);
      const edgeIdx = edgePhys * cols + this.#col;
      this.#clearCell(buf, edgePhys, this.#col);
      buf.codes[edgeIdx] = SPACE;
      buf.fgFlags[edgeIdx] = this.#style.fgFlags;
      buf.bg[edgeIdx] = this.#style.bg;
      this.#markRow(this.#row);
      if (this.#autoWrap) {
        buf.rowFlags[edgePhys] = buf.rowFlags[edgePhys]! | WRAP | WRAP_PAD;
        this.#col = 0;
        this.#lineFeed();
      } else {
        return;
      }
    }

    const phys = this.#physRow(buf, this.#row);
    const idx = phys * cols + this.#col;
    this.#clearCell(buf, phys, this.#col);
    if (width === 2) {
      this.#clearCell(buf, phys, this.#col + 1);
      buf.rowFlags[phys] = buf.rowFlags[phys]! | HAS_WIDE;
      buf.codes[idx] = cp;
      buf.fgFlags[idx] = this.#style.fgFlags;
      buf.bg[idx] = this.#style.bg;
      buf.codes[idx + 1] = WIDE_TAIL;
      buf.fgFlags[idx + 1] = this.#style.fgFlags;
      buf.bg[idx + 1] = this.#style.bg;
      this.#markRow(this.#row);
      if (this.#col + 2 >= cols) {
        if (this.#autoWrap) this.#wrapPending = true;
        this.#col = cols - 1;
      } else {
        this.#col += 2;
      }
    } else {
      buf.codes[idx] = cp;
      buf.fgFlags[idx] = this.#style.fgFlags;
      buf.bg[idx] = this.#style.bg;
      this.#markRow(this.#row);
      if (this.#col + 1 >= cols) {
        if (this.#autoWrap) this.#wrapPending = true;
      } else {
        this.#col++;
      }
    }
  }

  #splitWide(buf: ScreenBuffer, phys: number, col: number): void {
    const idx = phys * this.#cols + col;
    if (col >= this.#cols || buf.codes[idx] !== WIDE_TAIL) return;
    buf.codes.fill(SPACE, idx - 1, idx + 1);
    buf.fgFlags.fill(0, idx - 1, idx + 1);
    buf.bg.fill(0, idx - 1, idx + 1);
    const marks = buf.graphemes?.[phys];
    if (marks) marks[col - 1] = undefined;
  }

  #clearCell(buf: ScreenBuffer, phys: number, col: number): void {
    if (buf.rowFlags[phys]! & HAS_WIDE) {
      const isTail = buf.codes[phys * this.#cols + col] === WIDE_TAIL;
      this.#splitWide(buf, phys, isTail ? col : col + 1);
    }
    const marks = buf.graphemes?.[phys];
    if (marks) marks[col] = undefined;
  }

  #eraseRange(row: number, startCol: number, endColExclusive: number): void {
    const buf = this.#active();
    const cols = this.#cols;
    const start = Math.max(0, startCol);
    const end = Math.min(cols, endColExclusive);
    if (start >= end) return;
    const phys = this.#physRow(buf, row);
    if (buf.rowFlags[phys]! & HAS_WIDE) {
      this.#splitWide(buf, phys, start);
      this.#splitWide(buf, phys, end);
    }
    this.#clearCells(buf, phys, start, end);
    this.#markRow(row);
  }

  #clearCells(buf: ScreenBuffer, phys: number, start: number, end: number): void {
    if (start === 0 && end === this.#cols) {
      this.#clearRowPhys(buf, phys, this.#style.bg);
    } else {
      const base = phys * this.#cols;
      buf.codes.fill(SPACE, base + start, base + end);
      buf.fgFlags.fill(0, base + start, base + end);
      buf.bg.fill(this.#style.bg, base + start, base + end);
      buf.graphemes?.[phys]?.fill(undefined, start, end);
      if (end === this.#cols) buf.rowFlags[phys] = buf.rowFlags[phys]! & HAS_WIDE;
    }
  }

  #lineFeed(): void {
    if (this.#row === this.#scrollBottom) {
      this.#scrollUp(this.#scrollTop, this.#scrollBottom, 1);
    } else if (this.#row + 1 < this.#rows) {
      this.#row++;
    }
  }

  #scrollUp(top: number, bottom: number, count: number): void {
    const height = bottom - top + 1;
    if (height <= 0 || count <= 0) return;
    const n = Math.min(count, height);
    const buf = this.#active();
    const cols = this.#cols;
    if (top === 0 && bottom === this.#rows - 1) {
      buf.dispTop = (buf.dispTop + n) % buf.capRows;
      if (!this.#altActive) {
        buf.sbCount = Math.min(this.#maxScrollback, buf.sbCount + n);
        if (this.#historyOffset) this.#historyOffset = Math.min(buf.sbCount, this.#historyOffset + n);
      }
      for (let r = this.#rows - n; r < this.#rows; r++) {
        this.#clearRowPhys(buf, this.#physRow(buf, r), this.#style.bg);
      }
      this.#allDirty = true;
      this.#anyDirty = true;
      return;
    }
    const keepRows = height - n;
    for (let i = 0; i < keepRows; i++) {
      const dstPhys = this.#physRow(buf, top + i);
      const srcPhys = this.#physRow(buf, top + i + n);
      const dstBase = dstPhys * cols;
      const srcBase = srcPhys * cols;
      buf.codes.copyWithin(dstBase, srcBase, srcBase + cols);
      buf.fgFlags.copyWithin(dstBase, srcBase, srcBase + cols);
      buf.bg.copyWithin(dstBase, srcBase, srcBase + cols);
      buf.rowFlags[dstPhys] = buf.rowFlags[srcPhys]!;
      if (buf.graphemes) buf.graphemes[dstPhys] = buf.graphemes[srcPhys];
    }
    for (let r = bottom - n + 1; r <= bottom; r++) {
      this.#clearRowPhys(buf, this.#physRow(buf, r), this.#style.bg);
    }
    for (let r = top; r <= bottom; r++) this.#dirtyRows[r] = 1;
    this.#anyDirty = true;
  }

  #scrollDown(top: number, bottom: number, count: number): void {
    const height = bottom - top + 1;
    if (height <= 0 || count <= 0) return;
    const n = Math.min(count, height);
    const buf = this.#active();
    const cols = this.#cols;
    const keepRows = height - n;
    for (let i = keepRows - 1; i >= 0; i--) {
      const dstPhys = this.#physRow(buf, top + i + n);
      const srcPhys = this.#physRow(buf, top + i);
      const dstBase = dstPhys * cols;
      const srcBase = srcPhys * cols;
      buf.codes.copyWithin(dstBase, srcBase, srcBase + cols);
      buf.fgFlags.copyWithin(dstBase, srcBase, srcBase + cols);
      buf.bg.copyWithin(dstBase, srcBase, srcBase + cols);
      buf.rowFlags[dstPhys] = buf.rowFlags[srcPhys]!;
      if (buf.graphemes) buf.graphemes[dstPhys] = buf.graphemes[srcPhys];
    }
    for (let r = top; r < top + n; r++) {
      this.#clearRowPhys(buf, this.#physRow(buf, r), this.#style.bg);
    }
    for (let r = top; r <= bottom; r++) this.#dirtyRows[r] = 1;
    this.#anyDirty = true;
  }

  #saveCursor(): void {
    const saved: SavedCursor = {
      row: this.#row,
      col: this.#col,
      fgFlags: this.#style.fgFlags,
      bg: this.#style.bg,
      wrapPending: this.#wrapPending,
    };
    if (this.#altActive) this.#savedAlt = saved;
    else this.#savedPrimary = saved;
  }

  #restoreCursor(): void {
    const saved = this.#altActive ? this.#savedAlt : this.#savedPrimary;
    if (!saved) return;
    this.#row = Math.min(saved.row, this.#rows - 1);
    this.#col = Math.min(saved.col, this.#cols - 1);
    this.#style.fgFlags = saved.fgFlags;
    this.#style.bg = saved.bg;
    this.#wrapPending = saved.wrapPending;
  }

  #enterAltScreen(saveAndClear: boolean): void {
    if (!this.#alt) this.#alt = createBuffer(this.#cols, this.#rows);
    else if (saveAndClear) {
      this.#alt.dispTop = 0;
      this.#alt.sbCount = 0;
      this.#alt.codes.fill(SPACE);
      this.#alt.fgFlags.fill(0);
      this.#alt.bg.fill(0);
      this.#alt.rowFlags.fill(0);
      this.#alt.graphemes = null;
    }
    if (saveAndClear) {
      this.#saveCursor();
      this.#row = 0;
      this.#col = 0;
      this.#wrapPending = false;
    }
    this.#altActive = true;
    this.#scrollTop = 0;
    this.#scrollBottom = this.#rows - 1;
    this.#markAllDirty();
  }

  #leaveAltScreen(restore: boolean): void {
    if (!this.#altActive) return;
    this.#altActive = false;
    this.#scrollTop = 0;
    this.#scrollBottom = this.#rows - 1;
    if (restore) this.#restoreCursor();
    this.#markAllDirty();
  }

  #dispatchCsi(finalByte: number): void {
    if (this.#csiPrivate === 0x3f) { // DEC private modes (?h / ?l)
      if (finalByte === 0x68 || finalByte === 0x6c) {
        const enable = finalByte === 0x68;
        const count = this.#csiParamCount;
        for (let i = 0; i < count; i++) {
          const mode = this.#csiParams[i]!;
          if (mode === 1049) {
            if (enable) this.#enterAltScreen(true);
            else this.#leaveAltScreen(true);
          } else if (mode === 1047 || mode === 47) {
            if (enable) this.#enterAltScreen(false);
            else this.#leaveAltScreen(false);
          } else if (mode === 25) {
            this.#cursorVisible = enable;
            this.#markRow(this.#row);
          } else if (mode === 7) {
            this.#autoWrap = enable;
          } else if (mode === 1) {
            this.#applicationCursor = enable;
          } else if (mode === 1006) {
            this.#sgrMouse = enable;
          } else if (mode === 1000 || mode === 1002 || mode === 1003) {
            if (enable || mode === this.#mouseTracking) this.#mouseTracking = enable ? mode : 0;
          } else if (mode === 2004) {
            this.#bracketedPaste = enable;
          }
        }
      }
      return;
    }
    if (this.#csiPrivate !== 0) return;

    switch (finalByte) {
      case 0x6e: // n DSR
        if (this.#csiParamCount === 1 && this.#csiParams[0] === 6) {
          this.#reports += `\x1b[${this.#row + 1};${this.#col + 1}R`;
        }
        return;
      case 0x41: // A CUU
        this.#wrapPending = false;
        this.#row = Math.max(
          this.#row >= this.#scrollTop ? this.#scrollTop : 0,
          this.#row - this.#param(0, 1),
        );
        return;
      case 0x42: // B CUD
        this.#wrapPending = false;
        this.#row = Math.min(
          this.#row <= this.#scrollBottom ? this.#scrollBottom : this.#rows - 1,
          this.#row + this.#param(0, 1),
        );
        return;
      case 0x43: // C CUF
        this.#wrapPending = false;
        this.#col = Math.min(this.#cols - 1, this.#col + this.#param(0, 1));
        return;
      case 0x44: // D CUB
        this.#wrapPending = false;
        this.#col = Math.max(0, this.#col - this.#param(0, 1));
        return;
      case 0x45: // E CNL
        this.#wrapPending = false;
        this.#row = Math.min(this.#rows - 1, this.#row + this.#param(0, 1));
        this.#col = 0;
        return;
      case 0x46: // F CPL
        this.#wrapPending = false;
        this.#row = Math.max(0, this.#row - this.#param(0, 1));
        this.#col = 0;
        return;
      case 0x47: // G CHA
      case 0x60: // ` HPA
        this.#wrapPending = false;
        this.#col = Math.min(this.#cols - 1, this.#param(0, 1) - 1);
        return;
      case 0x48: // H CUP
      case 0x66: // f HVP
        this.#wrapPending = false;
        this.#row = Math.min(this.#rows - 1, this.#param(0, 1) - 1);
        this.#col = Math.min(this.#cols - 1, this.#param(1, 1) - 1);
        return;
      case 0x64: // d VPA
        this.#wrapPending = false;
        this.#row = Math.min(this.#rows - 1, this.#param(0, 1) - 1);
        return;
      case 0x4a: { // J ED
        const mode = this.#paramZero(0);
        if (mode === 0) {
          this.#eraseRange(this.#row, this.#col, this.#cols);
          for (let r = this.#row + 1; r < this.#rows; r++) this.#eraseRange(r, 0, this.#cols);
        } else if (mode === 1) {
          for (let r = 0; r < this.#row; r++) this.#eraseRange(r, 0, this.#cols);
          this.#eraseRange(this.#row, 0, this.#col + 1);
        } else if (mode === 2 || mode === 3) {
          for (let r = 0; r < this.#rows; r++) this.#eraseRange(r, 0, this.#cols);
          if (mode === 3 && !this.#altActive) {
            this.#primary.sbCount = this.#historyOffset = 0;
          }
        }
        return;
      }
      case 0x4b: { // K EL
        const mode = this.#paramZero(0);
        if (mode === 0) this.#eraseRange(this.#row, this.#col, this.#cols);
        else if (mode === 1) this.#eraseRange(this.#row, 0, this.#col + 1);
        else if (mode === 2) this.#eraseRange(this.#row, 0, this.#cols);
        return;
      }
      case 0x58: // X ECH
        this.#eraseRange(this.#row, this.#col, this.#col + this.#param(0, 1));
        return;
      case 0x4c: // L IL
        if (this.#row >= this.#scrollTop && this.#row <= this.#scrollBottom) {
          this.#scrollDown(this.#row, this.#scrollBottom, this.#param(0, 1));
        }
        return;
      case 0x4d: // M DL
        if (this.#row >= this.#scrollTop && this.#row <= this.#scrollBottom) {
          this.#scrollUp(this.#row, this.#scrollBottom, this.#param(0, 1));
        }
        return;
      case 0x40: // @ ICH
      case 0x50: { // P DCH
        const insert = finalByte === 0x40;
        const cols = this.#cols;
        const n = Math.min(this.#param(0, 1), cols - this.#col);
        const buf = this.#active();
        const phys = this.#physRow(buf, this.#row);
        const base = phys * cols;
        const src = insert ? this.#col : this.#col + n;
        const end = insert ? cols - n : cols;
        const dst = insert ? this.#col + n : this.#col;
        if (buf.rowFlags[phys]! & HAS_WIDE) {
          this.#splitWide(buf, phys, this.#col);
          this.#splitWide(buf, phys, insert ? end : src);
        }
        buf.codes.copyWithin(base + dst, base + src, base + end);
        buf.fgFlags.copyWithin(base + dst, base + src, base + end);
        buf.bg.copyWithin(base + dst, base + src, base + end);
        const marks = buf.graphemes?.[phys];
        if (marks) {
          marks.length = cols;
          marks.copyWithin(dst, src, end);
        }
        const erase = insert ? this.#col : cols - n;
        this.#clearCells(buf, phys, erase, erase + n);
        this.#markRow(this.#row);
        return;
      }
      case 0x53: // S SU
        this.#scrollUp(this.#scrollTop, this.#scrollBottom, this.#param(0, 1));
        return;
      case 0x54: // T SD
        this.#scrollDown(this.#scrollTop, this.#scrollBottom, this.#param(0, 1));
        return;
      case 0x72: { // r DECSTBM
        const top = this.#param(0, 1) - 1;
        const bottom = this.#param(1, this.#rows) - 1;
        if (top < bottom && top >= 0 && bottom < this.#rows) {
          this.#scrollTop = top;
          this.#scrollBottom = bottom;
        } else {
          this.#scrollTop = 0;
          this.#scrollBottom = this.#rows - 1;
        }
        this.#row = 0;
        this.#col = 0;
        this.#wrapPending = false;
        return;
      }
      case 0x73: // s SCP
        this.#saveCursor();
        return;
      case 0x75: // u RCP
        this.#restoreCursor();
        return;
      case 0x6d: // m SGR
        this.#style.apply(this.#csiParams, this.#csiParamCount);
        return;
      default:
        return;
    }
  }

  readTranscript(): string {
    const history = this.#active().sbCount;
    const lines: string[] = [];
    for (let row = -history; row < this.#rows; row++) lines.push(this.readRowText(row));
    return lines.join("\n").trimEnd();
  }

  readRowText(row: number): string {
    const buf = this.#active();
    const cols = this.#cols;
    const phys = this.#physRow(buf, row);
    const base = phys * cols;
    const codes = buf.codes;
    const graphemes = buf.graphemes?.[phys];
    let end = cols;
    while (end > 0 && codes[base + end - 1]! <= SPACE) {
      end--;
    }
    if (end === 0) return "";
    let out = "";
    for (let c = 0; c < end; c++) {
      const idx = base + c;
      const cp = codes[idx] || SPACE;
      if (cp === WIDE_TAIL) continue;
      const grapheme = graphemes?.[c];
      out += grapheme ?? (cp < 0x10000 ? String.fromCharCode(cp) : String.fromCodePoint(cp));
    }
    return out;
  }

  readScreenLines(): string[] {
    const lines = new Array<string>(this.#rows);
    for (let r = 0; r < this.#rows; r++) {
      lines[r] = this.readRowText(r);
    }
    return lines;
  }

  readVisibleText(): string {
    const lines = this.readScreenLines();
    let end = lines.length;
    while (end > 0 && lines[end - 1] === "") end--;
    return lines.slice(0, end).join("\n");
  }

  /** Marks every visible row dirty so the next DOM projection repaints cleanly after swapping screens. */
  invalidateAll(): void {
    this.#markAllDirty();
  }

  /** Internal helper for the DOM projector: consumes dirty row flags and projects changed rows. */
  projectToDom(doc: Document, rowElements: HTMLDivElement[]): boolean {
    if (!this.#anyDirty && this.#lastCursorRow === this.#row && this.#lastCursorCol === this.#col) {
      return false;
    }
    if (this.#lastCursorRow < this.#rows) this.#dirtyRows[this.#lastCursorRow] = 1;
    this.#dirtyRows[this.#row] = 1;
    this.#lastCursorRow = this.#row;
    this.#lastCursorCol = this.#col;

    const buf = this.#active();
    const cols = this.#cols;
    const codes = buf.codes;
    const fgArr = buf.fgFlags;
    const bgArr = buf.bg;
    const offset = this.historyOffset;
    const allDirty = this.#allDirty || offset > 0;
    this.#allDirty = false;
    for (let r = 0; r < this.#rows; r++) {
      if (!allDirty && this.#dirtyRows[r] === 0) continue;
      this.#dirtyRows[r] = 0;
      const rowEl = rowElements[r];
      if (!rowEl) continue;

      const phys = this.#physRow(buf, r - offset);
      const graphemes = buf.graphemes?.[phys];
      const base = phys * cols;
      const showCursorHere = offset === 0 && this.#cursorVisible && r === this.#row;
      let hasStyle = showCursorHere;
      if (!hasStyle) {
        for (let c = 0; c < cols; c++) {
          if (fgArr[base + c] !== 0 || bgArr[base + c] !== 0) {
            hasStyle = true;
            break;
          }
        }
      }

      if (!hasStyle) {
        const text = this.readRowText(r - offset);
        if (text.includes("://")) {
          rowEl.replaceChildren();
          appendRun(doc, rowEl, text);
        } else if (rowEl.firstChild && rowEl.firstChild.nodeType === 3 && rowEl.childNodes.length === 1) {
          if (rowEl.firstChild.nodeValue !== text) {
            rowEl.firstChild.nodeValue = text;
          }
        } else {
          rowEl.textContent = text;
        }
        continue;
      }

      const frag = doc.createDocumentFragment();
      let end = cols;
      while (
        end > 0 &&
        !(showCursorHere && end - 1 === this.#col) &&
        codes[base + end - 1]! <= SPACE &&
        bgArr[base + end - 1] === 0 &&
        (fgArr[base + end - 1]! & ATTR_INVERSE) === 0
      ) {
        end--;
      }
      if (end === 0) {
        rowEl.textContent = "";
        continue;
      }

      let c = 0;
      while (c < end) {
        const isCursor = showCursorHere && c === this.#col;
        const fg = fgArr[base + c]!;
        const bg = bgArr[base + c]!;
        let run = "";
        let nextC = c;
        while (nextC < end) {
          const curCursor = showCursorHere && nextC === this.#col;
          if (curCursor !== isCursor || fgArr[base + nextC] !== fg || bgArr[base + nextC] !== bg) {
            break;
          }
          const idx = base + nextC;
          const cp = codes[idx] || SPACE;
          if (cp !== WIDE_TAIL) {
            const grapheme = graphemes?.[nextC];
            run += grapheme ?? (cp < 0x10000 ? String.fromCharCode(cp) : String.fromCodePoint(cp));
          }
          nextC++;
        }
        if (fg === 0 && bg === 0 && !isCursor) {
          appendRun(doc, frag, run);
        } else {
          const span = doc.createElement("span");
          span.className = classNamesFor(fg, bg, isCursor, this.#palette);
          appendRun(doc, span, run);
          frag.appendChild(span);
        }
        c = nextC;
      }
      rowEl.replaceChildren(frag);
    }

    this.#anyDirty = false;
    return true;
  }
}

function appendRun(doc: Document, parent: Node, text: string): void {
  let start = 0;
  if (text.includes("://")) {
    for (const match of text.matchAll(/\bhttps?:\/\/[^\s<>"'`]+/gi)) {
      const url = match[0].replace(/[),.;!?\]}]+$/, "");
      if (!URL.canParse(url)) continue;
      if (match.index > start) parent.appendChild(doc.createTextNode(text.slice(start, match.index)));
      const link = doc.createElement("a");
      link.textContent = link.href = url;
      link.target = "_blank";
      link.rel = "noopener noreferrer";
      parent.appendChild(link);
      start = match.index + url.length;
    }
  }
  if (start < text.length) parent.appendChild(doc.createTextNode(text.slice(start)));
}

const sharedEncoder = new TextEncoder();

function encodeTerminalKeyEvent(ev: KeyboardEvent, applicationCursor = false): Uint8Array | null {
  const key = ev.key;
  if ((ev.metaKey || (ev.ctrlKey && ev.shiftKey)) &&
      (key === "c" || key === "C" || key === "v" || key === "V")) return null;
  if (ev.ctrlKey && !ev.altKey && !ev.metaKey) {
    if (key.length === 1) {
      const code = key.toUpperCase().charCodeAt(0);
      if (code >= 0x40 && code <= 0x5f) {
        return new Uint8Array([code - 0x40]);
      }
      if (key === " ") return new Uint8Array([0]);
    }
  }
  const cursor = applicationCursor ? "\x1bO" : "\x1b[";
  switch (key) {
    case "Enter": return new Uint8Array([0x0d]);
    case "Backspace": return new Uint8Array([0x7f]);
    case "Tab": return ev.shiftKey || ev.ctrlKey || ev.altKey || ev.metaKey ? null : new Uint8Array([0x09]);
    case "Escape": return new Uint8Array([0x1b]);
    case "ArrowUp": return sharedEncoder.encode(cursor + "A");
    case "ArrowDown": return sharedEncoder.encode(cursor + "B");
    case "ArrowRight": return sharedEncoder.encode(cursor + "C");
    case "ArrowLeft": return sharedEncoder.encode(cursor + "D");
    case "Home": return sharedEncoder.encode(cursor + "H");
    case "End": return sharedEncoder.encode(cursor + "F");
    case "Delete": return sharedEncoder.encode("\x1b[3~");
    case "PageUp": return sharedEncoder.encode("\x1b[5~");
    case "PageDown": return sharedEncoder.encode("\x1b[6~");
    default:
      if (!ev.ctrlKey && !ev.metaKey && key.length === 1) {
        return sharedEncoder.encode(ev.altKey ? `\x1b${key}` : key);
      }
      return null;
  }
}

export interface TerminalViewportOptions {
  doc: Document;
  label: string;
  inputHint: string;
  onInput?: (bytes: Uint8Array) => void;
  onFind?: () => void;
  onResize?: (cols: number, rows: number) => void;
}

export interface TerminalViewport {
  readonly element: HTMLDivElement;
  focus(): void;
  setScreen(next: Vt100Screen | null, readOnly: boolean): void;
  paste(text:string): void;
  selectAll(): void;
  schedulePaint(): void;
  measure(): { cols: number; rows: number } | undefined;
  dispose(): void;
}

export function createTerminalViewport(options: TerminalViewportOptions): TerminalViewport {
  const { doc, onInput, onResize } = options;
  let screen: Vt100Screen | null = null;

  const wrapper = doc.createElement("div");
  wrapper.className = "rsi-terminal-viewport";

  const probe = doc.createElement("span");
  probe.className = "rsi-term-probe";
  probe.setAttribute("aria-hidden", "true");
  probe.textContent = "MMMMMMMMMM";

  const root = doc.createElement("div");
  root.className = "rsi-terminal-view";
  root.dataset.testid = "terminal-output";
  root.setAttribute("role", "region");
  root.setAttribute("aria-label", options.label);
  root.tabIndex = 0;

  const rowsHost = doc.createElement("div");
  rowsHost.className = "rsi-term-rows";
  // A native IME target is needed for virtual keyboards. Visible rows stay
  // ordinary selectable DOM, including when composition owns focus.
  const input = doc.createElement("textarea");
  input.className = "rsi-term-ime";
  input.setAttribute("aria-label", options.label);
  input.tabIndex = -1;
  input.spellcheck = false;
  input.autocomplete = "off";
  input.autocapitalize = "off";
  root.append(rowsHost, input);
  wrapper.append(probe, root);

  const rowElements: HTMLDivElement[] = [];
  let paintQueued = false;
  let readOnly = false;
  let disposed = false;

  let frame = 0;
  let visible = true;
  const flush = () => {
    paintQueued = false;
    if (disposed || !visible) return;
    const rows = screen?.rows ?? 0;
    const classes = screen?.viewportClass ?? "rsi-terminal-view";
    if (root.className !== classes) root.className = classes;
    while (rowElements.length < rows) {
      const rowEl = doc.createElement("div");
      rowEl.className = "rsi-term-row";
      rowElements.push(rowEl);
      rowsHost.appendChild(rowEl);
    }
    while (rowElements.length > rows) rowElements.pop()!.remove();
    screen?.projectToDom(doc, rowElements);
  };

  const schedulePaint = () => {
    if (disposed || !visible || paintQueued) return;
    paintQueued = true;
    if (doc.defaultView?.requestAnimationFrame) frame = doc.defaultView.requestAnimationFrame(flush);
    else queueMicrotask(flush);
  };

  // Moving through the pane by keyboard must never send a shell completion.
  let captureTab = false;
  const onClick = (event: MouseEvent) => {
    if (readOnly || (event?.target as Element | null)?.closest?.("a") || doc.getSelection?.()?.type === "Range") return;
    input.focus({preventScroll:true});
    captureTab = true;
  };
  const onBlur = () => { captureTab = false; };
  const focus = () => (readOnly ? root : input).focus({preventScroll:true});
  const emitInput = (bytes: Uint8Array) => {
    if (screen?.historyOffset && screen.scrollHistory(-screen.historyOffset)) schedulePaint();
    captureTab = true;
    onInput?.(bytes);
  };

  const onKeyDown = (ev: KeyboardEvent) => {
    if (ev.defaultPrevented || ev.isComposing || ev.keyCode === 229 ||
        (ev.target as Element | null)?.closest?.("a")) return;
    if ((ev.ctrlKey || ev.metaKey) && !ev.altKey) {
      const key = ev.key.toLowerCase();
      if (key === "f" && options.onFind) {
        ev.preventDefault();
        options.onFind();
        return;
      }
      if (key === "v" || (key === "c" && doc.getSelection?.()?.type === "Range")) return;
    }
    if (screen && ev.shiftKey && (ev.key === "PageUp" || ev.key === "PageDown")) {
      if (screen.scrollHistory(ev.key === "PageUp" ? screen.rows : -screen.rows)) schedulePaint();
      ev.preventDefault();
      return;
    }
    if (readOnly || (ev.key === "Tab" && !captureTab)) return;
    const encoded = encodeTerminalKeyEvent(ev, screen?.applicationCursor);
    if (!encoded) return;
    ev.preventDefault();
    emitInput(encoded);
  };

  const onPaste = (ev: ClipboardEvent) => {
    if (readOnly) return;
    const text = ev.clipboardData?.getData("text/plain");
    if (!text) return;
    ev.preventDefault();
    paste(text);
  };

  function paste(text:string) {
    if (readOnly || !text || disposed) return;
    text = text.replace(/\r?\n/g, "\r");
    const payload = screen?.bracketedPaste ? `\x1b[200~${text}\x1b[201~` : text;
    emitInput(sharedEncoder.encode(payload));
  }

  const onCompositionStart = () => {
    if (!readOnly) root.dataset.preedit = "";
  };
  const onCompositionEnd = (ev: CompositionEvent) => {
    input.value = "";
    if (root.dataset.preedit === undefined) return;
    delete root.dataset.preedit;
    if (ev.data) emitInput(sharedEncoder.encode(ev.data));
  };
  input.oninput = ev => {
    if ((ev as InputEvent).isComposing || !input.value) return;
    if (!readOnly) emitInput(sharedEncoder.encode(input.value));
    input.value = "";
  };

  let lastMouseCell = -1;
  const tracking = (event: MouseEvent) => !readOnly && !event.shiftKey && screen && !screen.historyOffset && screen.mouseTracking;
  function reportMouse(event: MouseEvent, button: number, released = false) {
    if (!screen) return;
    event.preventDefault();
    const rect = root.getBoundingClientRect();
    const cell = probe.getBoundingClientRect();
    if (!cell.width || !cell.height) return;
    const col = Math.min(screen.cols, Math.max(1, Math.floor((event.clientX - rect.left + root.scrollLeft) * 10 / cell.width) + 1));
    const row = Math.min(screen.rows, Math.max(1, Math.floor((event.clientY - rect.top + root.scrollTop) / cell.height) + 1));
    const index = (row - 1) * screen.cols + col;
    if (button >= 32 && button < 64 && index === lastMouseCell) return;
    lastMouseCell = index;
    const flags = button | (event.altKey ? 8 : 0) | (event.ctrlKey ? 16 : 0);
    onInput?.(sharedEncoder.encode("\x1b[<" + flags + ";" + col + ";" + row + (released ? "m" : "M")));
  }
  const onPointer = (event: PointerEvent) => {
    const mode = tracking(event);
    if (!mode || event.pointerType === "touch") return;
    if (event.type === "pointermove") {
      if (mode === 1000 || (mode === 1002 && !event.buttons)) return;
      const button = event.buttons & 1 ? 0 : event.buttons & 4 ? 1 : event.buttons & 2 ? 2 : 3;
      reportMouse(event,32 + button);
    } else if (event.button >= 0 && event.button <= 2) {
      if (event.type === "pointerdown") {
        root.setPointerCapture(event.pointerId);
        input.focus({preventScroll:true});
      }
      reportMouse(event,event.button,event.type === "pointerup");
    }
  };
  const onWheel = (event: WheelEvent) => {
    if (!screen || event.ctrlKey || !event.deltaY) return;
    if (tracking(event)) {
      reportMouse(event,event.deltaY < 0 ? 64 : 65);
      return;
    }
    if (screen.altScreenActive || !screen.scrollbackLength) return;
    if (root.scrollHeight > root.clientHeight &&
        (event.deltaY < 0 ? root.scrollTop > 0 : root.scrollTop + root.clientHeight < root.scrollHeight)) return;
    const step = event.deltaMode === 1 ? 1 : event.deltaMode === 2 ? screen.rows : 1 / probe.getBoundingClientRect().height;
    const lines = Math.max(1, Math.round(Math.abs(event.deltaY) * step));
    if (screen.scrollHistory(event.deltaY < 0 ? lines : -lines)) {
      event.preventDefault();
      schedulePaint();
    }
  };
  const onContext = (event: MouseEvent) => {
    if (tracking(event)) {
      event.preventDefault();
      event.stopPropagation();
    }
  };
  root.addEventListener("pointerdown",onPointer);
  root.addEventListener("pointerup",onPointer);
  root.addEventListener("pointermove",onPointer);
  root.addEventListener("wheel",onWheel,{passive:false});
  root.addEventListener("contextmenu",onContext);
  root.addEventListener("click", onClick);
  root.addEventListener("blur", onBlur, true);
  root.addEventListener("keydown", onKeyDown);
  root.addEventListener("paste", onPaste);
  root.addEventListener("compositionstart", onCompositionStart);
  root.addEventListener("compositionend", onCompositionEnd);

  const measure = () => {
    const box = root.getBoundingClientRect();
    const cell = probe.getBoundingClientRect();
    if (!box.width || !box.height || !cell.width || !cell.height) return;
    return {
      cols: clampCols(box.width * 10 / cell.width),
      rows: clampRows(box.height / cell.height),
    };
  };

  const fit = () => {
    if (!screen || readOnly) return;
    const size = measure();
    if (size && (screen.cols !== size.cols || screen.rows !== size.rows)) {
      onResize?.(size.cols, size.rows);
      schedulePaint();
    }
  };

  const RO = doc.defaultView?.ResizeObserver ?? globalThis.ResizeObserver;
  const observer = RO && new RO((entries = []) => {
    const size = entries.find(entry => entry.target === root)?.contentRect;
    if (size) {
      const before = visible;
      visible = size.width > 0 && size.height > 0;
      if (visible && !before) schedulePaint();
    }
    if (visible) fit();
  });
  observer?.observe(root);
  observer?.observe(probe);

  return {
    element: wrapper,
    paste,
    selectAll() {
      doc.getSelection()?.selectAllChildren(rowsHost);
    },
    focus,
    setScreen(next, nextReadOnly) {
      if (screen === next && readOnly === nextReadOnly) return;
      if (screen !== next) {
        screen = next;
        screen?.invalidateAll();
        schedulePaint();
      }
      captureTab = false;
      delete root.dataset.preedit;
      input.value = "";
      readOnly = input.readOnly = nextReadOnly;
      root.tabIndex = readOnly ? 0 : -1;
      input.tabIndex = readOnly ? -1 : 0;
      if (readOnly) input.removeAttribute("aria-description");
      else input.setAttribute("aria-description", options.inputHint);
      if (doc.activeElement === root || doc.activeElement === input) focus();
      root.dataset.readOnly = String(readOnly);
      fit();
    },
    schedulePaint,
    measure,
    dispose() {
      disposed = true;
      observer?.disconnect();
      if (paintQueued && frame) doc.defaultView!.cancelAnimationFrame(frame);
      root.removeEventListener("pointerdown",onPointer);
      root.removeEventListener("pointerup",onPointer);
      root.removeEventListener("pointermove",onPointer);
      root.removeEventListener("wheel",onWheel);
      root.removeEventListener("contextmenu",onContext);
      root.removeEventListener("click", onClick);
      root.removeEventListener("blur", onBlur, true);
      root.removeEventListener("keydown", onKeyDown);
      root.removeEventListener("paste", onPaste);
      root.removeEventListener("compositionstart", onCompositionStart);
      root.removeEventListener("compositionend", onCompositionEnd);
    },
  };
}
