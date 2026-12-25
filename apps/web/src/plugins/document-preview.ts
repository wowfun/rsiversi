import type { SlotAuthorityHandle, SlotOutletController } from "../kernel/slots.ts";
import { mountPresentations } from "./presentations.ts";
import { fileExtension } from "../primitives/file-type-icon.ts";
import { relativeAsset, workspacePathHex, workspacePathText } from "../features/files/file-path.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";

export interface WorkspaceFileSelection {
  line?: number;
  path: string;
  name: string;
}

function viewerKind(extension: string) {
  switch (extension) {
    case "pdf": return "pdf";
    case "docx": case "pptx": case "csv": case "tsv": case "xls": case "xlsx": return "office";
    case "md": case "mdx": case "markdown": return "markdown";
    case "htm": case "html": return "html";
    case "png": case "jpg": case "jpeg": case "gif": case "webp": case "bmp": case "ico": case "svg": return "image";
    case "": case "txt": case "log": return "text";
    default: return "code";
  }
}

export function classifyDocument(name: string) {
  const extension = fileExtension(name).toLowerCase();
  const kind = viewerKind(extension);
  return {
    extension,
    kind,
    format: kind === "pdf" || kind === "office" ? extension : undefined,
    image: kind === "image",
  };
}

export function mountDocument(
  handles: InstalledWorkbenchComposition["handles"],
  file: WorkspaceFileSelection,
  toolbar: HTMLElement,
  status: HTMLElement,
  viewer: HTMLElement,
  refresh: () => void,
  showNavigator: () => void,
  focusOnRemoval: () => void,
) {
  const {name} = file;
  const extension = fileExtension(name).toLowerCase();
  const kind = viewerKind(extension);
  const path = workspacePathText(file.path);
  const row = toolbar.ownerDocument.createElement("div");
  row.className = "rsi-file-actions";
  toolbar.after(row);
  const props = (valid: () => boolean) => ({
    name, path, kind, extension,
    showNavigator() { if (valid()) showNavigator(); },
  });
  function bind(owner: SlotAuthorityHandle | undefined, visible = true) {
    if (!owner) return;
    const host = row.ownerDocument.createElement("div");
    row.append(host);
    return owner.mountOutlet(host, {visible, entryKey:kind, props, focusOnRemoval});
  }
  const general = bind(handles["sidebar.right.tab.document.actions"]);
  const action = bind(handles["sidebar.right.tab.document.action"], false);
  const nativeFormat = extension === "docx" || extension === "pptx" || extension === "xlsx";
  const native = nativeFormat
    ? bind(handles["sidebar.right.tab.document.office.native.action"], false) : undefined;
  let failure: SlotOutletController | undefined;

  function clearFailure() {
    failure?.dispose();
    failure?.element.remove();
    failure = undefined;
  }

  const choices = [handles["sidebar.right.tab.document"]];
  if (kind === "office") {
    if (nativeFormat) choices.push(handles["sidebar.right.tab.document.office.native"]);
    choices.push(extension === "docx" || extension === "pptx"
      ? handles["sidebar.right.tab.document.office.pdf"]
      : handles["sidebar.right.tab.document.office.spreadsheet"]);
  }
  const body = mountPresentations(viewer, choices, props, refresh, focusOnRemoval, kind);

  return {
    get covered() { return body.covered; },
    format: kind === "pdf" || kind === "office" ? extension : undefined,
    image: kind === "image",
    kind,
    clearFailure,
    ready() {
      action?.show(true);
      native?.show(true);
    },
    failed(retry: () => void) {
      action?.show(false);
      native?.show(false);
      const owner = handles["sidebar.right.tab.document.unpreviewable"];
      if (!owner) return;
      const host = row.ownerDocument.createElement("div");
      host.className = "rsi-file-actions";
      status.after(host);
      failure = owner.mountOutlet(host, {
        focusOnRemoval,
        props:valid => ({...props(valid), retry() { if (valid()) retry(); }}),
      });
    },
    dispose() {
      body.dispose();
      action?.dispose();
      native?.dispose();
      clearFailure();
      general?.dispose();
      row.remove();
    },
  };
}

type AssetKind = "image" | "script" | "stylesheet";
type Asset = {kind:"image"; data:Blob} | {kind:"script" | "stylesheet"; data:string};
export type PreviewAssets = Map<string,Asset>;
type AssetRead = (path:string, image:boolean) => Promise<{mime:string; bytes:Uint8Array<ArrayBuffer>}>;

function* packHtml(doc:Document, source:string): Generator<[string,AssetKind]> {
  if (!/<(?:link|script)\b/i.test(source)) return;
  // A template's inert owner document never fetches URLs or upgrades elements.
  const template = doc.createElement("template");
  template.innerHTML = source;
  if (template.content.querySelector("base[href]")) return;
  for (const el of template.content.querySelectorAll("link[href],script[src]")) {
    if (el.localName === "script") {
      const type = el.getAttribute("type")?.trim().toLowerCase();
      if (!type || type === "text/javascript" || type === "application/javascript") {
        yield [el.getAttribute("src")!,"script"];
      }
    } else if (el.getAttribute("rel")?.toLowerCase().split(/\s+/).includes("stylesheet")) {
      yield [el.getAttribute("href")!,"stylesheet"];
    }
  }
}

function* markdownImages(source:string): Generator<[string,AssetKind]> {
  let fenced = false;
  for (const [line] of source.matchAll(/[^\n]+/g)) {
    if (line.startsWith("```")) fenced = !fenced;
    if (fenced || !line.includes("![")) continue;
    for (const hit of line.matchAll(/`[^`]*`|(?<!\\)!\[[^\[\]]*\]\(([^()]+)\)/g)) {
      if (hit[1]) yield [hit[1].trim(),"image"];
    }
  }
}

function hasHtmlExternalTag(bytes: Uint8Array): boolean {
  // Fast ASCII scan for `<link` or `<script` (case-insensitive) to skip UTF-8 decoding when absent.
  for (let i = 0; i + 5 < bytes.length; i++) {
    if (bytes[i] !== 60) continue; // '<'
    const c1 = bytes[i + 1]! | 32;
    if (c1 === 108 && (bytes[i + 2]! | 32) === 105 && (bytes[i + 3]! | 32) === 110 && (bytes[i + 4]! | 32) === 107) {
      return true; // <link
    }
    if (c1 === 115 && i + 7 < bytes.length && (bytes[i + 2]! | 32) === 99 && (bytes[i + 3]! | 32) === 114
      && (bytes[i + 4]! | 32) === 105 && (bytes[i + 5]! | 32) === 112 && (bytes[i + 6]! | 32) === 116) {
      return true; // <script
    }
  }
  return false;
}

export async function packDocument(doc:Document, kind:"markdown"|"html", file:string, bytes:Uint8Array,
  read:AssetRead, signal:AbortSignal):Promise<PreviewAssets | undefined> {
  if (kind === "markdown" && !bytes.includes(33)) return;
  if (kind === "html" && !hasHtmlExternalTag(bytes)) return;
  const base = workspacePathText(file);
  if (!base) return;
  const decoder = new TextDecoder("utf-8",{fatal:true});
  const source = new TextDecoder().decode(bytes);
  const references = kind === "html" ? packHtml(doc,source) : markdownImages(source);
  const targets = new Map<string, {type: AssetKind; refs: string[]}>();
  const seenRefs = new Set<string>();
  for (const [reference, type] of references) {
    if (seenRefs.has(reference)) continue;
    seenRefs.add(reference);
    const path = relativeAsset(base, reference);
    if (!path || (type === "script" && !/\.js$/i.test(path)) || (type === "stylesheet" && !/\.css$/i.test(path))) continue;
    let entry = targets.get(path);
    if (!entry) {
      if (targets.size >= 64) break;
      entry = {type, refs: [reference]};
      targets.set(path, entry);
    } else {
      entry.refs.push(reference);
    }
  }
  if (!targets.size) return;
  let remaining = 32 * 1024 * 1024 - bytes.length;
  if (remaining <= 0) return;
  const ordered = [...targets.entries()];
  const bodies = await Promise.all(ordered.map(async ([path, {type}]) => {
    signal.throwIfAborted();
    try {
      return await read(workspacePathHex(path), type === "image");
    } catch {
      signal.throwIfAborted();
      return undefined;
    }
  }));
  const assets:PreviewAssets = new Map();
  for (let i = 0; i < ordered.length; i++) {
    const body = bodies[i];
    if (!body) continue;
    remaining -= body.bytes.length;
    if (remaining < 0) break;
    const {type, refs} = ordered[i]![1];
    let asset:Asset | undefined;
    if (type === "image") asset = {kind:type, data:new Blob([body.bytes], {type:body.mime})};
    else if (body.bytes.length <= 4 * 1024 * 1024) {
      try { asset = {kind:type, data:decoder.decode(body.bytes)}; } catch { /* invalid utf-8 sibling */ }
    }
    if (asset) for (const ref of refs) assets.set(ref, asset);
  }
  return assets.size ? assets : undefined;
}
