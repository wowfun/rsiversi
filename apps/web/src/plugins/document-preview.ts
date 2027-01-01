import {loadMarkdownGrammar} from "./markdown.ts";
import type {parseMarkdownFile} from "./markdown-grammar.ts";
import type { SlotAuthorityHandle, SlotOutletController } from "../kernel/slots.ts";
import { mountPresentations } from "./presentations.ts";
import { createBoundedPreviewTask, type BoundedPreviewTask, type WorkspaceFileSelection } from "../kernel/dockkit.ts";
import { fileExtension } from "../primitives/file-type-icon.ts";
import { relativeAsset, workspacePathHex } from "../features/files/file-path.ts";
import { linkedHtmlReference } from "../features/files/html-link.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";

function viewerKind(extension: string) {
  switch (extension) {
    case "pdf": return "pdf";
    case "docx": case "pptx": case "csv": case "tsv": case "xls": case "xlsx": return "office";
    case "md": case "mdx": case "markdown": return "markdown";
    case "htm": case "html": return "html";
    case "png": case "jpg": case "jpeg": case "gif": case "webp": case "bmp": case "ico": case "svg": return "image";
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
  const {name, textPath:path} = file;
  const extension = fileExtension(name).toLowerCase();
  const kind = viewerKind(extension);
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
type PreviewImages = Map<string,{kind:"image"; data:Blob}>;
type AssetTarget = {kind:AssetKind; refs:string[]};
type AssetBody = {mime:string; bytes:Uint8Array<ArrayBuffer>};
type AssetRead = (path:string, image:boolean, signal:AbortSignal) => Promise<AssetBody>;

function* packHtml(doc:Document, source:string): Generator<[string,AssetKind]> {
  // A template's inert owner document never fetches URLs or upgrades elements.
  const template = doc.createElement("template");
  template.innerHTML = source;
  if (template.content.querySelector("base[href]")) return;
  for (const el of template.content.querySelectorAll("link[href],script[src]")) {
    const reference = linkedHtmlReference(el);
    if (reference) yield [reference, el.localName === "script" ? "script" : "stylesheet"];
  }
}

function assetTargets(base:string, references:Iterable<[string,AssetKind]>) {
  const targets = new Map<string,AssetTarget>();
  const seenRefs = new Set<string>();
  for (const [reference, kind] of references) {
    if (seenRefs.has(reference)) continue;
    const path = relativeAsset(base, reference);
    if (!path || (kind === "script" && !/\.js$/i.test(path)) || (kind === "stylesheet" && !/\.css$/i.test(path))) continue;
    seenRefs.add(reference);
    let entry = targets.get(path);
    if (!entry) {
      if (targets.size >= 64) break;
      entry = {kind, refs: [reference]};
      targets.set(path, entry);
    } else {
      entry.refs.push(reference);
    }
  }
  return targets;
}

interface PackedDocument {
  linked?: MessagePort;
  markdown?: {
    source:string;
    prepare?: () => BoundedPreviewTask<{
      parsed:ReturnType<typeof parseMarkdownFile>;
      assets:PreviewImages | undefined;
    }>;
  };
}

export function packDocument(doc:Document, kind:"markdown"|"html", base:string|null, bytes:Uint8Array,
  read:AssetRead, signal:AbortSignal):PackedDocument {
  // Both src and href need a literal '=' in the UTF-8 input.
  if (!base || (kind === "html" && !bytes.includes(0x3d))) return {};
  const source = new TextDecoder().decode(bytes);
  const remaining = 32 * 1024 * 1024 - bytes.length;
  if (kind === "markdown") {
    if (!source.includes("![")) return {markdown:{source}};
    const prepare = () => createBoundedPreviewTask(async active => {
      const grammar = await loadMarkdownGrammar();
      active.throwIfAborted();
      const parsed = grammar.parseMarkdownFile(source);
      const targets = assetTargets(base,grammar.markdownImages(parsed.tokens));
      const images:PreviewImages = new Map();
      await readAssets(targets,remaining,read,active,({refs},{bytes,mime}) => {
        const image = {kind:"image" as const, data:new Blob([bytes],{type:mime})};
        for (const ref of refs) images.set(ref,image);
      });
      return {parsed,assets:images.size ? images : undefined};
    },signal);
    return {markdown:{source,prepare}};
  }
  const start = source.search(/<(?:link|script)\b/i);
  if (start < 0) return {};
  const candidates = source.slice(start);
  const mayLink = (/<script\b/i.test(candidates) && /\bsrc\s*=/i.test(candidates)) ||
    (/<link\b/i.test(candidates) && /\bhref\s*=/i.test(candidates));
  if (!mayLink) return {};
  // Only the owner's immutable source can supply paths, even after byte transfer.
  const {port1,port2} = new MessageChannel();
  const close = () => port1.close();
  signal.addEventListener("abort", close, {once:true});
  port1.onmessage = async () => {
    port1.onmessage = null;
    const task = createBoundedPreviewTask(async active => {
      const targets = assetTargets(base,packHtml(doc,source));
      const assets: (AssetTarget & {bytes:Uint8Array<ArrayBuffer>})[] = [];
      const transfer:ArrayBuffer[] = [];
      await readAssets(targets,remaining,read,active,({kind,refs},{bytes}) => {
        // A single Mux chunk includes its header. Send just the file.
        if (bytes.byteLength !== bytes.buffer.byteLength) bytes = bytes.slice();
        if (bytes.length) transfer.push(bytes.buffer);
        assets.push({kind,refs,bytes});
      });
      return {assets,transfer};
    },signal);
    const {assets,transfer} = await task.promise.catch(() => ({assets:[],transfer:[]}));
    if (!signal.aborted) port1.postMessage(assets,transfer);
    signal.removeEventListener("abort", close);
    close();
  };
  return {linked:port2};
}

async function readAssets(
  targets:Map<string,AssetTarget>, remaining:number, read:AssetRead, signal:AbortSignal,
  receive:(target:AssetTarget,body:AssetBody) => void,
) {
  for (const [path,target] of targets) {
    if (remaining <= 0) break;
    signal.throwIfAborted();
    const image = target.kind === "image";
    let body;
    try { body = await read(workspacePathHex(path),image,signal); }
    catch {
      signal.throwIfAborted();
      continue;
    }
    signal.throwIfAborted();
    if (body.bytes.length > remaining || (!image && body.bytes.length > 4 * 1024 * 1024)) continue;
    remaining -= body.bytes.length;
    receive(target,body);
  }
}
