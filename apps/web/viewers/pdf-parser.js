/** Pure-JS zero-WASM PDF parser using fflate for /FlateDecode streams and page display lists. */
import { inflateSync, unzlibSync } from "fflate";

const MAX_PAGES = 1200;
const MAX_STREAM_BYTES = 16 * 1024 * 1024;

function findBytesAscii(bytes, needle, from = 0, limit = bytes.length) {
  const nLen = needle.length;
  if (nLen === 0 || from + nLen > limit) return -1;
  const first = needle.charCodeAt(0);
  const stop = limit - nLen;
  outer: for (let i = from; i <= stop; i++) {
    if (bytes[i] !== first) continue;
    for (let j = 1; j < nLen; j++) {
      if (bytes[i + j] !== needle.charCodeAt(j)) continue outer;
    }
    return i;
  }
  return -1;
}

const latin1Decoder = new TextDecoder("latin1");

function decodeLatin1(bytes, start = 0, end = bytes.length) {
  return latin1Decoder.decode(start === 0 && end === bytes.length ? bytes : bytes.subarray(start, end));
}

function inflatePdfStream(data, predictor = 1, columns = 1, colors = 1, bpc = 8) {
  let raw;
  try {
    raw = unzlibSync(data);
  } catch {
    try {
      raw = inflateSync(data.subarray(2));
    } catch {
      raw = inflateSync(data);
    }
  }
  if (raw.byteLength > MAX_STREAM_BYTES) throw new Error("large");
  if (predictor < 10) return raw;
  const bpp = Math.max(1, Math.ceil((colors * bpc) / 8));
  const rowBytes = Math.ceil((columns * colors * bpc) / 8);
  const stride = rowBytes + 1;
  const rows = Math.floor(raw.length / stride);
  const out = new Uint8Array(rows * rowBytes);
  let prev = new Uint8Array(rowBytes);
  for (let r = 0; r < rows; r++) {
    const type = raw[r * stride];
    const row = new Uint8Array(rowBytes);
    const base = r * stride + 1;
    for (let i = 0; i < rowBytes; i++) {
      const x = raw[base + i];
      const a = i >= bpp ? row[i - bpp] : 0;
      const b = prev[i];
      const c = i >= bpp ? prev[i - bpp] : 0;
      if (type === 0) row[i] = x;
      else if (type === 1) row[i] = (x + a) & 0xff;
      else if (type === 2) row[i] = (x + b) & 0xff;
      else if (type === 3) row[i] = (x + ((a + b) >> 1)) & 0xff;
      else if (type === 4) {
        const p = a + b - c;
        const pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
        const pr = pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
        row[i] = (x + pr) & 0xff;
      } else row[i] = x;
    }
    out.set(row, r * rowBytes);
    prev = row;
  }
  return out;
}

const DELIM = new Uint8Array(128);
for (let c = 0; c <= 32; c++) DELIM[c] = 1;
for (const ch of "()<>[]{}/%") DELIM[ch.charCodeAt(0)] = 1;
const TOK_ASCII_STR = Symbol("ascii");

class PdfTokenizer {
  constructor(str, pos = 0, allowRefs = true) {
    this.s = str;
    this.p = pos;
    this.len = str.length;
    this.allowRefs = allowRefs;
    this.asciiVal = "";
  }

  skipWs() {
    const s = this.s;
    let p = this.p;
    const len = this.len;
    while (p < len) {
      const c = s.charCodeAt(p);
      if (c === 37) {
        // % comment
        while (p < len && s.charCodeAt(p) !== 10 && s.charCodeAt(p) !== 13) p++;
      } else if (c === 32 || c === 10 || c === 13 || c === 9 || c === 12 || c === 0) {
        p++;
      } else break;
    }
    this.p = p;
  }

  readObject() {
    this.skipWs();
    if (this.p >= this.len) return null;
    const s = this.s;
    const c = s.charCodeAt(this.p);

    if (c === 60 && s.charCodeAt(this.p + 1) === 60) {
      this.p += 2;
      const dict = Object.create(null);
      while (this.p < this.len) {
        this.skipWs();
        if (s.charCodeAt(this.p) === 62 && s.charCodeAt(this.p + 1) === 62) {
          this.p += 2;
          break;
        }
        const key = this.readObject();
        if (typeof key !== "string") break;
        const val = this.readObject();
        dict[key] = val;
      }
      return dict;
    }

    if (c === 91) {
      this.p++;
      const arr = [];
      while (this.p < this.len) {
        this.skipWs();
        if (s.charCodeAt(this.p) === 93) {
          this.p++;
          break;
        }
        const item = this.readObject();
        if (item === null) break;
        arr.push(item);
      }
      return arr;
    }

    if (c === 40) {
      // Literal string (...): fast-path unescaped single-level strings with zero Array/Uint8Array allocations.
      const strStart = this.p + 1;
      let scan = strStart;
      let fastOk = true;
      while (scan < this.len) {
        const ch = s.charCodeAt(scan);
        if (ch === 41) break;
        if (ch === 92 || ch === 40 || ch === 13) { fastOk = false; break; }
        scan++;
      }
      if (fastOk && scan < this.len) {
        this.p = scan + 1;
        return { __asciiStr: s.slice(strStart, scan) };
      }
      this.p++;
      let depth = 1;
      const bytes = [];
      while (this.p < this.len && depth > 0) {
        const ch = s.charCodeAt(this.p++);
        if (ch === 92) {
          const esc = s.charCodeAt(this.p++);
          if (esc === 110) bytes.push(10);
          else if (esc === 114) bytes.push(13);
          else if (esc === 116) bytes.push(9);
          else if (esc === 98) bytes.push(8);
          else if (esc === 102) bytes.push(12);
          else if (esc === 10 || esc === 13) {
            if (esc === 13 && s.charCodeAt(this.p) === 10) this.p++;
          } else if (esc >= 48 && esc <= 55) {
            let oct = String.fromCharCode(esc);
            for (let k = 0; k < 2; k++) {
              const d = s.charCodeAt(this.p);
              if (d >= 48 && d <= 55) {
                oct += String.fromCharCode(d);
                this.p++;
              } else break;
            }
            bytes.push(parseInt(oct, 8) & 0xff);
          } else {
            bytes.push(esc & 0xff);
          }
        } else if (ch === 40) {
          depth++;
          bytes.push(ch);
        } else if (ch === 41) {
          depth--;
          if (depth > 0) bytes.push(ch);
        } else {
          bytes.push(ch & 0xff);
        }
      }
      return { __pdfStr: new Uint8Array(bytes) };
    }

    if (c === 60) {
      // Hex string <...>
      this.p++;
      let hex = "";
      while (this.p < this.len && s.charCodeAt(this.p) !== 62) {
        const cc = s.charCodeAt(this.p++);
        if ((cc >= 48 && cc <= 57) || (cc >= 65 && cc <= 70) || (cc >= 97 && cc <= 102)) {
          hex += String.fromCharCode(cc);
        }
      }
      if (this.p < this.len) this.p++;
      if (hex.length % 2 === 1) hex += "0";
      const out = new Uint8Array(hex.length / 2);
      for (let i = 0; i < out.length; i++) out[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16);
      return { __pdfStr: out };
    }

    if (c === 47) {
      // Name /Foo
      const nameStart = this.p;
      this.p++;
      let hasHash = false;
      while (this.p < this.len) {
        const ch = s.charCodeAt(this.p);
        if (ch < 128 && DELIM[ch]) break;
        if (ch === 35) hasHash = true;
        this.p++;
      }
      if (!hasHash) return s.slice(nameStart, this.p);
      let name = "/";
      let idx = nameStart + 1;
      while (idx < this.p) {
        if (s.charCodeAt(idx) === 35 && idx + 2 < this.p) {
          name += String.fromCharCode(parseInt(s.slice(idx + 1, idx + 3), 16));
          idx += 3;
        } else {
          name += s[idx++];
        }
      }
      return name;
    }

    // Number, indirect ref `N G R`, boolean, null, or operator token
    const start = this.p;
    while (this.p < this.len) {
      const ch = s.charCodeAt(this.p);
      if (ch < 128 && DELIM[ch]) break;
      this.p++;
    }
    const word = s.slice(start, this.p);
    if (word === "true") return true;
    if (word === "false") return false;
    if (word === "null") return null;
    if ((c >= 48 && c <= 57) || c === 43 || c === 45 || c === 46) {
      if (word !== "+" && word !== "-" && word !== ".") {
        const num = Number(word);
        if (!Number.isNaN(num)) {
          if (this.allowRefs && Number.isInteger(num) && num >= 0) {
            const save = this.p;
            this.skipWs();
            const gStart = this.p;
            while (this.p < this.len) {
              const d = s.charCodeAt(this.p);
              if (d < 48 || d > 57) break;
              this.p++;
            }
            if (this.p > gStart) {
              const gen = Number(s.slice(gStart, this.p));
              this.skipWs();
              if (s.charCodeAt(this.p) === 82) {
                const next = this.p + 1 < this.len ? s.charCodeAt(this.p + 1) : 32;
                if (next < 128 && DELIM[next]) {
                  this.p++;
                  return { __ref: num, gen };
                }
              }
            }
            this.p = save;
          }
          return num;
        }
      }
    }
    return { __op: word };
  }

  /** Zero-allocation content-stream scanner: operators return plain strings (never starting with '/'),
   *  unescaped literal strings store into `this.asciiVal` and return `TOK_ASCII_STR`. */
  readContentToken() {
    this.skipWs();
    if (this.p >= this.len) return null;
    const s = this.s;
    const c = s.charCodeAt(this.p);

    if (c === 40) {
      const strStart = this.p + 1;
      let scan = strStart;
      let fastOk = true;
      while (scan < this.len) {
        const ch = s.charCodeAt(scan);
        if (ch === 41) break;
        if (ch === 92 || ch === 40 || ch === 13) { fastOk = false; break; }
        scan++;
      }
      if (fastOk && scan < this.len) {
        this.p = scan + 1;
        this.asciiVal = s.slice(strStart, scan);
        return TOK_ASCII_STR;
      }
      return this.readObject();
    }

    if (c === 47) {
      const nameStart = this.p;
      let p = nameStart + 1;
      let hasHash = false;
      while (p < this.len) {
        const ch = s.charCodeAt(p);
        if (ch < 128 && DELIM[ch]) break;
        if (ch === 35) hasHash = true;
        p++;
      }
      if (!hasHash) {
        this.p = p;
        return s.slice(nameStart, p);
      }
      return this.readObject();
    }

    if (c === 60 || c === 91) {
      return this.readObject();
    }

    const start = this.p;
    if ((c >= 48 && c <= 57) || c === 43 || c === 45 || c === 46) {
      let p = start;
      let neg = false;
      if (c === 45) { neg = true; p++; }
      else if (c === 43) { p++; }
      let intPart = 0;
      let digits = 0;
      while (p < this.len) {
        const d = s.charCodeAt(p);
        if (d < 48 || d > 57) break;
        intPart = intPart * 10 + (d - 48);
        digits++;
        p++;
      }
      let fracPart = 0;
      let fracDiv = 1;
      if (p < this.len && s.charCodeAt(p) === 46) {
        p++;
        while (p < this.len) {
          const d = s.charCodeAt(p);
          if (d < 48 || d > 57) break;
          fracPart = fracPart * 10 + (d - 48);
          fracDiv *= 10;
          digits++;
          p++;
        }
      }
      if (digits > 0 && (p >= this.len || (s.charCodeAt(p) < 128 && DELIM[s.charCodeAt(p)]))) {
        this.p = p;
        const val = fracDiv > 1 ? intPart + fracPart / fracDiv : intPart;
        return neg ? -val : val;
      }
    }
    while (this.p < this.len) {
      const ch = s.charCodeAt(this.p);
      if (ch < 128 && DELIM[ch]) break;
      this.p++;
    }
    const word = s.slice(start, this.p);
    if ((c >= 48 && c <= 57) || c === 43 || c === 45 || c === 46) {
      if (word !== "+" && word !== "-" && word !== ".") {
        const num = Number(word);
        if (!Number.isNaN(num)) return num;
      }
    }
    if (word === "true") return true;
    if (word === "false") return false;
    if (word === "null") return null;
    return word;
  }
}

function decodeAsciiString(raw, cmap) {
  if (!cmap || cmap.size === 0 || cmap.__identityAscii) {
    return raw;
  }
  let out = "";
  const len = raw.length;
  for (let i = 0; i < len; ) {
    const b0 = raw.charCodeAt(i) & 0xff;
    if (i + 1 < len) {
      const two = (b0 << 8) | (raw.charCodeAt(i + 1) & 0xff);
      if (cmap.has(two)) {
        out += cmap.get(two);
        i += 2;
        continue;
      }
    }
    out += cmap.get(b0) ?? String.fromCharCode(b0);
    i++;
  }
  return out;
}

function decodePdfString(strObj, cmap) {
  if (typeof strObj?.__asciiStr === "string") {
    return decodeAsciiString(strObj.__asciiStr, cmap);
  }
  const bytes = strObj?.__pdfStr;
  if (!(bytes instanceof Uint8Array)) return "";
  if (bytes.length >= 2 && bytes[0] === 0xfe && bytes[1] === 0xff) {
    let out = "";
    for (let i = 2; i + 1 < bytes.length; i += 2) {
      out += String.fromCharCode((bytes[i] << 8) | bytes[i + 1]);
    }
    return out;
  }
  if (cmap && cmap.size > 0) {
    let out = "";
    for (let i = 0; i < bytes.length; ) {
      if (i + 1 < bytes.length) {
        const two = (bytes[i] << 8) | bytes[i + 1];
        if (cmap.has(two)) {
          out += cmap.get(two);
          i += 2;
          continue;
        }
      }
      const one = bytes[i];
      out += cmap.get(one) ?? String.fromCharCode(one);
      i++;
    }
    return out;
  }
  let out = "";
  for (let i = 0; i < bytes.length; i++) {
    const b = bytes[i];
    out += b >= 32 && b !== 127 ? String.fromCharCode(b) : b === 9 ? " " : "";
  }
  return out;
}

function parseToUnicodeCMap(text) {
  const map = new Map();
  const hexToStr = hex => {
    let out = "";
    for (let i = 0; i + 3 < hex.length; i += 4) {
      out += String.fromCharCode(parseInt(hex.slice(i, i + 4), 16));
    }
    return out || String.fromCharCode(parseInt(hex, 16));
  };
  for (const m of text.matchAll(/beginbfchar([\s\S]*?)endbfchar/g)) {
    for (const pair of m[1].matchAll(/<([0-9a-fA-F]+)>\s*<([0-9a-fA-F]+)>/g)) {
      map.set(parseInt(pair[1], 16), hexToStr(pair[2]));
    }
  }
  for (const m of text.matchAll(/beginbfrange([\s\S]*?)endbfrange/g)) {
    for (const rng of m[1].matchAll(/<([0-9a-fA-F]+)>\s*<([0-9a-fA-F]+)>\s*<([0-9a-fA-F]+)>/g)) {
      const start = parseInt(rng[1], 16);
      const end = parseInt(rng[2], 16);
      let dst = parseInt(rng[3], 16);
      for (let code = start; code <= end && code - start < 512; code++, dst++) {
        map.set(code, String.fromCharCode(dst));
      }
    }
  }
  let identityAscii = map.size > 0;
  for (const [k, v] of map) {
    if (k >= 256 || (k >= 32 && k <= 126 && (v.length !== 1 || v.charCodeAt(0) !== k))) {
      identityAscii = false;
      break;
    }
  }
  map.__identityAscii = identityAscii;
  return map;
}

function multiplyMatrix(m1, m2) {
  return [
    m1[0] * m2[0] + m1[1] * m2[2],
    m1[0] * m2[1] + m1[1] * m2[3],
    m1[2] * m2[0] + m1[3] * m2[2],
    m1[2] * m2[1] + m1[3] * m2[3],
    m1[4] * m2[0] + m1[5] * m2[2] + m2[4],
    m1[4] * m2[1] + m1[5] * m2[3] + m2[5],
  ];
}

function rgbHex(r, g, b) {
  const ri = r <= 0 ? 0 : r >= 1 ? 255 : (r * 255 + 0.5) | 0;
  const gi = g <= 0 ? 0 : g >= 1 ? 255 : (g * 255 + 0.5) | 0;
  const bi = b <= 0 ? 0 : b >= 1 ? 255 : (b * 255 + 0.5) | 0;
  return "#" + ((1 << 24) | (ri << 16) | (gi << 8) | bi).toString(16).slice(1);
}

class LazyPdfPage {
  constructor(ctx, entry) {
    this._ctx = ctx;
    this._entry = entry;
    this._meta = null;
    this._decoded = null;
  }

  _ensureMeta() {
    if (this._meta !== null) return this._meta;
    const entry = this._entry;
    const { parseIndirect, resolve } = this._ctx;
    let node = entry.node;
    let boxRaw = entry.box;
    let rotRaw = entry.rotate;
    let res = entry.resources;
    if (!node && (entry.lazyId !== undefined || entry.lazyRef)) {
      let cur = entry.lazyId !== undefined ? parseIndirect(entry.lazyId) : resolve(entry.lazyRef);
      let guard = 0;
      while (cur && typeof cur === "object" && cur["/Type"] === "/Pages" && Array.isArray(cur["/Kids"]) && guard++ < 8) {
        boxRaw = resolve(cur["/CropBox"]) ?? resolve(cur["/MediaBox"]) ?? boxRaw;
        if (typeof cur["/Rotate"] === "number") rotRaw = cur["/Rotate"];
        res = resolve(cur["/Resources"]) ?? res;
        cur = resolve(cur["/Kids"][0]);
      }
      node = cur && typeof cur === "object" ? cur : Object.create(null);
      boxRaw = resolve(node["/CropBox"]) ?? resolve(node["/MediaBox"]) ?? boxRaw;
      if (typeof node["/Rotate"] === "number") rotRaw = node["/Rotate"];
      res = resolve(node["/Resources"]) ?? res;
    }
    const box = Array.isArray(boxRaw) && boxRaw.length === 4 ? boxRaw.map(Number) : [0, 0, 612, 792];
    const width = Math.max(72, Math.abs(box[2] - box[0]));
    const height = Math.max(72, Math.abs(box[3] - box[1]));
    if (!Number.isFinite(width + height)) throw Error("invalid");
    const rotate = ((Number(rotRaw ?? 0) % 360) + 360) % 360;
    this._meta = { node, box, width, height, rotate, resources: res };
    return this._meta;
  }

  _ensureDecoded() {
    if (this._decoded === null) {
      const m = this._ensureMeta();
      this._decoded = this._ctx.decodePageDisplayList(m, m.box, m.width, m.height);
    }
    return this._decoded;
  }

  release() { this._decoded = null; }
  get width() { return this._ensureMeta().width; }
  get height() { return this._ensureMeta().height; }
  get rotate() { return this._ensureMeta().rotate; }
  get texts() { return this._ensureDecoded().texts; }
  get rects() { return this._ensureDecoded().rects; }
  get lines() { return this._ensureDecoded().lines; }
}

/** Parses raw PDF bytes into a compact list of lazy page dimensions, vector shapes, and text runs. */
export function readPdf(bytes) {
  const header = decodeLatin1(bytes, 0, Math.min(bytes.length, 1024));
  if (!header.includes("%PDF-")) throw new Error("invalid");

  const objects = new Map();
  let xrefOffsets = null;
  let fullText = null;
  let rootRef = null;

  // Tail-first O(1) path: parse classic ASCII `xref` + `trailer` directly on Uint8Array bytes without
  // scanning the entire file for `/ObjStm` or decoding the xref table to a JS string.
  let usedXrefFastPath = false;
  const tailStart = Math.max(0, bytes.length - 4096);
  const tailText = decodeLatin1(bytes, tailStart, bytes.length);
  const startXrefMatches = Array.from(tailText.matchAll(/startxref\s+(\d+)/g));
  const lastMatch = startXrefMatches.at(-1);
  const xrefPos = lastMatch ? Number(lastMatch[1]) : -1;
  if (xrefPos > 0 && xrefPos + 5 <= bytes.length) {
    let xp = xrefPos;
    while (xp < bytes.length && bytes[xp] <= 32) xp++;
    if (
      xp + 5 <= bytes.length &&
      bytes[xp] === 120 &&
      bytes[xp + 1] === 114 &&
      bytes[xp + 2] === 101 &&
      bytes[xp + 3] === 102 &&
      bytes[xp + 4] <= 32
    ) {
      const trailerPos = findBytesAscii(bytes, "trailer", xp + 4, bytes.length);
      if (trailerPos > xp + 4) {
        const trailerSlice = decodeLatin1(bytes, trailerPos + 7, Math.min(bytes.length, trailerPos + 2048));
        const tDict = new PdfTokenizer(trailerSlice, 0).readObject();
        if (tDict && typeof tDict === "object" && tDict["/Root"] && !tDict["/Prev"] && !tDict["/XRefStm"]) {
          let table = new Int32Array(Math.max(64, Number(tDict["/Size"]) || 64));
          table.fill(-1);
          let entriesFound = 0;
          let p = xp + 4;
          const skipXrefWs = () => {
            while (p < trailerPos && bytes[p] <= 32) p++;
          };
          const readUInt = () => {
            skipXrefWs();
            const s0 = p;
            let val = 0;
            while (p < trailerPos) {
              const cc = bytes[p];
              if (cc < 48 || cc > 57) break;
              val = val * 10 + (cc - 48);
              p++;
            }
            return p > s0 ? val : -1;
          };
          let ok = true;
          while (ok) {
            skipXrefWs();
            if (p >= trailerPos) break;
            const startId = readUInt();
            const count = readUInt();
            if (startId < 0 || count < 0) { ok = false; break; }
            if (startId + count > table.length) {
              const grown = new Int32Array(Math.max(table.length * 2, startId + count));
              grown.fill(-1);
              grown.set(table);
              table = grown;
            }
            for (let k = 0; k < count; k++) {
              skipXrefWs();
              if (p + 18 > trailerPos) { ok = false; break; }
              let off = 0;
              for (let d = 0; d < 10; d++) {
                const digit = bytes[p + d] - 48;
                if (digit < 0 || digit > 9) { off = -1; break; }
                off = off * 10 + digit;
              }
              const flag = bytes[p + 17];
              if (off < 0 || (flag !== 110 && flag !== 102)) { ok = false; break; }
              if (flag === 110 && off > 0 && off < bytes.length) {
                table[startId + k] = off;
                entriesFound++;
              }
              p += 18;
              while (p < trailerPos && bytes[p] !== 10 && bytes[p] !== 13) p++;
            }
          }
          if (ok && entriesFound > 0) {
            xrefOffsets = table;
            rootRef = tDict["/Root"];
            usedXrefFastPath = true;
          }
        }
      }
    }
  }

  let hasObjStm = false;
  if (!usedXrefFastPath) {
    hasObjStm = findBytesAscii(bytes, "/ObjStm", 0, bytes.length) >= 0;
    fullText = decodeLatin1(bytes);
    const objRegex = /(\d+)\s+(\d+)\s+obj\b/g;
    let match;
    while ((match = objRegex.exec(fullText)) !== null) {
      const id = Number(match[1]);
      const bodyStart = match.index + match[0].length;
      objects.set(id, { offset: bodyStart });
    }
  }

  const parsedCache = new Map();

  function parseIndirectAtOffset(byteOffset) {
    const probeEnd = Math.min(bytes.length, byteOffset + 64);
    const hdrSlice = decodeLatin1(bytes, byteOffset, probeEnd);
    const hdrMatch = /^\s*\d+\s+\d+\s+obj\b/.exec(hdrSlice);
    if (!hdrMatch) return null;
    const bodyStart = byteOffset + hdrMatch[0].length;
    const headerLimit = Math.min(bytes.length, bodyStart + 1024);
    let endObjPos = findBytesAscii(bytes, "endobj", bodyStart, headerLimit);
    let streamPos = findBytesAscii(bytes, "stream", bodyStart, endObjPos >= 0 ? endObjPos : headerLimit);
    if (streamPos < 0 && endObjPos < 0) {
      endObjPos = findBytesAscii(bytes, "endobj", bodyStart, bytes.length);
      streamPos = findBytesAscii(bytes, "stream", bodyStart, endObjPos >= 0 ? endObjPos : bytes.length);
    }
    const sliceEnd = streamPos >= 0 ? streamPos + 6 : (endObjPos >= 0 ? endObjPos : bytes.length);
    let bodyText = decodeLatin1(bytes, bodyStart, sliceEnd);
    let tok = new PdfTokenizer(bodyText, 0);
    let val = tok.readObject();
    if (streamPos >= 0 && tok.p >= bodyText.length) {
      if (endObjPos < 0) endObjPos = findBytesAscii(bytes, "endobj", bodyStart, bytes.length);
      if (endObjPos > sliceEnd) {
        bodyText = decodeLatin1(bytes, bodyStart, endObjPos);
        tok = new PdfTokenizer(bodyText, 0);
        val = tok.readObject();
      }
    }
    tok.skipWs();
    let result = val;
    if (bodyText.startsWith("stream", tok.p) && val && typeof val === "object") {
      let sStart = bodyStart + tok.p + 6;
      if (bytes[sStart] === 13 && bytes[sStart + 1] === 10) sStart += 2;
      else if (bytes[sStart] === 10 || bytes[sStart] === 13) sStart += 1;
      const length = resolve(val["/Length"]);
      let raw;
      if (typeof length === "number" && length >= 0 && sStart + length <= bytes.length) {
        raw = bytes.subarray(sStart, sStart + length);
      } else {
        const endIdx = findBytesAscii(bytes, "endstream", sStart, bytes.length);
        raw = bytes.subarray(sStart, endIdx >= 0 ? endIdx : bytes.length);
      }
      result = { __stream: true, dict: val, raw };
    }
    return result;
  }

  function parseIndirect(id) {
    if (parsedCache.has(id)) return parsedCache.get(id);
    if (xrefOffsets && id >= 0 && id < xrefOffsets.length) {
      const bo = xrefOffsets[id];
      if (bo > 0) {
        const result = parseIndirectAtOffset(bo);
        parsedCache.set(id, result);
        return result;
      }
    }
    const entry = objects.get(id);
    if (!entry) return null;
    if (entry.value !== undefined) {
      parsedCache.set(id, entry.value);
      return entry.value;
    }
    const tok = new PdfTokenizer(fullText, entry.offset);
    const val = tok.readObject();
    tok.skipWs();
    let result = val;
    if (fullText.startsWith("stream", tok.p) && val && typeof val === "object") {
      let sStart = tok.p + 6;
      if (fullText.charCodeAt(sStart) === 13 && fullText.charCodeAt(sStart + 1) === 10) sStart += 2;
      else if (fullText.charCodeAt(sStart) === 10 || fullText.charCodeAt(sStart) === 13) sStart += 1;
      const length = resolve(val["/Length"]);
      let raw;
      if (typeof length === "number" && length >= 0 && sStart + length <= bytes.length) {
        raw = bytes.subarray(sStart, sStart + length);
      } else {
        const endIdx = fullText.indexOf("endstream", sStart);
        raw = bytes.subarray(sStart, endIdx >= 0 ? endIdx : bytes.length);
      }
      result = { __stream: true, dict: val, raw };
    }
    parsedCache.set(id, result);
    return result;
  }

  function resolve(val) {
    if (val && typeof val === "object" && typeof val.__ref === "number") {
      return parseIndirect(val.__ref);
    }
    return val;
  }

  function decodeStreamBytes(streamObj) {
    if (!streamObj?.__stream) return new Uint8Array(0);
    const filter = resolve(streamObj.dict["/Filter"]);
    const filters = Array.isArray(filter) ? filter : filter ? [filter] : [];
    let data = streamObj.raw;
    const decodeParms = resolve(streamObj.dict["/DecodeParms"]);
    const parms = Array.isArray(decodeParms) ? resolve(decodeParms[0]) : decodeParms;
    for (const f of filters) {
      if (f === "/FlateDecode" || f === "/Fl") {
        data = inflatePdfStream(
          data,
          Number(parms?.["/Predictor"] ?? 1),
          Number(parms?.["/Columns"] ?? 1),
          Number(parms?.["/Colors"] ?? 1),
          Number(parms?.["/BitsPerComponent"] ?? 8),
        );
      }
    }
    return data;
  }

  // Expand any /ObjStm compressed object streams only when present so standard PDFs skip scanning all objects.
  if (hasObjStm && !usedXrefFastPath) {
    for (const id of Array.from(objects.keys())) {
      const obj = parseIndirect(id);
      if (obj?.__stream && obj.dict["/Type"] === "/ObjStm") {
        try {
          const data = decodeStreamBytes(obj);
          const text = decodeLatin1(data);
          const first = Number(obj.dict["/First"] ?? 0);
          const count = Number(obj.dict["/N"] ?? 0);
          const headerTok = new PdfTokenizer(text.slice(0, first));
          const pairs = [];
          for (let k = 0; k < count; k++) {
            const objNum = headerTok.readObject();
            const relOff = headerTok.readObject();
            if (typeof objNum === "number" && typeof relOff === "number") pairs.push([objNum, first + relOff]);
          }
          for (const [objNum, off] of pairs) {
            if (!objects.has(objNum)) {
              const innerTok = new PdfTokenizer(text, off);
              objects.set(objNum, { value: innerTok.readObject() });
            }
          }
        } catch {
          // Ignore malformed ObjStm; direct objects still load.
        }
      }
    }
  }

  // Find /Root catalog via trailer or scanning parsed objects.
  if (!rootRef && fullText !== null) {
    const trailerIdx = fullText.lastIndexOf("trailer");
    if (trailerIdx >= 0) {
      const tTok = new PdfTokenizer(fullText, trailerIdx + 7);
      const tDict = tTok.readObject();
      if (tDict && typeof tDict === "object" && tDict["/Root"]) rootRef = tDict["/Root"];
    }
  }
  let catalog = rootRef ? resolve(rootRef) : null;
  if (!catalog) {
    for (const id of objects.keys()) {
      const obj = parseIndirect(id);
      if (obj && typeof obj === "object" && obj["/Type"] === "/Catalog") {
        catalog = obj;
        break;
      }
    }
  }
  if (!catalog) throw new Error("invalid");

  const pageList = [];
  function tryFastFlatPagesRoot(pagesRef) {
    if (!usedXrefFastPath || !xrefOffsets || typeof pagesRef?.__ref !== "number") return false;
    const bo = xrefOffsets[pagesRef.__ref];
    if (!(bo > 0)) return false;
    const probeEnd = Math.min(bytes.length, bo + 64);
    const hdrMatch = /^\s*\d+\s+\d+\s+obj\b/.exec(decodeLatin1(bytes, bo, probeEnd));
    if (!hdrMatch) return false;
    const bodyStart = bo + hdrMatch[0].length;
    const endObjPos = findBytesAscii(bytes, "endobj", bodyStart, bytes.length);
    if (endObjPos <= bodyStart) return false;
    const kidsKeyPos = findBytesAscii(bytes, "/Kids", bodyStart, endObjPos);
    if (kidsKeyPos < 0) return false;
    const arrOpen = findBytesAscii(bytes, "[", kidsKeyPos + 5, endObjPos);
    const arrClose = arrOpen >= 0 ? findBytesAscii(bytes, "]", arrOpen + 1, endObjPos) : -1;
    if (arrOpen < 0 || arrClose <= arrOpen) return false;
    // Parse outer /Pages dictionary excluding the large /Kids array.
    const metaText = decodeLatin1(bytes, bodyStart, arrOpen + 1) + decodeLatin1(bytes, arrClose, endObjPos);
    const metaDict = new PdfTokenizer(metaText, 0).readObject();
    if (!metaDict || metaDict["/Type"] !== "/Pages") return false;
    const declaredCount = Number(metaDict["/Count"]);
    if (!(declaredCount > 32)) return false;
    // Scan `N G R` triples directly into a Uint32Array without allocating { __ref } objects.
    const kidIds = new Uint32Array(Math.min(declaredCount, MAX_PAGES));
    let count = 0;
    let p = arrOpen + 1;
    while (p < arrClose) {
      while (p < arrClose && bytes[p] <= 32) p++;
      if (p >= arrClose) break;
      let objId = 0;
      const s0 = p;
      while (p < arrClose && bytes[p] >= 48 && bytes[p] <= 57) objId = objId * 10 + (bytes[p++] - 48);
      if (p === s0) return false;
      while (p < arrClose && bytes[p] <= 32) p++;
      const g0 = p;
      while (p < arrClose && bytes[p] >= 48 && bytes[p] <= 57) p++;
      if (p === g0) return false;
      while (p < arrClose && bytes[p] <= 32) p++;
      if (p >= arrClose || bytes[p] !== 82) return false;
      p++;
      if (count < kidIds.length) kidIds[count] = objId;
      count++;
    }
    if (count !== declaredCount) return false;
    const box = resolve(metaDict["/CropBox"]) ?? resolve(metaDict["/MediaBox"]) ?? [0, 0, 612, 792];
    const rotate = typeof metaDict["/Rotate"] === "number" ? metaDict["/Rotate"] : 0;
    const resources = resolve(metaDict["/Resources"]) ?? null;
    for (let i = 0; i < kidIds.length; i++) {
      pageList.push({ lazyId: kidIds[i], box, rotate, resources });
    }
    return true;
  }

  function collectPages(node, inheritedBox, inheritedRotate, inheritedResources) {
    const resolved = resolve(node);
    if (!resolved || typeof resolved !== "object" || pageList.length >= MAX_PAGES) return;
    const box = resolve(resolved["/CropBox"]) ?? resolve(resolved["/MediaBox"]) ?? inheritedBox;
    const rotate = typeof resolved["/Rotate"] === "number" ? resolved["/Rotate"] : inheritedRotate;
    const resources = resolve(resolved["/Resources"]) ?? inheritedResources;
    if (resolved["/Type"] === "/Pages" && Array.isArray(resolved["/Kids"])) {
      const kids = resolved["/Kids"];
      const declaredCount = Number(resolved["/Count"]);
      if (usedXrefFastPath && declaredCount === kids.length && kids.length > 32) {
        for (const kid of kids) {
          if (pageList.length >= MAX_PAGES) break;
          pageList.push({ lazyRef: kid, box, rotate, resources });
        }
        return;
      }
      for (const kid of kids) {
        collectPages(kid, box, rotate, resources);
      }
    } else if (resolved["/Type"] === "/Page") {
      pageList.push({ node: resolved, box, rotate, resources });
    }
  }
  if (!tryFastFlatPagesRoot(catalog["/Pages"])) {
    collectPages(resolve(catalog["/Pages"]), [0, 0, 612, 792], 0, null);
  }
  if (pageList.length === 0) throw new Error("invalid");

  const fontCache = new Map();
  function readFontInfo(fontRef) {
    const key = fontRef?.__ref ?? null;
    if (key !== null && fontCache.has(key)) return fontCache.get(key);
    const font = resolve(fontRef);
    const baseFont = typeof font?.["/BaseFont"] === "string" ? font["/BaseFont"] : "";
    let cmap = null;
    const toUni = resolve(font?.["/ToUnicode"]);
    if (toUni?.__stream) {
      cmap = parseToUnicodeCMap(decodeLatin1(decodeStreamBytes(toUni)));
    }
    const info = { bold: /bold|black|heavy/i.test(baseFont), italic: /italic|oblique/i.test(baseFont), cmap };
    if (key !== null) fontCache.set(key, info);
    return info;
  }

  function decodePageDisplayList(entry, box, width, height) {
    const fonts = Object.create(null);
    const fontDict = resolve(entry.resources?.["/Font"]);
    if (fontDict && typeof fontDict === "object") {
      for (const [name, ref] of Object.entries(fontDict)) {
        fonts[name] = readFontInfo(ref);
      }
    }

    const contentsRef = resolve(entry.node["/Contents"]);
    const contentStreams = Array.isArray(contentsRef)
      ? contentsRef.map(resolve).filter(s => s?.__stream)
      : contentsRef?.__stream
        ? [contentsRef]
        : [];
    const chunks = contentStreams.map(s => decodeLatin1(decodeStreamBytes(s)));
    const streamText = chunks.join("\n");

    const texts = [];
    const rects = [];
    const lines = [];
    const stack = [];
    let ctm0 = 1, ctm1 = 0, ctm2 = 0, ctm3 = 1, ctm4 = 0, ctm5 = 0;
    let tm0 = 1, tm1 = 0, tm2 = 0, tm3 = 1, tm4 = 0, tm5 = 0;
    let tlm0 = 1, tlm1 = 0, tlm2 = 0, tlm3 = 1, tlm4 = 0, tlm5 = 0;
    let fontSize = 12;
    let fontInfo = { bold: false, italic: false, cmap: null };
    let leading = 0;
    let fillColor = "#111827";
    let strokeColor = "#111827";
    let lastFillR = -1, lastFillG = -1, lastFillB = -1;
    let lastStrokeR = -1, lastStrokeG = -1, lastStrokeB = -1;
    let lineWidth = 1;
    const reBuf = [];
    const segBuf = [];
    let curX = 0, curY = 0, hasCur = false;
    const operands = [];
    const box0 = box[0], box1 = box[1];
    const tok = new PdfTokenizer(streamText, 0, false);

    const emitText = strObj => {
      const str = strObj === TOK_ASCII_STR
        ? decodeAsciiString(tok.asciiVal, fontInfo.cmap)
        : decodePdfString(strObj, fontInfo.cmap);
      if (!str) return;
      const m0 = tm0 * ctm0 + tm1 * ctm2;
      const m1 = tm0 * ctm1 + tm1 * ctm3;
      const m2 = tm2 * ctm0 + tm3 * ctm2;
      const m3 = tm2 * ctm1 + tm3 * ctm3;
      const m4 = tm4 * ctm0 + tm5 * ctm2 + ctm4;
      const m5 = tm4 * ctm1 + tm5 * ctm3 + ctm5;
      const scaleY = (m2 === 0 ? Math.abs(m3) : Math.hypot(m2, m3)) || 1;
      const fs = Math.max(4, Math.abs(fontSize) * scaleY);
      const x = m4 - box0;
      const y = height - (m5 - box1);
      const estW = Math.max(fs * 0.4, str.length * fs * 0.52);
      texts.push({
        str,
        x: Math.round(x * 10) / 10,
        y: Math.round(y * 10) / 10,
        w: Math.round(estW * 10) / 10,
        fontSize: Math.round(fs * 10) / 10,
        bold: fontInfo.bold,
        italic: fontInfo.italic,
        color: fillColor,
      });
      const scaleX = (m1 === 0 ? Math.abs(m0) : Math.hypot(m0, m1)) || 1;
      const adv = estW / scaleX;
      tm4 = adv * tm0 + tm4;
      tm5 = adv * tm1 + tm5;
    };

    while (tok.p < tok.len) {
      const item = tok.readContentToken();
      if (item === null) break;
      if (typeof item === "string" && item.charCodeAt(0) !== 47) {
        const op = item;
        const olen = operands.length;
        switch (op) {
          case "q":
            stack.push({ ctm0, ctm1, ctm2, ctm3, ctm4, ctm5, fillColor, strokeColor, lineWidth });
            break;
          case "Q": {
            const prev = stack.pop();
            if (prev) {
              ({ ctm0, ctm1, ctm2, ctm3, ctm4, ctm5, fillColor, strokeColor, lineWidth } = prev);
              lastFillR = -1;
              lastStrokeR = -1;
            }
            break;
          }
          case "cm":
            if (olen >= 6) {
              const a0 = Number(operands[olen - 6]), a1 = Number(operands[olen - 5]);
              const a2 = Number(operands[olen - 4]), a3 = Number(operands[olen - 3]);
              const a4 = Number(operands[olen - 2]), a5 = Number(operands[olen - 1]);
              const n0 = a0 * ctm0 + a1 * ctm2, n1 = a0 * ctm1 + a1 * ctm3;
              const n2 = a2 * ctm0 + a3 * ctm2, n3 = a2 * ctm1 + a3 * ctm3;
              const n4 = a4 * ctm0 + a5 * ctm2 + ctm4, n5 = a4 * ctm1 + a5 * ctm3 + ctm5;
              ctm0 = n0; ctm1 = n1; ctm2 = n2; ctm3 = n3; ctm4 = n4; ctm5 = n5;
            }
            break;
          case "BT":
            tm0 = 1; tm1 = 0; tm2 = 0; tm3 = 1; tm4 = 0; tm5 = 0;
            tlm0 = 1; tlm1 = 0; tlm2 = 0; tlm3 = 1; tlm4 = 0; tlm5 = 0;
            break;
          case "Tf":
            if (olen >= 2) {
              const name = operands[olen - 2];
              fontSize = Number(operands[olen - 1]) || 12;
              fontInfo = (typeof name === "string" && fonts[name]) || { bold: false, italic: false, cmap: null };
            }
            break;
          case "TL":
            if (olen >= 1) leading = Number(operands[olen - 1]) || 0;
            break;
          case "Td":
            if (olen >= 2) {
              const tx = Number(operands[olen - 2]) || 0;
              const ty = Number(operands[olen - 1]) || 0;
              tlm4 = tx * tlm0 + ty * tlm2 + tlm4;
              tlm5 = tx * tlm1 + ty * tlm3 + tlm5;
              tm0 = tlm0; tm1 = tlm1; tm2 = tlm2; tm3 = tlm3; tm4 = tlm4; tm5 = tlm5;
            }
            break;
          case "TD":
            if (olen >= 2) {
              const tx = Number(operands[olen - 2]) || 0;
              const ty = Number(operands[olen - 1]) || 0;
              leading = -ty;
              tlm4 = tx * tlm0 + ty * tlm2 + tlm4;
              tlm5 = tx * tlm1 + ty * tlm3 + tlm5;
              tm0 = tlm0; tm1 = tlm1; tm2 = tlm2; tm3 = tlm3; tm4 = tlm4; tm5 = tlm5;
            }
            break;
          case "Tm":
            if (olen >= 6) {
              tm0 = tlm0 = Number(operands[olen - 6]);
              tm1 = tlm1 = Number(operands[olen - 5]);
              tm2 = tlm2 = Number(operands[olen - 4]);
              tm3 = tlm3 = Number(operands[olen - 3]);
              tm4 = tlm4 = Number(operands[olen - 2]);
              tm5 = tlm5 = Number(operands[olen - 1]);
            }
            break;
          case "T*":
            tlm4 = -leading * tlm2 + tlm4;
            tlm5 = -leading * tlm3 + tlm5;
            tm0 = tlm0; tm1 = tlm1; tm2 = tlm2; tm3 = tlm3; tm4 = tlm4; tm5 = tlm5;
            break;
          case "Tj":
            if (olen >= 1) emitText(operands[olen - 1]);
            break;
          case "'":
            tlm4 = -leading * tlm2 + tlm4;
            tlm5 = -leading * tlm3 + tlm5;
            tm0 = tlm0; tm1 = tlm1; tm2 = tlm2; tm3 = tlm3; tm4 = tlm4; tm5 = tlm5;
            if (olen >= 1) emitText(operands[olen - 1]);
            break;
          case '"':
            tlm4 = -leading * tlm2 + tlm4;
            tlm5 = -leading * tlm3 + tlm5;
            tm0 = tlm0; tm1 = tlm1; tm2 = tlm2; tm3 = tlm3; tm4 = tlm4; tm5 = tlm5;
            if (olen >= 1) emitText(operands[olen - 1]);
            break;
          case "TJ": {
            const arr = operands[olen - 1];
            if (Array.isArray(arr)) {
              for (const part of arr) {
                if (typeof part === "number") {
                  const dx = (-part / 1000) * fontSize;
                  tm4 = dx * tm0 + tm4;
                  tm5 = dx * tm1 + tm5;
                } else if (part?.__pdfStr || typeof part?.__asciiStr === "string") {
                  emitText(part);
                }
              }
            }
            break;
          }
          case "rg":
            if (olen >= 3) {
              const r = Number(operands[olen - 3]), g = Number(operands[olen - 2]), b = Number(operands[olen - 1]);
              if (r !== lastFillR || g !== lastFillG || b !== lastFillB) {
                lastFillR = r; lastFillG = g; lastFillB = b;
                fillColor = rgbHex(r, g, b);
              }
            }
            break;
          case "RG":
            if (olen >= 3) {
              const r = Number(operands[olen - 3]), g = Number(operands[olen - 2]), b = Number(operands[olen - 1]);
              if (r !== lastStrokeR || g !== lastStrokeG || b !== lastStrokeB) {
                lastStrokeR = r; lastStrokeG = g; lastStrokeB = b;
                strokeColor = rgbHex(r, g, b);
              }
            }
            break;
          case "g":
            if (olen >= 1) {
              const g = Number(operands[olen - 1]);
              if (g !== lastFillR || g !== lastFillG || g !== lastFillB) {
                lastFillR = g; lastFillG = g; lastFillB = g;
                fillColor = rgbHex(g, g, g);
              }
            }
            break;
          case "G":
            if (olen >= 1) {
              const g = Number(operands[olen - 1]);
              if (g !== lastStrokeR || g !== lastStrokeG || g !== lastStrokeB) {
                lastStrokeR = g; lastStrokeG = g; lastStrokeB = g;
                strokeColor = rgbHex(g, g, g);
              }
            }
            break;
          case "w":
            if (olen >= 1) lineWidth = Math.max(0.5, Number(operands[olen - 1]) || 1);
            break;
          case "re":
            if (olen >= 4) {
              const rx = Number(operands[olen - 4]), ry = Number(operands[olen - 3]);
              const rw = Number(operands[olen - 2]), rh = Number(operands[olen - 1]);
              reBuf.push(rx * ctm0 + ctm4 - box0, height - (ry * ctm3 + ctm5 - box1) - rh * ctm3, rw * ctm0, rh * ctm3);
            }
            break;
          case "m":
            if (olen >= 2) {
              curX = Number(operands[olen - 2]) * ctm0 + ctm4 - box0;
              curY = height - (Number(operands[olen - 1]) * ctm3 + ctm5 - box1);
              hasCur = true;
            }
            break;
          case "l":
            if (olen >= 2) {
              const px = Number(operands[olen - 2]) * ctm0 + ctm4 - box0;
              const py = height - (Number(operands[olen - 1]) * ctm3 + ctm5 - box1);
              if (hasCur) segBuf.push(curX, curY, px, py);
              curX = px;
              curY = py;
              hasCur = true;
            }
            break;
          case "f":
          case "F":
          case "f*":
          case "S":
          case "s":
          case "B":
          case "B*": {
            const doFill = op === "f" || op === "F" || op === "f*" || op === "B" || op === "B*";
            const doStroke = op === "S" || op === "s" || op === "B" || op === "B*";
            for (let k = 0; k < reBuf.length; k += 4) {
              rects.push({
                x: reBuf[k], y: reBuf[k + 1], w: reBuf[k + 2], h: reBuf[k + 3],
                fill: doFill ? fillColor : null,
                stroke: doStroke ? strokeColor : null,
                lineWidth,
              });
            }
            if (doStroke) {
              for (let k = 0; k < segBuf.length; k += 4) {
                lines.push({ x1: segBuf[k], y1: segBuf[k + 1], x2: segBuf[k + 2], y2: segBuf[k + 3], stroke: strokeColor, lineWidth });
              }
            }
            reBuf.length = 0;
            segBuf.length = 0;
            hasCur = false;
            break;
          }
          case "n":
            reBuf.length = 0;
            segBuf.length = 0;
            hasCur = false;
            break;
        }
        operands.length = 0;
      } else {
        operands.push(item);
      }
    }

    return { texts, rects, lines };
  }

  const pageCtx = { parseIndirect, resolve, decodePageDisplayList };
  const pages = new Array(pageList.length);
  for (let i = 0; i < pageList.length; i++) {
    pages[i] = new LazyPdfPage(pageCtx, pageList[i]);
  }

  return { kind: "pdf", pageCount: pages.length, pages };
}
