import { utf8Bytes, utf8Prefix } from "../kernel/utf8.ts";

/** Display metadata retained with a Tool intent. */
export interface ToolIntentMeta {
  prompts?: string[];
  taskName?: string;
  description?: string;
  path?: string;
  pattern?: string;
  url?: string;
  query?: string;
  imageSource?: string;
  target?: string;
  message?: string;
  command?: string;
  workdir?: string;
  background?: boolean;
}

type DisplayKey = "taskName" | "description" | "path" | "pattern" | "url" | "query" | "target";
function displayField(name:string): DisplayKey | undefined {
  switch (name) {
    case "subagent":
    case "subagent_fork": return "taskName";
    case "send_message":
    case "interrupt_agent": return "target";
    case "bash":
    case "pwsh":
    case "run_code": return "description";
    case "skill": return "description";
    case "document_render":
    case "document_convert":
    case "document_recalculate":
    case "read":
    case "write":
    case "edit":
    case "file_read": return "path";
    case "glob":
    case "grep": return "pattern";
    case "web_fetch": return "url";
    case "web_search": return "query";
  }
}
function sourceKey(field:DisplayKey, name:string) {
  if (name === "skill") return "name";
  if (name.startsWith("document_")) return "input";
  return field === "taskName" ? "task_name" : field === "path" ? "file_path" : field;
}

export function toolIntentMeta(name:string, args:unknown):ToolIntentMeta | undefined {
  if (name === "ask_user") {
    const questions = (args as {questions?: unknown} | null)?.questions;
    if (!Array.isArray(questions) || !questions.length || questions.length > 3) return;
    const prompts: string[] = [];
    for (const question of questions) {
      const prompt = question?.prompt;
      if (typeof prompt !== "string" || !prompt.trim()) return;
      prompts.push(utf8Bytes(prompt, 512) > 512 ? utf8Prefix(prompt, 509) + "…" : prompt);
    }
    return {prompts};
  }
  const field = displayField(name);
  if (!field || !args || typeof args !== "object") return;
  const obj = args as Record<string, unknown>;
  const text = obj[sourceKey(field,name)] ?? (name === "file_read" || name === "read" ? obj.path : undefined);
  if (name === "web_search" && !text) {
    const source = (obj.image as {source?:unknown} | null)?.source;
    if (typeof source === "string") return {imageSource:source};
  }
  const meta:ToolIntentMeta = typeof text === "string" ? {[field]:text} : {};
  if ((name === "subagent" || name === "subagent_fork" || name === "send_message") &&
      typeof obj.message === "string") meta.message = obj.message;
  if (name === "bash" || name === "pwsh") {
    if (typeof obj.command === "string") meta.command = obj.command;
    if (typeof obj.workdir === "string") meta.workdir = obj.workdir;
    if (obj.run_in_background === true) meta.background = true;
  }
  if (typeof text === "string" || meta.message || meta.command || meta.workdir || meta.background) return meta;
}

export interface PreparingTool {
  id:string;
  role:"tool";
  turnId:string;
  text:"";
  toolName:string;
  toolPhase:"preparing";
  toolMeta?:ToolIntentMeta;
  streaming:true;
}

/**
 * Skip unselected JSON strings and nested values as they arrive. A path or
 * URL needs its closing quote. Ordinary labels may publish a partial prefix.
 */
export class ToolPreview {
  #depth = 0;
  #quoted = false;
  #escaped = false;
  #key = false;
  readonly name:string;
  readonly #display?:DisplayKey;
  #field?:DisplayKey;
  #token = "";
  #done = false;
  #pending?:string;
  #meta?:ToolIntentMeta;

  constructor(name:string) {
    this.name = name;
    this.#display = displayField(name);
    this.#done = !this.#display;
  }

  append(fragments:string | string[]) {
    if (this.#done) return false;
    if (typeof fragments === "string") this.#scan(fragments);
    else for (const fragment of fragments) {
      this.#scan(fragment);
      if (this.#done) break;
    }
    return this.#pending !== undefined;
  }

  publish() {
    if (this.#pending !== undefined && this.#display) {
      const raw = this.#pending;
      this.#pending = undefined;
      // A revision can end in the middle of a Unicode escape. Keep the last visible label.
      try {
        const value = JSON.parse('"' + raw + '"');
        if (value !== this.#meta?.[this.#display]) this.#meta = {[this.#display]:value};
      } catch { /* incomplete or malformed label */ }
    }
    return this.#meta;
  }

  #scan(fragment:string) {
    let start = 0;
    for (let i = 0; i < fragment.length && !this.#done; i++) {
      if (this.#quoted) {
        // Only the backslashes immediately before a quote can escape it, even across chunks.
        const quote = fragment.indexOf('"', i);
        const end = quote < 0 ? fragment.length : quote;
        let first = end;
        while (first > i && fragment[first - 1] === "\\") first--;
        const escaped = ((end - first) % 2 === 1) !== (first === i && this.#escaped);
        this.#escaped = quote < 0 && escaped;
        if (quote < 0) break;
        i = quote;
        if (escaped) continue;
        this.#quoted = false;
        if (this.#depth === 1 && (this.#key || this.#field)) this.#read(fragment.slice(start, i), true);
        continue;
      }
      const ch = fragment[i]!;
      if (ch === '"') {
        this.#quoted = true;
        this.#token = "";
        start = i + 1;
      } else if (ch === "{" || ch === "[") {
        if (++this.#depth === 1) this.#key = true;
      } else if (ch === "}" || ch === "]") {
        if (--this.#depth === 0) this.#done = true;
      } else if (this.#depth === 1 && ch === ",") {
        this.#key = true;
        this.#field = undefined;
      } else if (this.#depth === 1 && ch === ":") this.#key = false;
    }
    if (this.#quoted && this.#depth === 1 && (this.#key || this.#field)) this.#read(fragment.slice(start), false);
  }

  #read(part:string, closed:boolean) {
    const target = this.#field === "path" || this.#field === "url";
    const limit = target ? 8192 : 512;
    if (this.#token.length + part.length > limit) {
      this.#done = true;
      this.#token = "";
      return;
    }
    this.#token += part;
    if (!closed && (this.#key || target || this.#escaped)) return;
    if (!this.#key) {
      this.#pending = this.#token;
      this.#done = closed;
    } else if (this.#display) {
      let value = this.#token;
      if (/[\\\u0000-\u001f]/.test(value)) {
        try { value = JSON.parse('"' + value + '"'); }
        catch { this.#done = true; return; }
      }
      this.#field = value === sourceKey(this.#display,this.name) || ((this.name === "read" || this.name === "file_read") && value === "path")
        ? this.#display : undefined;
    }
    if (closed) this.#token = "";
  }
}
