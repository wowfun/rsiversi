import type { PathSearch, WorkspacePathCandidate } from "../../models/workspace-files.ts";

const defaultExclusions = [
  "node_modules", "dist", "build", "out", "coverage", "target", ".next", ".nuxt", ".turbo", ".venv",
  "__pycache__", ".pytest_cache", ".mypy_cache", ".gradle", ".pnpm-store", ".yarn", ".DS_Store",
  ".Spotlight-V100", ".Trashes", ".fseventsd", "Thumbs.db", "desktop.ini", "$RECYCLE.BIN", "System Volume Information",
];

export const ruleLimit = 128;
export interface SearchSettings {
  hidden:boolean;
  ignore:boolean;
  rules:{path:string; enabled:boolean}[];
}

export function defaultSearch():SearchSettings {
  return {hidden:false,ignore:true,rules:defaultExclusions.map(path=>({path,enabled:true}))};
}

export function exclusion(input:string):string | undefined {
  const path = input.trim().replaceAll("\\","/").replace(/\/{2,}/g,"/").replace(/^(?:\.\/\s*)+/,"").replace(/\/$/,"").trim();
  if (!path || /^(?:\/|~|[a-z]:)|[\0*?[\]{}!]/i.test(path) || path.split("/").some(part=>part==="." || part==="..")) return;
  return path;
}

export function readSearch(raw:string | null):SearchSettings {
  const settings = defaultSearch();
  if (!raw) return settings;
  let value;
  try { value = JSON.parse(raw); }
  catch { return settings; }
  settings.hidden = value?.hidden === true;
  settings.ignore = value?.ignore !== false;
  if (Array.isArray(value?.rules) && value.rules.length <= ruleLimit) {
    const paths = new Set<string>();
    settings.rules = [];
    for (const rule of value.rules) {
      if (typeof rule?.path !== "string" || typeof rule.enabled !== "boolean") continue;
      const path = exclusion(rule.path);
      if (path && !paths.has(path)) {
        paths.add(path);
        settings.rules.push({path,enabled:rule.enabled});
      }
    }
  }
  return settings;
}

export function searchOverrides({hidden,ignore,rules}:SearchSettings) {
  const custom = rules.length !== defaultExclusions.length ||
    rules.some(({path,enabled},i) => !enabled || path !== defaultExclusions[i]);
  if (!hidden && ignore && !custom) return;
  return JSON.stringify({hidden:hidden || undefined,ignore:ignore ? undefined : false,rules:custom ? rules : undefined});
}

export function searchOptions({hidden,ignore,rules}:SearchSettings):PathSearch {
  return {include_hidden:hidden,respect_gitignore:ignore,excluded_paths:rules.filter(r=>r.enabled).map(r=>r.path)};
}

/** Prefer the basename like the Host. Map lowercase expansions to whole source characters. */
export function matchSpans(path:string,query:string) {
  const lower = path.toLowerCase();
  const needle = query.toLowerCase();
  const base = lower.indexOf(needle,lower.lastIndexOf("/")+1);
  const start = base < 0 ? lower.indexOf(needle) : base;
  const spans:[number,number][] = [];
  if (start >= 0 && needle && lower.length === path.length) {
    spans.push([start,start+needle.length]);
    return spans;
  }
  let cursor = 0, folded = 0, offset = 0;
  for (const ch of path) {
    if (cursor === needle.length) break;
    const end = offset+ch.length;
    const next = folded+ch.toLowerCase().length;
    let match = false;
    if (start >= 0) {
      match = next > start;
      if (match) cursor = Math.min(needle.length,next-start);
    } else {
      for (let i=folded; i<next && cursor<needle.length; i++) {
        if (lower[i] === needle[cursor]) { match = true; cursor++; }
      }
    }
    if (match) {
      const last = spans.at(-1);
      if (last?.[1] === offset) last[1] = end;
      else spans.push([offset,end]);
    }
    folded = next;
    offset = end;
  }
  return cursor === needle.length ? spans : [];
}

interface SearchNode {
  path: string;
  display: string;
  name: string;
  kind: WorkspacePathCandidate["kind"];
  children?: SearchLevel;
}
export type SearchLevel = Map<string,SearchNode>;

/** Synthesize open ancestors from path bytes without turning a lossy display name into a file key. */
export function buildSearchTree(items: readonly WorkspacePathCandidate[]) {
  const root: SearchLevel = new Map();
  for (const {display_path,path,kind} of items) {
    const names = display_path.split("/");
    let level = root;
    let start = 0;
    let display = "";
    for (const [index,name] of names.entries()) {
      const last = index === names.length - 1;
      let end = last ? path.length : start;
      while (end < path.length && path.slice(end,end+2) !== "2f") end += 2;
      const key = path.slice(0,end);
      start = end+2;
      display = display ? display + "/" + name : name;
      let entry = level.get(key);
      if (!entry) {
        entry = {path:key,display,name,kind};
        level.set(key,entry);
      }
      if (!last || kind === "directory") {
        entry.kind = "directory";
        level = entry.children ??= new Map();
      }
    }
  }
  return root;
}
