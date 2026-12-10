// Pure TypeScript typed-array VT100 terminal screen buffer and rAF-coalesced DOM projector.
// Zero third-party dependencies; bounded to 1..=500 cols, 1..=200 rows, <= 1,000 scrollback lines,
// and 8 KiB bounded OSC/DCS/APC/PM/SOS discard matching crates/rsi-pty/core/src/filter.rs.

export const MIN_COLS = 1;
export const MAX_COLS = 500;
export const MIN_ROWS = 1;
export const MAX_ROWS = 200;
export const DEFAULT_SCROLLBACK = 1000;
const MAX_STRING_BYTES = 8 * 1024;
const MAX_CSI_PARAMS = 16;

const SPACE = 0x20;
const WIDE_TAIL = 0xffff_ffff;

// Packed fgFlags bit layout (32-bit unsigned integer):
//   bits  0..23 : 24-bit RGB (when FG_RGB) or 0..255 index (when FG_INDEXED)
//   bit  24     : FG_INDEXED
//   bit  25     : FG_RGB
//   bit  26     : ATTR_BOLD
//   bit  27     : ATTR_DIM
//   bit  28     : ATTR_ITALIC
//   bit  29     : ATTR_UNDERLINE
//   bit  30     : ATTR_INVERSE
//   bit  31     : ATTR_STRIKE
const FG_INDEXED = 0x0100_0000;
const FG_RGB = 0x0200_0000;
const FG_COLOR_MASK = 0x03ff_ffff;
const ATTR_BOLD = 0x0400_0000;
const ATTR_DIM = 0x0800_0000;
const ATTR_ITALIC = 0x1000_0000;
const ATTR_UNDERLINE = 0x2000_0000;
const ATTR_INVERSE = 0x4000_0000;
const ATTR_STRIKE = 0x8000_0000;

// Packed bg bit layout:
//   0           : default background
//   bit 24      : BG_INDEXED (low 8 bits = 0..255)
//   bit 25      : BG_RGB (low 24 bits = 0xRRGGBB)
const BG_INDEXED = 0x0100_0000;
const BG_RGB = 0x0200_0000;

const ParseState = {
  Ground: 0,
  Escape: 1,
  EscapeIntermediate: 2,
  CsiEntry: 3,
  CsiParam: 4,
  CsiIgnore: 5,
  OscString: 6,
  OscEsc: 7,
  DcsString: 8,
  DcsEsc: 9,
} as const;
type ParseStateValue = (typeof ParseState)[keyof typeof ParseState];

const ANSI_16_RGB: ReadonlyArray<readonly [number, number, number]> = [
  [0x1c, 0x1f, 0x24], [0xd9, 0x53, 0x4f], [0x3f, 0xb9, 0x50], [0xd2, 0x99, 0x22],
  [0x4c, 0x8b, 0xf5], [0xb3, 0x6a, 0xe2], [0x39, 0xc5, 0xcf], [0xd0, 0xd7, 0xde],
  [0x6e, 0x76, 0x81], [0xff, 0x7b, 0x72], [0x56, 0xd3, 0x64], [0xe3, 0xb3, 0x41],
  [0x79, 0xc0, 0xff], [0xd2, 0xa8, 0xff], [0x56, 0xd4, 0xdd], [0xf0, 0xf6, 0xfc],
];

function nearestAnsi16(r: number, g: number, b: number): number {
  let bestIdx = 0;
  let bestDist = 0x7fff_ffff;
  for (let i = 0; i < 16; i++) {
    const rgb = ANSI_16_RGB[i]!;
    const dr = r - rgb[0];
    const dg = g - rgb[1];
    const db = b - rgb[2];
    const dist = dr * dr + dg * dg + db * db;
    if (dist < bestDist) {
      bestDist = dist;
      bestIdx = i;
    }
  }
  return bestIdx;
}

function indexedToAnsi16(index: number): number {
  const n = index & 0xff;
  if (n < 16) return n;
  if (n < 232) {
    const idx = n - 16;
    const chan = (v: number) => (v === 0 ? 0 : 55 + v * 40);
    return nearestAnsi16(chan(Math.floor(idx / 36)), chan(Math.floor((idx % 36) / 6)), chan(idx % 6));
  }
  const gray = 8 + (n - 232) * 10;
  return nearestAnsi16(gray, gray, gray);
}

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

interface ScreenBuffer {
  capRows: number;
  dispTop: number;
  sbCount: number;
  codes: Uint32Array;
  fgFlags: Uint32Array;
  bg: Uint32Array;
  rowWide: Uint8Array;
  graphemes: Map<number, string> | null;
}

function createBuffer(cols: number, capRows: number): ScreenBuffer {
  const size = cols * capRows;
  const codes = new Uint32Array(size);
  codes.fill(SPACE);
  return {
    capRows,
    dispTop: 0,
    sbCount: 0,
    codes,
    fgFlags: new Uint32Array(size),
    bg: new Uint32Array(size),
    rowWide: new Uint8Array(capRows),
    graphemes: null,
  };
}

export class Vt100Screen {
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
  #fgFlags = 0;
  #bg = 0;
  #scrollTop = 0;
  #scrollBottom: number;
  #autoWrap = true;
  #cursorVisible = true;
  #bracketedPaste = false;
  #savedPrimary: SavedCursor | null = null;
  #savedAlt: SavedCursor | null = null;

  // Incremental parser state.
  #state: ParseStateValue = ParseState.Ground;
  #csiPrivate = 0;
  #csiParams = new Int32Array(MAX_CSI_PARAMS);
  #csiParamCount = 0;
  #csiParamHasDigit = false;
  #csiParamVal = 0;
  #stringBytes = 0;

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
    this.#dirtyRows.fill(1);
  }

  get cols(): number { return this.#cols; }
  get rows(): number { return this.#rows; }
  get cursorRow(): number { return this.#row; }
  get cursorCol(): number { return this.#col; }
  get cursorVisible(): boolean { return this.#cursorVisible; }
  get altScreenActive(): boolean { return this.#altActive; }
  get bracketedPaste(): boolean { return this.#bracketedPaste; }
  get scrollbackLength(): number { return this.#primary.sbCount; }

  #active(): ScreenBuffer {
    return this.#altActive && this.#alt ? this.#alt : this.#primary;
  }

  #physRow(buf: ScreenBuffer, visibleRow: number): number {
    const p = buf.dispTop + visibleRow;
    return p >= buf.capRows ? p - buf.capRows : p;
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

  #clearRowPhys(buf: ScreenBuffer, phys: number, bg: number): void {
    const cols = this.#cols;
    const base = phys * cols;
    const end = base + cols;
    buf.codes.fill(SPACE, base, end);
    buf.fgFlags.fill(0, base, end);
    buf.bg.fill(bg, base, end);
    buf.rowWide[phys] = 0;
    if (buf.graphemes) {
      for (let idx = base; idx < end; idx++) buf.graphemes.delete(idx);
      if (buf.graphemes.size === 0) buf.graphemes = null;
    }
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
    this.#primary.rowWide.fill(0, 0, this.#rows);
    this.#primary.graphemes = null;
    this.#row = 0;
    this.#col = 0;
    this.#wrapPending = false;
    this.#fgFlags = 0;
    this.#bg = 0;
    this.#scrollTop = 0;
    this.#scrollBottom = this.#rows - 1;
    this.#autoWrap = true;
    this.#cursorVisible = true;
    this.#bracketedPaste = false;
    this.#savedPrimary = null;
    this.#savedAlt = null;
    this.#state = ParseState.Ground;
    this.#csiPrivate = 0;
    this.#csiParamCount = 0;
    this.#csiParamHasDigit = false;
    this.#csiParamVal = 0;
    this.#stringBytes = 0;
    this.#utf8Code = 0;
    this.#utf8Need = 0;
    this.#utf8Min = 0;
    this.#markAllDirty();
  }

  resize(nextCols: number, nextRows: number): void {
    const cols = clampCols(nextCols);
    const rows = clampRows(nextRows);
    if (cols === this.#cols && rows === this.#rows) return;
    const oldCols = this.#cols;
    const oldRows = this.#rows;
    const copyCols = Math.min(oldCols, cols);
    const copyRows = Math.min(oldRows, rows);
    const copyBuf = (old: ScreenBuffer, isPrimary: boolean): ScreenBuffer => {
      const capRows = isPrimary ? this.#maxScrollback + rows : rows;
      const next = createBuffer(cols, capRows);
      const copySb = isPrimary ? Math.min(old.sbCount, this.#maxScrollback) : 0;
      const physToDst = old.graphemes ? new Map<number, number>() : null;
      for (let i = 0; i < copySb; i++) {
        const oldPhys = (old.dispTop - copySb + i + old.capRows) % old.capRows;
        const srcOff = oldPhys * oldCols;
        const dstOff = i * cols;
        next.codes.set(old.codes.subarray(srcOff, srcOff + copyCols), dstOff);
        next.fgFlags.set(old.fgFlags.subarray(srcOff, srcOff + copyCols), dstOff);
        next.bg.set(old.bg.subarray(srcOff, srcOff + copyCols), dstOff);
        next.rowWide[i] = old.rowWide[oldPhys]!;
        if (copyCols < oldCols && old.codes[srcOff + copyCols] === WIDE_TAIL && copyCols > 0) {
          next.codes[dstOff + copyCols - 1] = SPACE;
        }
        physToDst?.set(oldPhys, i);
      }
      for (let r = 0; r < copyRows; r++) {
        const oldPhys = (old.dispTop + r) % old.capRows;
        const dstPhys = copySb + r;
        const srcOff = oldPhys * oldCols;
        const dstOff = dstPhys * cols;
        next.codes.set(old.codes.subarray(srcOff, srcOff + copyCols), dstOff);
        next.fgFlags.set(old.fgFlags.subarray(srcOff, srcOff + copyCols), dstOff);
        next.bg.set(old.bg.subarray(srcOff, srcOff + copyCols), dstOff);
        next.rowWide[dstPhys] = old.rowWide[oldPhys]!;
        if (copyCols < oldCols && old.codes[srcOff + copyCols] === WIDE_TAIL && copyCols > 0) {
          next.codes[dstOff + copyCols - 1] = SPACE;
        }
        physToDst?.set(oldPhys, dstPhys);
      }
      if (old.graphemes && physToDst) {
        const nextMap = new Map<number, string>();
        for (const [idx, val] of old.graphemes) {
          const oldPhys = Math.floor(idx / oldCols);
          const c = idx % oldCols;
          const dstPhys = physToDst.get(oldPhys);
          if (dstPhys !== undefined && c < copyCols) {
            nextMap.set(dstPhys * cols + c, val);
          }
        }
        if (nextMap.size > 0) next.graphemes = nextMap;
      }
      next.dispTop = copySb;
      next.sbCount = copySb;
      return next;
    };
    this.#primary = copyBuf(this.#primary, true);
    if (this.#alt) this.#alt = copyBuf(this.#alt, false);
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

  writeText(text: string): void {
    const encoder = sharedEncoder;
    this.writeBytes(encoder.encode(text));
  }

  writeBytes(bytes: Uint8Array): void {
    const len = bytes.length;
    let i = 0;
    while (i < len) {
      // Bounded fast scan for OSC payload bytes (preserves exact MAX_STRING_BYTES truncation).
      if (this.#state === ParseState.OscString) {
        const maxScan = MAX_STRING_BYTES - this.#stringBytes + 1;
        const scanEnd = i + maxScan < len ? i + maxScan : len;
        let k = i;
        while (k < scanEnd) {
          const ch = bytes[k]!;
          if (ch === 0x07) {
            this.#state = ParseState.Ground;
            i = k + 1;
            break;
          }
          if (ch === 0x1b) {
            this.#stringBytes += k - i;
            this.#state = ParseState.OscEsc;
            i = k + 1;
            break;
          }
          k++;
        }
        if (this.#state === ParseState.OscString) {
          this.#stringBytes += scanEnd - i;
          i = scanEnd;
          if (this.#stringBytes > MAX_STRING_BYTES) {
            this.#state = ParseState.Ground;
          }
        }
        continue;
      }

      // Ultra-fast Ground ASCII printable + CR/LF run loop using O(1) circular row ring.
      if (this.#state === ParseState.Ground && this.#utf8Need === 0) {
        const buf = this.#active();
        const codes = buf.codes;
        const fgArr = buf.fgFlags;
        const bgArr = buf.bg;
        const rowWide = buf.rowWide;
        const cols = this.#cols;
        const capRows = buf.capRows;
        const fg = this.#fgFlags;
        const bg = this.#bg;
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
            if (!wrap && rowWide[phys] === 0 && !graphemes) {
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
            if (rowWide[phys] !== 0) {
              const prev = codes[idx]!;
              if (prev === WIDE_TAIL && c > 0) {
                codes[idx - 1] = SPACE;
                fgArr[idx - 1] = 0;
                bgArr[idx - 1] = 0;
              } else if (c + 1 < cols && codes[idx + 1] === WIDE_TAIL) {
                codes[idx + 1] = SPACE;
                fgArr[idx + 1] = 0;
                bgArr[idx + 1] = 0;
              }
            }
            codes[idx] = b;
            fgArr[idx] = fg;
            bgArr[idx] = bg;
            if (graphemes) graphemes.delete(idx);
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
                if (!this.#altActive && buf.sbCount < this.#maxScrollback) {
                  buf.sbCount++;
                }
                phys = buf.dispTop + r;
                if (phys >= capRows) phys -= capRows;
                rowBase = phys * cols;
                codes.fill(SPACE, rowBase, rowBase + cols);
                fgArr.fill(0, rowBase, rowBase + cols);
                bgArr.fill(bg, rowBase, rowBase + cols);
                rowWide[phys] = 0;
                if (graphemes) {
                  for (let k = rowBase; k < rowBase + cols; k++) graphemes.delete(k);
                }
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
          this.#stringBytes = 0;
        } else if (b === 0x50 || b === 0x5f || b === 0x5e || b === 0x58) { // P _ ^ X (DCS/APC/PM/SOS)
          this.#state = ParseState.DcsString;
          this.#stringBytes = 0;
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
        if (b === 0x07) {
          this.#state = ParseState.Ground;
        } else if (b === 0x1b) {
          this.#state = ParseState.OscEsc;
        } else {
          this.#stringBytes++;
          if (this.#stringBytes > MAX_STRING_BYTES) {
            this.#state = ParseState.Ground;
          }
        }
        return;

      case ParseState.OscEsc:
        if (b === 0x5c) { // '\' ST
          this.#state = ParseState.Ground;
        } else if (b === 0x1b) {
          this.#state = ParseState.OscEsc;
        } else {
          this.#state = ParseState.Ground;
          this.#handleByte(b);
        }
        return;

      case ParseState.DcsString:
        if (b === 0x1b) {
          this.#state = ParseState.DcsEsc;
        } else {
          this.#stringBytes++;
          if (this.#stringBytes > MAX_STRING_BYTES) {
            this.#state = ParseState.Ground;
          }
        }
        return;

      case ParseState.DcsEsc:
        if (b === 0x5c) {
          this.#state = ParseState.Ground;
        } else if (b === 0x1b) {
          this.#state = ParseState.DcsEsc;
        } else {
          this.#state = ParseState.Ground;
          this.#handleByte(b);
        }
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
    if (b >= 0x20 && b <= 0x2f) {
      // Intermediates ignored before final byte.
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
        if (base !== SPACE && base !== WIDE_TAIL) {
          if (!buf.graphemes) buf.graphemes = new Map();
          const existing = buf.graphemes.get(idx) ?? String.fromCodePoint(base);
          if (existing.length < 16) {
            buf.graphemes.set(idx, existing + String.fromCodePoint(cp));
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
      buf.fgFlags[edgeIdx] = this.#fgFlags;
      buf.bg[edgeIdx] = this.#bg;
      this.#markRow(this.#row);
      if (this.#autoWrap) {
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
      buf.rowWide[phys] = 1;
      buf.codes[idx] = cp;
      buf.fgFlags[idx] = this.#fgFlags;
      buf.bg[idx] = this.#bg;
      buf.codes[idx + 1] = WIDE_TAIL;
      buf.fgFlags[idx + 1] = this.#fgFlags;
      buf.bg[idx + 1] = this.#bg;
      this.#markRow(this.#row);
      if (this.#col + 2 >= cols) {
        if (this.#autoWrap) this.#wrapPending = true;
        this.#col = cols - 1;
      } else {
        this.#col += 2;
      }
    } else {
      buf.codes[idx] = cp;
      buf.fgFlags[idx] = this.#fgFlags;
      buf.bg[idx] = this.#bg;
      this.#markRow(this.#row);
      if (this.#col + 1 >= cols) {
        if (this.#autoWrap) this.#wrapPending = true;
      } else {
        this.#col++;
      }
    }
  }

  #clearCell(buf: ScreenBuffer, phys: number, col: number): void {
    const cols = this.#cols;
    const idx = phys * cols + col;
    if (buf.rowWide[phys] !== 0) {
      const prev = buf.codes[idx]!;
      if (prev === WIDE_TAIL && col > 0) {
        buf.codes[idx - 1] = SPACE;
        buf.fgFlags[idx - 1] = 0;
        buf.bg[idx - 1] = 0;
        buf.graphemes?.delete(idx - 1);
      } else if (col + 1 < cols && buf.codes[idx + 1] === WIDE_TAIL) {
        buf.codes[idx + 1] = SPACE;
        buf.fgFlags[idx + 1] = 0;
        buf.bg[idx + 1] = 0;
        buf.graphemes?.delete(idx + 1);
      }
    }
    buf.graphemes?.delete(idx);
  }

  #eraseRange(row: number, startCol: number, endColExclusive: number): void {
    const buf = this.#active();
    const cols = this.#cols;
    const start = Math.max(0, startCol);
    const end = Math.min(cols, endColExclusive);
    if (start >= end) return;
    const phys = this.#physRow(buf, row);
    const base = phys * cols;
    if (buf.rowWide[phys] !== 0) {
      if (start > 0 && buf.codes[base + start] === WIDE_TAIL) {
        buf.codes[base + start - 1] = SPACE;
        buf.fgFlags[base + start - 1] = 0;
        buf.bg[base + start - 1] = 0;
        buf.graphemes?.delete(base + start - 1);
      }
      if (end < cols && buf.codes[base + end] === WIDE_TAIL) {
        buf.codes[base + end] = SPACE;
        buf.fgFlags[base + end] = 0;
        buf.bg[base + end] = 0;
        buf.graphemes?.delete(base + end);
      }
    }
    buf.codes.fill(SPACE, base + start, base + end);
    buf.fgFlags.fill(0, base + start, base + end);
    buf.bg.fill(this.#bg, base + start, base + end);
    if (start === 0 && end === cols) {
      buf.rowWide[phys] = 0;
    }
    if (buf.graphemes) {
      for (let c = start; c < end; c++) buf.graphemes.delete(base + c);
      if (buf.graphemes.size === 0) buf.graphemes = null;
    }
    this.#markRow(row);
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
      }
      for (let r = this.#rows - n; r < this.#rows; r++) {
        this.#clearRowPhys(buf, this.#physRow(buf, r), this.#bg);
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
      buf.rowWide[dstPhys] = buf.rowWide[srcPhys]!;
    }
    if (buf.graphemes) {
      const nextMap = new Map<number, string>();
      for (const [idx, val] of buf.graphemes) {
        const phys = Math.floor(idx / cols);
        const vis = (phys - buf.dispTop + buf.capRows) % buf.capRows;
        if (vis >= this.#rows || vis < top || vis > bottom) {
          nextMap.set(idx, val);
        } else if (vis >= top + n) {
          nextMap.set(this.#physRow(buf, vis - n) * cols + (idx % cols), val);
        }
      }
      buf.graphemes = nextMap.size > 0 ? nextMap : null;
    }
    for (let r = bottom - n + 1; r <= bottom; r++) {
      this.#clearRowPhys(buf, this.#physRow(buf, r), this.#bg);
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
      buf.rowWide[dstPhys] = buf.rowWide[srcPhys]!;
    }
    if (buf.graphemes) {
      const nextMap = new Map<number, string>();
      for (const [idx, val] of buf.graphemes) {
        const phys = Math.floor(idx / cols);
        const vis = (phys - buf.dispTop + buf.capRows) % buf.capRows;
        if (vis >= this.#rows || vis < top || vis > bottom) {
          nextMap.set(idx, val);
        } else if (vis <= bottom - n) {
          nextMap.set(this.#physRow(buf, vis + n) * cols + (idx % cols), val);
        }
      }
      buf.graphemes = nextMap.size > 0 ? nextMap : null;
    }
    for (let r = top; r < top + n; r++) {
      this.#clearRowPhys(buf, this.#physRow(buf, r), this.#bg);
    }
    for (let r = top; r <= bottom; r++) this.#dirtyRows[r] = 1;
    this.#anyDirty = true;
  }

  #saveCursor(): void {
    const saved: SavedCursor = {
      row: this.#row,
      col: this.#col,
      fgFlags: this.#fgFlags,
      bg: this.#bg,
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
    this.#fgFlags = saved.fgFlags;
    this.#bg = saved.bg;
    this.#wrapPending = saved.wrapPending;
  }

  #enterAltScreen(saveAndClear: boolean): void {
    if (saveAndClear) this.#saveCursor();
    if (!this.#alt) this.#alt = createBuffer(this.#cols, this.#rows);
    this.#altActive = true;
    if (saveAndClear) {
      this.#alt.dispTop = 0;
      this.#alt.sbCount = 0;
      this.#alt.codes.fill(SPACE);
      this.#alt.fgFlags.fill(0);
      this.#alt.bg.fill(0);
      this.#alt.rowWide.fill(0);
      this.#alt.graphemes = null;
      this.#row = 0;
      this.#col = 0;
      this.#wrapPending = false;
    }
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
          } else if (mode === 2004) {
            this.#bracketedPaste = enable;
          }
        }
      }
      return;
    }
    if (this.#csiPrivate !== 0) return;

    switch (finalByte) {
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
            this.#primary.sbCount = 0;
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
      case 0x40: { // @ ICH
        const n = Math.min(this.#param(0, 1), this.#cols - this.#col);
        if (n <= 0) return;
        const buf = this.#active();
        const base = this.#physRow(buf, this.#row) * this.#cols;
        const end = base + this.#cols;
        buf.codes.copyWithin(base + this.#col + n, base + this.#col, end - n);
        buf.fgFlags.copyWithin(base + this.#col + n, base + this.#col, end - n);
        buf.bg.copyWithin(base + this.#col + n, base + this.#col, end - n);
        this.#eraseRange(this.#row, this.#col, this.#col + n);
        return;
      }
      case 0x50: { // P DCH
        const n = Math.min(this.#param(0, 1), this.#cols - this.#col);
        if (n <= 0) return;
        const buf = this.#active();
        const base = this.#physRow(buf, this.#row) * this.#cols;
        const end = base + this.#cols;
        buf.codes.copyWithin(base + this.#col, base + this.#col + n, end);
        buf.fgFlags.copyWithin(base + this.#col, base + this.#col + n, end);
        buf.bg.copyWithin(base + this.#col, base + this.#col + n, end);
        this.#eraseRange(this.#row, this.#cols - n, this.#cols);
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
        this.#applySgr();
        return;
      default:
        return;
    }
  }

  #applySgr(): void {
    const count = this.#csiParamCount;
    if (count === 0) {
      this.#fgFlags = 0;
      this.#bg = 0;
      return;
    }
    for (let i = 0; i < count; i++) {
      const p = this.#csiParams[i]! < 0 ? 0 : this.#csiParams[i]!;
      if (p === 0) {
        this.#fgFlags = 0;
        this.#bg = 0;
      } else if (p === 1) {
        this.#fgFlags = (this.#fgFlags | ATTR_BOLD) >>> 0;
      } else if (p === 2) {
        this.#fgFlags = (this.#fgFlags | ATTR_DIM) >>> 0;
      } else if (p === 3) {
        this.#fgFlags = (this.#fgFlags | ATTR_ITALIC) >>> 0;
      } else if (p === 4) {
        this.#fgFlags = (this.#fgFlags | ATTR_UNDERLINE) >>> 0;
      } else if (p === 7) {
        this.#fgFlags = (this.#fgFlags | ATTR_INVERSE) >>> 0;
      } else if (p === 9) {
        this.#fgFlags = (this.#fgFlags | ATTR_STRIKE) >>> 0;
      } else if (p === 22) {
        this.#fgFlags = (this.#fgFlags & ~(ATTR_BOLD | ATTR_DIM)) >>> 0;
      } else if (p === 23) {
        this.#fgFlags = (this.#fgFlags & ~ATTR_ITALIC) >>> 0;
      } else if (p === 24) {
        this.#fgFlags = (this.#fgFlags & ~ATTR_UNDERLINE) >>> 0;
      } else if (p === 27) {
        this.#fgFlags = (this.#fgFlags & ~ATTR_INVERSE) >>> 0;
      } else if (p === 29) {
        this.#fgFlags = (this.#fgFlags & ~ATTR_STRIKE) >>> 0;
      } else if (p >= 30 && p <= 37) {
        this.#fgFlags = ((this.#fgFlags & ~FG_COLOR_MASK) | FG_INDEXED | (p - 30)) >>> 0;
      } else if (p === 39) {
        this.#fgFlags = (this.#fgFlags & ~FG_COLOR_MASK) >>> 0;
      } else if (p >= 90 && p <= 97) {
        this.#fgFlags = ((this.#fgFlags & ~FG_COLOR_MASK) | FG_INDEXED | (p - 90 + 8)) >>> 0;
      } else if (p >= 40 && p <= 47) {
        this.#bg = (BG_INDEXED | (p - 40)) >>> 0;
      } else if (p === 49) {
        this.#bg = 0;
      } else if (p >= 100 && p <= 107) {
        this.#bg = (BG_INDEXED | (p - 100 + 8)) >>> 0;
      } else if (p === 38 || p === 48) {
        const isFg = p === 38;
        const mode = i + 1 < count ? this.#csiParams[i + 1]! : -1;
        if (mode === 5 && i + 2 < count) {
          const idx = Math.max(0, Math.min(255, this.#csiParams[i + 2]!));
          if (isFg) this.#fgFlags = ((this.#fgFlags & ~FG_COLOR_MASK) | FG_INDEXED | idx) >>> 0;
          else this.#bg = (BG_INDEXED | idx) >>> 0;
          i += 2;
        } else if (mode === 2 && i + 4 < count) {
          const r = Math.max(0, Math.min(255, this.#csiParams[i + 2]!));
          const g = Math.max(0, Math.min(255, this.#csiParams[i + 3]!));
          const b = Math.max(0, Math.min(255, this.#csiParams[i + 4]!));
          const rgb = (r << 16) | (g << 8) | b;
          if (isFg) this.#fgFlags = ((this.#fgFlags & ~FG_COLOR_MASK) | FG_RGB | rgb) >>> 0;
          else this.#bg = (BG_RGB | rgb) >>> 0;
          i += 4;
        }
      }
    }
  }

  readRowText(row: number): string {
    const buf = this.#active();
    const cols = this.#cols;
    const base = this.#physRow(buf, row) * cols;
    const codes = buf.codes;
    const graphemes = buf.graphemes;
    let end = cols;
    while (end > 0 && codes[base + end - 1] === SPACE && !graphemes?.has(base + end - 1)) {
      end--;
    }
    if (end === 0) return "";
    let out = "";
    for (let c = 0; c < end; c++) {
      const idx = base + c;
      const cp = codes[idx]!;
      if (cp === WIDE_TAIL) continue;
      const grapheme = graphemes?.get(idx);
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
  projectToDom(doc: Document, rowElements: HTMLDivElement[], focused: boolean): boolean {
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
    const graphemes = buf.graphemes;

    const allDirty = this.#allDirty;
    this.#allDirty = false;
    for (let r = 0; r < this.#rows; r++) {
      if (!allDirty && this.#dirtyRows[r] === 0) continue;
      this.#dirtyRows[r] = 0;
      const rowEl = rowElements[r];
      if (!rowEl) continue;

      const base = this.#physRow(buf, r) * cols;
      const showCursorHere = this.#cursorVisible && r === this.#row;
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
        const text = this.readRowText(r);
        if (rowEl.firstChild && rowEl.firstChild.nodeType === 3 && rowEl.childNodes.length === 1) {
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
        codes[base + end - 1] === SPACE &&
        bgArr[base + end - 1] === 0 &&
        (fgArr[base + end - 1]! & ATTR_INVERSE) === 0 &&
        !graphemes?.has(base + end - 1)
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
          const cp = codes[idx]!;
          if (cp !== WIDE_TAIL) {
            const grapheme = graphemes?.get(idx);
            run += grapheme ?? (cp < 0x10000 ? String.fromCharCode(cp) : String.fromCodePoint(cp));
          }
          nextC++;
        }
        if (fg === 0 && bg === 0 && !isCursor) {
          frag.appendChild(doc.createTextNode(run));
        } else {
          const span = doc.createElement("span");
          const cls = classNamesFor(fg, bg, isCursor, focused);
          if (cls) span.className = cls;
          span.textContent = run;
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

const classCache = new Map<string, string>();
function classNamesFor(fgFlags: number, bg: number, isCursor: boolean, focused: boolean): string {
  const baseKey = `${fgFlags}:${bg}`;
  let base = classCache.get(baseKey);
  if (base === undefined) {
    const parts: string[] = [];
    if ((fgFlags & FG_RGB) !== 0) {
      parts.push(`rsi-term-fg-${nearestAnsi16((fgFlags >>> 16) & 0xff, (fgFlags >>> 8) & 0xff, fgFlags & 0xff)}`);
    } else if ((fgFlags & FG_INDEXED) !== 0) {
      parts.push(`rsi-term-fg-${indexedToAnsi16(fgFlags & 0xff)}`);
    }
    if ((bg & BG_RGB) !== 0) {
      parts.push(`rsi-term-bg-${nearestAnsi16((bg >>> 16) & 0xff, (bg >>> 8) & 0xff, bg & 0xff)}`);
    } else if ((bg & BG_INDEXED) !== 0) {
      parts.push(`rsi-term-bg-${indexedToAnsi16(bg & 0xff)}`);
    }
    if ((fgFlags & ATTR_INVERSE) !== 0) parts.push("rsi-term-inv");
    if ((fgFlags & ATTR_BOLD) !== 0) parts.push("rsi-term-bold");
    if ((fgFlags & ATTR_DIM) !== 0) parts.push("rsi-term-dim");
    if ((fgFlags & ATTR_ITALIC) !== 0) parts.push("rsi-term-italic");
    if ((fgFlags & ATTR_UNDERLINE) !== 0) parts.push("rsi-term-underline");
    if ((fgFlags & ATTR_STRIKE) !== 0) parts.push("rsi-term-strike");
    base = parts.join(" ");
    if (classCache.size < 1024) classCache.set(baseKey, base);
  }
  if (!isCursor) return base;
  const cursorCls = focused ? "rsi-term-cursor is-focused" : "rsi-term-cursor";
  return base ? `${base} ${cursorCls}` : cursorCls;
}

const sharedEncoder = new TextEncoder();

export function encodeTerminalKeyEvent(ev: KeyboardEvent): Uint8Array | null {
  if (ev.isComposing || ev.keyCode === 229) return null;
  const key = ev.key;
  if (ev.ctrlKey && !ev.altKey && !ev.metaKey) {
    if (key.length === 1) {
      const code = key.toUpperCase().charCodeAt(0);
      if (code >= 0x40 && code <= 0x5f) {
        return new Uint8Array([code - 0x40]);
      }
      if (key === " ") return new Uint8Array([0]);
    }
  }
  switch (key) {
    case "Enter": return new Uint8Array([0x0d]);
    case "Backspace": return new Uint8Array([0x7f]);
    case "Tab": return new Uint8Array([0x09]);
    case "Escape": return new Uint8Array([0x1b]);
    case "ArrowUp": return sharedEncoder.encode("\x1b[A");
    case "ArrowDown": return sharedEncoder.encode("\x1b[B");
    case "ArrowRight": return sharedEncoder.encode("\x1b[C");
    case "ArrowLeft": return sharedEncoder.encode("\x1b[D");
    case "Home": return sharedEncoder.encode("\x1b[H");
    case "End": return sharedEncoder.encode("\x1b[F");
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
  screen?: Vt100Screen;
  cols?: number;
  rows?: number;
  onInput?: (bytes: Uint8Array) => void;
  onResize?: (cols: number, rows: number) => void;
}

export interface TerminalViewport {
  readonly element: HTMLDivElement;
  readonly screen: Vt100Screen;
  setScreen(next: Vt100Screen): void;
  schedulePaint(): void;
  writeBytes(bytes: Uint8Array): void;
  writeText(text: string): void;
  reset(): void;
  resize(cols: number, rows: number): void;
  measure(): { cols: number; rows: number };
  fit(): { cols: number; rows: number };
  flush(): void;
  setReadOnly(readOnly: boolean): void;
  focus(): void;
  dispose(): void;
}

export function createTerminalViewport(options: TerminalViewportOptions): TerminalViewport {
  const { doc, onInput, onResize } = options;
  let screen = options.screen ?? new Vt100Screen(options.cols ?? 80, options.rows ?? 24);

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
  root.tabIndex = 0;

  const rowsHost = doc.createElement("div");
  rowsHost.className = "rsi-term-rows";
  root.appendChild(rowsHost);
  wrapper.append(probe, root);

  const rowElements: HTMLDivElement[] = [];
  const syncRowPool = () => {
    while (rowElements.length < screen.rows) {
      const rowEl = doc.createElement("div");
      rowEl.className = "rsi-term-row";
      rowEl.textContent = "";
      rowElements.push(rowEl);
      rowsHost.appendChild(rowEl);
    }
    while (rowElements.length > screen.rows) {
      rowElements.pop()?.remove();
    }
  };
  syncRowPool();

  let paintQueued = false;
  let readOnly = false;
  let focused = false;
  let disposed = false;

  const paintChannel =
    typeof window !== "undefined" && typeof MessageChannel === "function"
      ? new MessageChannel()
      : null;

  const flush = () => {
    if (disposed) return;
    paintQueued = false;
    syncRowPool();
    screen.projectToDom(doc, rowElements, focused);
  };

  if (paintChannel) {
    (paintChannel.port1 as unknown as { unref?: () => void }).unref?.();
    paintChannel.port1.onmessage = () => {
      paintQueued = false;
      if (!disposed) flush();
    };
  }

  const schedulePaint = () => {
    if (disposed || paintQueued) return;
    paintQueued = true;
    if (paintChannel) {
      paintChannel.port2.postMessage(0);
    } else {
      queueMicrotask(() => {
        paintQueued = false;
        if (!disposed) flush();
      });
    }
  };

  const emitInput = (bytes: Uint8Array) => {
    if (readOnly || !bytes.length) return;
    onInput?.(bytes);
  };

  const onKeyDown = (ev: KeyboardEvent) => {
    if (readOnly) return;
    // Allow browser copy/paste shortcuts to proceed cleanly.
    if ((ev.ctrlKey || ev.metaKey) && (ev.key === "c" || ev.key === "v") && ev.shiftKey) return;
    if (ev.metaKey && (ev.key === "c" || ev.key === "v")) return;
    const encoded = encodeTerminalKeyEvent(ev);
    if (!encoded) return;
    ev.preventDefault();
    emitInput(encoded);
  };

  const onPaste = (ev: ClipboardEvent) => {
    if (readOnly) return;
    const text = ev.clipboardData?.getData("text/plain");
    if (!text) return;
    ev.preventDefault();
    const payload = screen.bracketedPaste ? `\x1b[200~${text}\x1b[201~` : text;
    emitInput(sharedEncoder.encode(payload));
  };

  const onCompositionEnd = (ev: CompositionEvent) => {
    if (readOnly || !ev.data) return;
    emitInput(sharedEncoder.encode(ev.data));
  };

  const onFocus = () => { focused = true; schedulePaint(); };
  const onBlur = () => { focused = false; schedulePaint(); };

  root.addEventListener("keydown", onKeyDown);
  root.addEventListener("paste", onPaste);
  root.addEventListener("compositionend", onCompositionEnd);
  root.addEventListener("focus", onFocus);
  root.addEventListener("blur", onBlur);

  const measureSize = (): { cols: number; rows: number; valid: boolean } => {
    const rect = root.getBoundingClientRect();
    const probeRect = probe.getBoundingClientRect();
    const charW = probeRect.width > 0 ? probeRect.width / 10 : 8;
    const charH = probeRect.height > 0 ? probeRect.height : 18;
    if (rect.width <= 0 || rect.height <= 0) {
      return { cols: screen.cols, rows: screen.rows, valid: false };
    }
    return {
      cols: clampCols(Math.floor(Math.max(1, rect.width - 16) / charW)),
      rows: clampRows(Math.floor(Math.max(1, rect.height - 16) / charH)),
      valid: true,
    };
  };

  const measure = (): { cols: number; rows: number } => {
    const { cols, rows } = measureSize();
    return { cols, rows };
  };

  const measureAndFit = (): { cols: number; rows: number } => {
    const { cols: nextCols, rows: nextRows, valid } = measureSize();
    if (!valid) {
      return { cols: screen.cols, rows: screen.rows };
    }
    if (nextCols !== screen.cols || nextRows !== screen.rows) {
      screen.resize(nextCols, nextRows);
      syncRowPool();
      schedulePaint();
      onResize?.(nextCols, nextRows);
    }
    return { cols: screen.cols, rows: screen.rows };
  };

  let resizeObserver: ResizeObserver | null = null;
  let resizeRaf: number | null = null;
  const RO = doc.defaultView?.ResizeObserver ?? globalThis.ResizeObserver;
  if (typeof RO === "function") {
    resizeObserver = new RO(() => {
      if (disposed || resizeRaf !== null) return;
      const raf = doc.defaultView?.requestAnimationFrame ?? globalThis.requestAnimationFrame;
      if (typeof raf === "function") {
        resizeRaf = raf(() => {
          resizeRaf = null;
          if (!disposed) measureAndFit();
        });
      } else {
        measureAndFit();
      }
    });
    resizeObserver.observe(root);
  }

  schedulePaint();

  return {
    element: wrapper,
    get screen() { return screen; },
    setScreen(next: Vt100Screen) {
      if (screen === next) {
        schedulePaint();
        return;
      }
      screen = next;
      screen.invalidateAll();
      syncRowPool();
      schedulePaint();
    },
    schedulePaint,
    writeBytes(bytes: Uint8Array) {
      screen.writeBytes(bytes);
      schedulePaint();
    },
    writeText(text: string) {
      screen.writeText(text);
      schedulePaint();
    },
    reset() {
      screen.reset();
      schedulePaint();
    },
    resize(cols: number, rows: number) {
      screen.resize(cols, rows);
      syncRowPool();
      schedulePaint();
    },
    measure,
    fit: measureAndFit,
    flush,
    setReadOnly(next: boolean) {
      readOnly = next;
      root.dataset.readOnly = next ? "true" : "false";
    },
    focus() {
      root.focus();
    },
    dispose() {
      disposed = true;
      resizeObserver?.disconnect();
      if (paintChannel) {
        paintChannel.port1.onmessage = null;
        paintChannel.port1.close();
        paintChannel.port2.close();
      }
      const cancel = doc.defaultView?.cancelAnimationFrame ?? globalThis.cancelAnimationFrame;
      if (typeof cancel === "function") {
        if (resizeRaf !== null) cancel(resizeRaf);
      }
      resizeRaf = null;
      root.removeEventListener("keydown", onKeyDown);
      root.removeEventListener("paste", onPaste);
      root.removeEventListener("compositionend", onCompositionEnd);
      root.removeEventListener("focus", onFocus);
      root.removeEventListener("blur", onBlur);
    },
  };
}
