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

function indexedColor(n: number): number {
  if (n < 16) return INDEXED | n;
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
  apply(params:Int32Array, count:number): void {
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
          const color = indexedColor(Math.max(0, Math.min(255, params[i + 2]!)));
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

function cellColor(side: "fg" | "bg", color: number): string {
  if (color === 0) return "";
  if (color & INDEXED) return " rsi-term-" + side + "-" + (color & 15);
  // Each hex digit selects one fixed channel contribution in the stylesheet.
  const hex = color.toString(16);
  const prefix = side === "fg" ? "tf" : "tb";
  return ` rsi-term-${side}-rgb ${prefix}0${hex[1]} ${prefix}1${hex[2]} ${prefix}2${hex[3]}` +
    ` ${prefix}3${hex[4]} ${prefix}4${hex[5]} ${prefix}5${hex[6]}`;
}

export function classNamesFor(flags: number, bg: number, cursor: boolean): string {
  const fg = flags & COLOR_MASK;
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

/** Only rendition is meaningful in recorded output. Other sequences are consumed in constant space. */
export class AnsiText {
  #mode: "text" | "escape" | "intermediate" | "csi" | "string" | "end" = "text";
  #osc = false;
  #style = new AnsiStyle();
  #params = new Int32Array(MAX_CSI_PARAMS);
  #count = 0;

  write(input:string, emit:(text:string, classes:string) => void) {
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

export function appendAnsi(body:HTMLElement, text:string) {
  if (!text) return;
  controls.lastIndex = 0;
  if (!controls.test(text)) return body.append(text);
  body.classList.add("rsi-ansi");
  new AnsiText().write(text, (run, classes) => {
    if (!classes) return body.append(run);
    const span = body.ownerDocument.createElement("span");
    span.className = classes;
    span.textContent = run;
    body.append(span);
  });
}
