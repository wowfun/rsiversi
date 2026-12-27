export const MAX_CSI_PARAMS = 16;

// Both color words use zero for the theme default. The foreground also
// carries six rendition flags above the two color tags.
const INDEXED = 0x0100_0000;
const RGB = 0x0200_0000;
const COLOR_MASK = 0x03ff_ffff;
const ATTR_BOLD = 0x0400_0000;
const ATTR_DIM = 0x0800_0000;
const ATTR_ITALIC = 0x1000_0000;
const ATTR_UNDERLINE = 0x2000_0000;
export const ATTR_INVERSE = 0x4000_0000;
const ATTR_STRIKE = 0x8000_0000;

function resolve(color: number, palette?: Uint32Array) {
  if (!(color & INDEXED)) return color;
  const n = color & 255;
  if (palette?.[n]) return palette[n];
  if (n < 16) return color;
  if (n >= 232) return RGB | (8 + 10 * (n - 232)) * 0x010101;
  const cube = n - 16;
  return RGB | cubeChannel(Math.floor(cube / 36)) << 16
    | cubeChannel(Math.floor(cube / 6) % 6) << 8 | cubeChannel(cube % 6);
}

function cubeChannel(level: number): number {
  return level === 0 ? 0 : 55 + level * 40;
}

export class AnsiStyle {
  fgFlags = 0;
  bg = 0;
  apply(params: Int32Array, count: number): void {
    if (count === 0) {
      this.fgFlags = 0;
      this.bg = 0;
      return;
    }
    for (let i = 0; i < count; i++) {
      const p = params[i]! < 0 ? 0 : params[i]!;
      if (p === 0) {
        this.fgFlags = 0;
        this.bg = 0;
      } else if (p === 1) {
        this.fgFlags = (this.fgFlags | ATTR_BOLD) >>> 0;
      } else if (p === 2) {
        this.fgFlags = (this.fgFlags | ATTR_DIM) >>> 0;
      } else if (p === 3) {
        this.fgFlags = (this.fgFlags | ATTR_ITALIC) >>> 0;
      } else if (p === 4) {
        this.fgFlags = (this.fgFlags | ATTR_UNDERLINE) >>> 0;
      } else if (p === 7) {
        this.fgFlags = (this.fgFlags | ATTR_INVERSE) >>> 0;
      } else if (p === 9) {
        this.fgFlags = (this.fgFlags | ATTR_STRIKE) >>> 0;
      } else if (p === 22) {
        this.fgFlags = (this.fgFlags & ~(ATTR_BOLD | ATTR_DIM)) >>> 0;
      } else if (p === 23) {
        this.fgFlags = (this.fgFlags & ~ATTR_ITALIC) >>> 0;
      } else if (p === 24) {
        this.fgFlags = (this.fgFlags & ~ATTR_UNDERLINE) >>> 0;
      } else if (p === 27) {
        this.fgFlags = (this.fgFlags & ~ATTR_INVERSE) >>> 0;
      } else if (p === 29) {
        this.fgFlags = (this.fgFlags & ~ATTR_STRIKE) >>> 0;
      } else if (p >= 30 && p <= 37) {
        this.fgFlags = ((this.fgFlags & ~COLOR_MASK) | INDEXED | (p - 30)) >>> 0;
      } else if (p === 39) {
        this.fgFlags = (this.fgFlags & ~COLOR_MASK) >>> 0;
      } else if (p >= 90 && p <= 97) {
        this.fgFlags = ((this.fgFlags & ~COLOR_MASK) | INDEXED | (p - 90 + 8)) >>> 0;
      } else if (p >= 40 && p <= 47) {
        this.bg = (INDEXED | (p - 40)) >>> 0;
      } else if (p === 49) {
        this.bg = 0;
      } else if (p >= 100 && p <= 107) {
        this.bg = (INDEXED | (p - 100 + 8)) >>> 0;
      } else if (p === 38 || p === 48) {
        const isFg = p === 38;
        const mode = i + 1 < count ? params[i + 1]! : -1;
        if (mode === 5 && i + 2 < count) {
          const color = INDEXED | Math.max(0, Math.min(255, params[i + 2]!));
          if (isFg) this.fgFlags = ((this.fgFlags & ~COLOR_MASK) | color) >>> 0;
          else this.bg = color;
          i += 2;
        } else if (mode === 2 && i + 4 < count) {
          const r = Math.max(0, Math.min(255, params[i + 2]!));
          const g = Math.max(0, Math.min(255, params[i + 3]!));
          const b = Math.max(0, Math.min(255, params[i + 4]!));
          const rgb = (r << 16) | (g << 8) | b;
          if (isFg) this.fgFlags = ((this.fgFlags & ~COLOR_MASK) | RGB | rgb) >>> 0;
          else this.bg = (RGB | rgb) >>> 0;
          i += 4;
        }
      }
    }
  }
}

export function packedRgb(rgb: readonly number[]): number {
  if (!Array.isArray(rgb) || rgb.length !== 3 || rgb.some(n => !Number.isInteger(n) || n < 0 || n > 255)) {
    throw new Error("Invalid terminal color");
  }
  return RGB | rgb[0]! << 16 | rgb[1]! << 8 | rgb[2]!;
}

export function cellColor(side: "fg" | "bg" | "cursor", color: number): string {
  if (color === 0) return "";
  if (color & INDEXED) return " rsi-term-" + side + "-" + (color & 15);
  // Each hex digit selects one fixed channel contribution in the stylesheet.
  const hex = color.toString(16);
  const prefix = side === "fg" ? "tf" : side === "bg" ? "tb" : "tc";
  return ` rsi-term-${side}-rgb ${prefix}0${hex[1]} ${prefix}1${hex[2]} ${prefix}2${hex[3]}` +
    ` ${prefix}3${hex[4]} ${prefix}4${hex[5]} ${prefix}5${hex[6]}`;
}

export function classNamesFor(flags: number, bg: number, cursor: boolean, palette?: Uint32Array): string {
  const fg = resolve(flags & COLOR_MASK, palette);
  bg = resolve(bg, palette);
  let classes = !bg && (fg & INDEXED) ? ` rsi-term-ink-${fg & 15}` : cellColor("fg", fg);
  if (bg) {
    classes += cellColor("bg", bg);
    if (!fg) classes += " rsi-term-contrast";
  }
  if (flags & ATTR_INVERSE) classes += " rsi-term-inv";
  if (flags & ATTR_BOLD) classes += " rsi-term-bold";
  if (flags & ATTR_DIM) classes += " rsi-term-dim";
  if (flags & ATTR_ITALIC) classes += " rsi-term-italic";
  if (flags & ATTR_UNDERLINE) classes += " rsi-term-underline";
  if (flags & ATTR_STRIKE) classes += " rsi-term-strike";
  if (cursor) classes += " rsi-term-cursor";
  return classes.slice(1);
}

const controls = /[\x00-\x08\x0b-\x1f\x7f-\x9f]/g;
const NEEDS_REPLAY = /\r|\u0008|\u001b\[[\u0030-\u003f]*[\u0020-\u002f]*K/;
const OSC_OR_STRING = /(?:\u001b\][^\u0007\u001b]*(?:\u0007|\u001b\\)?|\u001b[PX^_][^\u001b]*(?:\u001b\\)?|[\x90\x98\x9d\x9e\x9f][^\x07\x1b\x9c]*(?:\x07|\x1b\\|\x9c)?)/g;
const NON_CSI_ESCAPE = /\u001b(?!\[)[\u0020-\u002f]*[\u0030-\u007e]?/g;
const INERT_CONTROL = /[\u0000-\u0007\u000b\u000c\u000e-\u001a\u001c-\u001f\u007f-\x9a\x9c]/g;
const CSI_SEQUENCE = /(?:\u001b\[|\x9b)([\u0030-\u003f]*)[\u0020-\u002f]*([\u0040-\u007e])/g;
const TAB_WIDTH = 8;
const ZERO_WIDTH = /^[\p{Mn}\p{Me}\p{Cf}\u200b-\u200f\u2060]$/u;
const WIDE_CHAR = /\p{Script=Han}|\p{Script=Hiragana}|\p{Script=Katakana}|\p{Script=Hangul}|\p{Emoji_Presentation}|[\uff01-\uff60\u3000-\u303e]/u;

function isWide(char: string): boolean {
  const code = char.codePointAt(0);
  return code !== undefined && code >= 0x1100 && WIDE_CHAR.test(char);
}

interface ReplayCell {
  fgFlags: number;
  bg: number;
  char: string;
  spacer?: boolean;
}

function applySgrParams(style: AnsiStyle, rawParams: string, scratch: Int32Array): void {
  if (!rawParams) {
    style.apply(scratch, 0);
    return;
  }
  const parts = rawParams.split(";");
  if (parts.length > MAX_CSI_PARAMS) return;
  for (let i = 0; i < parts.length; i++) {
    const part = parts[i]!;
    let val = 0;
    for (let j = 0; j < part.length; j++) {
      const code = part.charCodeAt(j);
      if (code < 48 || code > 57) {
        return;
      }
      val = Math.min(65535, val * 10 + code - 48);
    }
    scratch[i] = val;
  }
  style.apply(scratch, parts.length);
}

function writeReplayed(input: string, emit: (text: string, classes: string) => void): void {
  const cleaned = input
    .replace(/\r\n/g, "\n")
    .replace(OSC_OR_STRING, "")
    .replace(NON_CSI_ESCAPE, "")
    .replace(INERT_CONTROL, "");
  const lines = cleaned.split("\n");
  const style = new AnsiStyle();
  const scratch = new Int32Array(MAX_CSI_PARAMS);

  for (let lineIdx = 0; lineIdx < lines.length; lineIdx++) {
    const line = lines[lineIdx]!;
    if (!NEEDS_REPLAY.test(line)) {
      let at = 0;
      CSI_SEQUENCE.lastIndex = 0;
      for (let match = CSI_SEQUENCE.exec(line); match !== null; match = CSI_SEQUENCE.exec(line)) {
        if (match.index > at) {
          emit(line.slice(at, match.index), classNamesFor(style.fgFlags, style.bg, false));
        }
        at = match.index + match[0].length;
        if (match[2] === "m") applySgrParams(style, match[1]!, scratch);
      }
      if (at < line.length) {
        emit(line.slice(at), classNamesFor(style.fgFlags, style.bg, false));
      }
    } else {
      const columns: (ReplayCell | undefined)[] = [];
      let cursor = 0;
      const clear = (index: number, fill: string) => {
        const cell = columns[index];
        if (cell?.spacer && index > 0) {
          columns[index - 1] = { fgFlags: style.fgFlags, bg: style.bg, char: fill };
        } else if (cell !== undefined && isWide(cell.char) && columns[index + 1]?.spacer) {
          columns[index + 1] = { fgFlags: style.fgFlags, bg: style.bg, char: fill };
        }
        columns[index] = { fgFlags: style.fgFlags, bg: style.bg, char: fill };
      };
      const consume = (chunk: string) => {
        for (const char of chunk) {
          if (char === "\r") {
            cursor = 0;
            continue;
          }
          if (char === "\u0008") {
            cursor = Math.max(0, cursor - 1);
            continue;
          }
          if (char === "\t") {
            const stop = cursor + TAB_WIDTH - (cursor % TAB_WIDTH);
            for (; cursor < stop; cursor++) {
              columns[cursor] ??= { fgFlags: style.fgFlags, bg: style.bg, char: " " };
            }
            continue;
          }
          if (ZERO_WIDTH.test(char)) {
            const targetIdx = cursor > 0 && columns[cursor - 1]?.spacer && cursor > 1 ? cursor - 2 : cursor - 1;
            const base = targetIdx >= 0 ? columns[targetIdx] : undefined;
            if (base && !base.spacer) {
              columns[targetIdx] = { fgFlags: base.fgFlags, bg: base.bg, char: base.char + char };
            }
            continue;
          }
          clear(cursor, " ");
          if (isWide(char)) clear(cursor + 1, " ");
          columns[cursor] = { fgFlags: style.fgFlags, bg: style.bg, char };
          cursor += 1;
          if (isWide(char)) {
            columns[cursor] = { fgFlags: style.fgFlags, bg: style.bg, char: "", spacer: true };
            cursor += 1;
          }
        }
      };

      let at = 0;
      CSI_SEQUENCE.lastIndex = 0;
      for (let match = CSI_SEQUENCE.exec(line); match !== null; match = CSI_SEQUENCE.exec(line)) {
        if (match.index > at) consume(line.slice(at, match.index));
        at = match.index + match[0].length;
        const params = match[1]!;
        const final = match[2]!;
        if (final === "K") {
          const mode = params.split(";")[0]!;
          if (mode === "1") {
            for (let idx = 0; idx <= cursor; idx++) clear(idx, " ");
          } else {
            columns.length = mode === "2" ? 0 : cursor;
          }
        } else if (final === "m") {
          applySgrParams(style, params, scratch);
        }
      }
      if (at < line.length) consume(line.slice(at));

      let runText = "";
      let runFg = -1;
      let runBg = -1;
      for (let idx = 0; idx < columns.length; idx++) {
        const col = columns[idx] ?? { fgFlags: 0, bg: 0, char: " " };
        const leadIntact = idx > 0 && isWide(columns[idx - 1]?.char ?? "");
        const ch = col.spacer && !leadIntact ? " " : col.char;
        if (!ch) continue;
        if (col.fgFlags !== runFg || col.bg !== runBg) {
          if (runText) emit(runText, classNamesFor(runFg, runBg, false));
          runText = ch;
          runFg = col.fgFlags;
          runBg = col.bg;
        } else {
          runText += ch;
        }
      }
      if (runText) emit(runText, classNamesFor(runFg, runBg, false));
    }
    if (lineIdx + 1 < lines.length) emit("\n", "");
  }
}

/** Only rendition is meaningful in recorded output. Other sequences are consumed in constant space. */
export class AnsiText {
  #mode: "text" | "escape" | "intermediate" | "csi" | "string" | "end" = "text";
  #osc = false;
  #style = new AnsiStyle();
  #params = new Int32Array(MAX_CSI_PARAMS);
  #count = 0;

  write(input: string, emit: (text: string, classes: string) => void) {
    let i = 0;
    while (i < input.length) {
      if (this.#mode === "text") {
        controls.lastIndex = i;
        const end = controls.exec(input)?.index ?? input.length;
        if (end > i) emit(input.slice(i, end), classNamesFor(this.#style.fgFlags, this.#style.bg, false));
        i = end;
        if (i === input.length) return;
      }
      const c = input.charCodeAt(i++);
      if (c === 0x18 || c === 0x1a || c === 0x9c) {
        this.#mode = "text";
      } else if (this.#mode === "string" || this.#mode === "end") {
        if ((this.#osc && c === 7) || (this.#mode === "end" && c === 92)) this.#mode = "text";
        else this.#mode = c === 27 ? "end" : "string";
      } else if (c === 27) {
        this.#mode = "escape";
      } else if (c === 0x9b || (this.#mode === "escape" && c === 91)) {
        this.#mode = "csi";
        this.#count = 1;
        this.#params[0] = 0;
      } else if (c === 0x9d || c === 0x90 || c === 0x98 || c === 0x9e || c === 0x9f ||
          (this.#mode === "escape" && "]PX^_".includes(String.fromCharCode(c)))) {
        this.#osc = c === 0x9d || c === 93;
        this.#mode = "string";
      } else if (this.#mode === "csi") {
        if (c >= 64 && c <= 126) {
          if (c === 109 && this.#count <= MAX_CSI_PARAMS) this.#style.apply(this.#params, this.#count);
          this.#mode = "text";
        } else if (this.#count <= MAX_CSI_PARAMS) {
          const index = this.#count - 1;
          if (c >= 48 && c <= 57) this.#params[index] = Math.min(65535, this.#params[index]! * 10 + c - 48);
          else if (c === 59 && this.#count < MAX_CSI_PARAMS) this.#params[this.#count++] = 0;
          else this.#count = MAX_CSI_PARAMS + 1;
        }
      } else if (this.#mode !== "text") {
        this.#mode = c >= 32 && c <= 47 ? "intermediate" : "text";
      }
    }
  }
}

export function hasVisibleAnsiOutput(text: string): boolean {
  if (!text) return false;
  controls.lastIndex = 0;
  if (!controls.test(text) && !NEEDS_REPLAY.test(text)) return text.trim().length > 0;
  let visible = false;
  const check = (run: string) => {
    if (!visible && run.trim().length > 0) visible = true;
  };
  if (NEEDS_REPLAY.test(text)) writeReplayed(text, check);
  else new AnsiText().write(text, check);
  return visible;
}

export function appendAnsi(body: HTMLElement, text: string) {
  if (!text) return;
  const replay = NEEDS_REPLAY.test(text);
  controls.lastIndex = 0;
  if (!replay && !controls.test(text)) return body.append(text);
  body.classList.add("rsi-ansi");
  const emit = (run: string, classes: string) => {
    if (!run) return;
    if (!classes) return body.append(run);
    const span = body.ownerDocument.createElement("span");
    span.className = classes;
    span.textContent = run;
    body.append(span);
  };
  if (replay) writeReplayed(text, emit);
  else new AnsiText().write(text, emit);
}
