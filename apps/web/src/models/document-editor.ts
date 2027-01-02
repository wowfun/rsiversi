import {decodeEditableUtf8, type LineBreak} from "../kernel/utf8.ts";
import type {workspaceFiles} from "./workspace-files.ts";

const MiB = 1024 * 1024;
const undoLimit = 8 * MiB;
const memoryLimit = 64 * MiB;
type FilePort = Pick<ReturnType<typeof workspaceFiles>, "writeFile" | "readComplete" | "observeEntry">;
type Fragment = {text:string; breaks:LineBreak[]; revision:number};
type Patch = {at:number; line:number; removed:Fragment; inserted:Fragment; size:number};
export type DiskVersion = {bytes:Uint8Array; version:string};

export function documentKey(workspace:string, path:string) {
  return "local\0" + workspace + "\0" + path;
}

function lineStarts(text:string, count:number) {
  const starts = new Uint32Array(count + 1);
  for (let i = 1; i <= count; i++) starts[i] = text.indexOf("\n", starts[i - 1]) + 1;
  return starts;
}

function lineAt(starts:Uint32Array, offset:number) {
  let lo = 0, hi = starts.length;
  while (lo + 1 < hi) {
    const mid = (lo + hi) >>> 1;
    if (starts[mid]! <= offset) lo = mid;
    else hi = mid;
  }
  return lo;
}

function cost(text:string, breaks:number) {
  return 2 * text.length + 12 * breaks;
}

function sameBytes(a:Uint8Array, b:Uint8Array) {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

export class DocumentBuffer {
  readonly key:string;
  readonly target:string;
  readonly path:string;
  readonly bytePath:string;
  readonly #registry:DocumentBufferRegistry;
  readonly #files:FilePort;
  readonly #bom:boolean;
  readonly #eol:LineBreak;
  #breaks:LineBreak[];
  #starts:Uint32Array;
  #original:DiskVersion;
  #history:Patch[] = [];
  #cursor = 0;
  #historySize = 0;
  #sequence = 0;
  #saved = 0;
  #watch?:ReturnType<FilePort["observeEntry"]>;
  #pendingGrowth = 0;
  #listeners = new Set<() => void>();
  text:string;
  revision = 0;
  savingRevision?:number;
  changed = false;
  retired = false;
  selection:[number,number] = [0,0];

  constructor(registry:DocumentBufferRegistry, key:string, target:string, path:string, bytePath:string, disk:DiskVersion, files:FilePort) {
    this.#registry = registry;
    this.key = key;
    this.target = target;
    this.path = path;
    this.bytePath = bytePath;
    this.#files = files;
    this.#original = disk;
    const decoded = decodeEditableUtf8(disk.bytes);
    this.#bom = decoded.bom;
    this.#eol = decoded.defaultEol;
    this.text = decoded.lines.join("\n");
    this.#breaks = decoded.breaks;
    this.#starts = lineStarts(this.text, decoded.breaks.length);
  }
  get dirty() { return this.savingRevision !== undefined || this.revision !== this.#saved; }
  get mounted() { return this.#listeners.size > 0; }
  get size() { return cost(this.text,this.#breaks.length) + this.#original.bytes.length + this.#pendingGrowth + this.#historySize; }
  get historySize() { return this.#historySize; }
  get watching() { return !!this.#watch; }

  subscribe(listener:()=>void) {
    this.#listeners.add(listener);
    this.watch();
    return () => {
      this.#listeners.delete(listener);
      if (!this.mounted && !this.dirty) this.#registry.release(this);
    };
  }
  watch() {
    if (this.retired || this.savingRevision !== undefined || this.#watch || !this.#registry.watchAvailable) return;
    const watch = this.#files.observeEntry(this.path, () => this.diskChanged(), () => { this.#watch = undefined; });
    if (!watch.active) return;
    this.#watch = watch;
    void watch.ready.then(version => {
      if (this.#watch === watch && version !== undefined && version !== this.#original.version) this.diskChanged();
    });
  }
  stop() { this.#watch?.stop(); this.#watch = undefined; }
  diskChanged() { this.changed = true; this.#emit(); }
  retire() { this.retired = true; this.stop(); this.#emit(); }
  #emit() { for (const update of this.#listeners) update(); }

  edit(next:string, start:number, end:number) {
    if (this.retired || next === this.text) return;
    const old = this.text;
    // Clamp both ends to the pre-edit range. Equal neighboring lines can have different terminators.
    // Ordinary typing leaves both sides intact. IME and word deletion can change more.
    const max = Math.min(start, next.length);
    let at = max;
    if (!next.startsWith(old.slice(0,max))) {
      at = 0;
      while (at < max && old.charCodeAt(at) === next.charCodeAt(at)) at++;
    }
    const maxSuffix = Math.min(old.length - end, next.length - at);
    let suffix = maxSuffix;
    if (suffix && !next.endsWith(old.slice(-suffix))) {
      suffix = 0;
      while (suffix < maxSuffix && old.charCodeAt(old.length-1-suffix) === next.charCodeAt(next.length-1-suffix)) suffix++;
    }
    const line = lineAt(this.#starts,at);
    const to = old.length - suffix;
    const insertedText = next.slice(at,next.length - suffix);
    let count = 0;
    for (let i = insertedText.indexOf("\n"); i !== -1; i = insertedText.indexOf("\n", i+1)) count++;
    const after = lineAt(this.#starts,to);
    const delta = cost(next,count + this.#breaks.length - (after-line)) - cost(old,this.#breaks.length);
    this.#registry.admit(this,delta);
    const removed = {text:old.slice(at,to), breaks:this.#breaks.slice(line,after), revision:this.revision};
    const inserted = {text:insertedText, breaks:Array<LineBreak>(count).fill(this.#eol), revision:++this.#sequence};
    const size = 96 + cost(removed.text,removed.breaks.length) + cost(inserted.text,count);
    const patch = {at,line,removed,inserted,size};
    while (this.#history.length > this.#cursor) this.#historySize -= this.#history.pop()!.size;
    const allowance = Math.min(undoLimit, memoryLimit - this.#registry.bytes + this.#historySize - delta);
    if (size > allowance) this.clearHistory();
    else {
      let trim = 0;
      while (this.#historySize + size > allowance) this.#historySize -= this.#history[trim++]!.size;
      if (trim) this.#history.splice(0,trim);
      this.#history.push(patch);
      this.#historySize += size;
    }
    this.#cursor = this.#history.length;
    this.#apply(patch,removed,inserted,next);
  }

  clearHistory() {
    this.#history.length = this.#cursor = this.#historySize = 0;
  }

  undo(redo = false) {
    if (this.retired) return;
    const patch = this.#history[this.#cursor - (redo ? 0 : 1)];
    if (!patch) return;
    const from = redo ? patch.removed : patch.inserted;
    const to = redo ? patch.inserted : patch.removed;
    this.#registry.admit(this,cost(to.text,to.breaks.length) - cost(from.text,from.breaks.length),to.revision !== this.#saved);
    this.#cursor += redo ? 1 : -1;
    this.#apply(patch,from,to,this.text.slice(0,patch.at) + to.text + this.text.slice(patch.at + from.text.length));
    return patch.at + to.text.length;
  }

  #apply({at,line}:Patch, from:Fragment, to:Fragment, next:string) {
    const wasDirty = this.dirty;
    this.text = next;
    if (from.breaks.length || to.breaks.length) {
      this.#breaks = this.#breaks.slice(0,line).concat(to.breaks,this.#breaks.slice(line+from.breaks.length));
      this.#starts = lineStarts(next,this.#breaks.length);
    } else if (from.text.length !== to.text.length) {
      const delta = to.text.length - from.text.length;
      for (let i = line+1; i < this.#starts.length; i++) this.#starts[i] = this.#starts[i]! + delta;
    }
    this.revision = to.revision;
    this.selection = [at+to.text.length,at+to.text.length];
    if (this.dirty !== wasDirty) this.#registry.notify();
    this.#emit();
  }

  encode() {
    let i = 0;
    const text = this.text.replace(/\n/g, () => this.#breaks[i++]!);
    const bytes = new TextEncoder().encode(this.#bom ? "\ufeff" + text : text);
    if (bytes.length > 16 * MiB) throw new RangeError("error.editTooLarge");
    return bytes;
  }

  async save(confirm:()=>Promise<boolean>) {
    if (this.retired || this.savingRevision !== undefined) return false;
    if (!this.dirty) return true;
    const revision = this.revision;
    const bytes = this.encode();
    const rearm = this.watching || this.mounted;
    const growth = Math.max(0,bytes.length - this.#original.bytes.length);
    this.#registry.admit(this,growth);
    this.#pendingGrowth = growth;
    this.savingRevision = revision;
    // Ready on the replacement watch compares against the write receipt,
    // so our own rename needs neither an invalidation nor a full reread.
    this.stop();
    this.#emit();
    const write = (expectedVersion:string) => this.#files.writeFile(this.path,bytes,{expectedVersion});
    try {
      let result;
      try { result = await write(this.#original.version); }
      catch (error) {
        if ((error as {detail?:{code?:string}})?.detail?.code !== "version_mismatch") throw error;
        const disk = await this.#files.readComplete(this.bytePath);
        this.changed = !sameBytes(this.#original.bytes,disk.bytes);
        if (this.changed && !await confirm() || this.retired) return false;
        result = await write(disk.version);
      }
      this.#original = {bytes,version:result.version!};
      this.#saved = revision;
      this.changed = false;
      return this.revision === revision;
    } finally {
      this.savingRevision = undefined;
      this.#pendingGrowth = 0;
      if (rearm && (this.mounted || this.dirty)) this.watch();
      else if (rearm) this.#registry.release(this);
      this.#registry.notify();
      this.#emit();
    }
  }
}

export class DocumentBufferRegistry {
  #buffers = new Map<string,DocumentBuffer>();
  #listeners = new Set<()=>void>();
  get bytes() { let n = 0; for (const b of this.#buffers.values()) n += b.size; return n; }
  get dirty() { return [...this.#buffers.values()].filter(b => b.dirty); }
  get watchAvailable() { return [...this.#buffers.values()].filter(b => b.watching).length < 8; }
  get(key:string) { return this.#buffers.get(key); }
  subscribe(listener:()=>void) {
    this.#listeners.add(listener);
    return () => this.#listeners.delete(listener);
  }
  notify() { for (const listener of this.#listeners) listener(); }
  admit(current:DocumentBuffer|undefined, extra:number, dirty = true) {
    if (dirty && !current?.dirty && this.dirty.length >= 8) throw new RangeError("error.editLimit");
    if (this.bytes + extra <= memoryLimit) return;
    for (const buffer of this.#buffers.values()) {
      if (buffer === current || buffer.dirty || buffer.mounted) continue;
      this.release(buffer);
      if (this.bytes + extra <= memoryLimit) return;
    }
    for (const buffer of this.#buffers.values()) {
      if (buffer === current || buffer.dirty || !buffer.historySize) continue;
      buffer.clearHistory();
      if (this.bytes + extra <= memoryLimit) return;
    }
    throw new RangeError("error.editTooLarge");
  }
  open(workspace:string, target:string, path:string, bytePath:string, disk:DiskVersion, files:FilePort) {
    const key = documentKey(workspace,path);
    const existing = this.get(key);
    if (existing) return existing;
    this.admit(undefined,disk.bytes.length);
    const buffer = new DocumentBuffer(this,key,target,path,bytePath,disk,files);
    this.admit(undefined,buffer.size);
    this.#buffers.set(key,buffer);
    return buffer;
  }
  release(buffer:DocumentBuffer) {
    if (this.get(buffer.key) !== buffer || buffer.savingRevision !== undefined) return;
    buffer.stop();
    this.#buffers.delete(buffer.key);
    if (buffer.dirty) this.notify();
  }
  retire(target:string) {
    let recovered = false;
    for (const buffer of this.#buffers.values()) {
      if (buffer.target !== target || buffer.retired) continue;
      if (buffer.dirty || buffer.mounted) {
        buffer.retire();
        recovered ||= buffer.dirty;
      } else this.release(buffer);
    }
    if (recovered) this.notify();
  }
  dispose() { for (const buffer of this.#buffers.values()) buffer.stop(); this.#buffers.clear(); }
}
