import {loadMarkdownGrammar} from "./markdown.ts";
import type {parseMarkdownFile} from "./markdown-grammar.ts";
import type { SlotAuthorityHandle, SlotOutletController } from "../kernel/slots.ts";
import { mountPresentations } from "./presentations.ts";
import { createBoundedPreviewTask } from "../kernel/dockkit.ts";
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
type AssetTargets = Map<string, {type: AssetKind; refs: string[]}>;
type AssetRead = (path:string, image:boolean, signal:AbortSignal) => Promise<{mime:string; bytes:Uint8Array<ArrayBuffer>}>;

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

export interface PackedDocument {
  assets?: PreviewAssets;
  linked?: MessagePort;
  markdown?: ReturnType<typeof parseMarkdownFile>;
}

export async function packDocument(doc:Document, kind:"markdown"|"html", file:string, bytes:Uint8Array,
  read:AssetRead, signal:AbortSignal):Promise<PackedDocument> {
  if (kind === "markdown" && !bytes.includes(33)) return {};
  const base = workspacePathText(file);
  if (!base) return {};
  const source = new TextDecoder().decode(bytes);
  let markdown: PackedDocument["markdown"];
  let references: Iterable<[string, AssetKind]>;
  if (kind === "markdown") {
    const grammar = await loadMarkdownGrammar();
    markdown = grammar.parseMarkdownFile(source);
    references = grammar.markdownImages(markdown.tokens);
  } else {
    references = packHtml(doc,source);
  }
  const targets: AssetTargets = new Map();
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
  if (!targets.size) return {markdown};
  const remaining = 32 * 1024 * 1024 - bytes.length;
  if (kind === "html") {
    // The frame can activate this document's fixed bundle once. No address crosses back.
    const {port1,port2} = new MessageChannel();
    const close = () => port1.close();
    signal.addEventListener("abort", close, {once:true});
    port1.onmessage = async () => {
      port1.onmessage = null;
      const task = createBoundedPreviewTask(active => readAssets(targets, remaining, read, active), signal);
      const assets = await task.promise.catch(() => undefined);
      if (!signal.aborted) port1.postMessage(assets);
      signal.removeEventListener("abort", close);
      close();
    };
    return {linked:port2};
  }
  return {markdown, assets:await readAssets(targets, remaining, read, signal)};
}

async function readAssets(targets:AssetTargets, remaining:number, read:AssetRead, signal:AbortSignal) {
  const assets:PreviewAssets = new Map();
  const decoder = new TextDecoder("utf-8",{fatal:true});
  for (const [path,{type,refs}] of targets) {
    if (remaining <= 0) break;
    signal.throwIfAborted();
    try {
      const body = await read(workspacePathHex(path),type === "image",signal);
      signal.throwIfAborted();
      if (body.bytes.length > remaining || (type !== "image" && body.bytes.length > 4 * 1024 * 1024)) continue;
      const asset:Asset = type === "image" ? {kind:type,data:new Blob([body.bytes],{type:body.mime})}
        : {kind:type,data:decoder.decode(body.bytes)};
      remaining -= body.bytes.length;
      for (const ref of refs) assets.set(ref,asset);
    } catch {
      signal.throwIfAborted();
    }
  }
  return assets.size ? assets : undefined;
}
