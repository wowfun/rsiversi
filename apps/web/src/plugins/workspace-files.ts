import {
  MAX_CACHED_PREVIEW_BYTES,
  createBoundedPreviewTask,
  createViewerLruPool,
  type BoundedPreviewTask,
} from "../kernel/dockkit.ts";
import { buildSearchTree, matchSpans, type SearchLevel } from "../features/files/file-search.ts";
import { searchSettings } from "../features/files/search-settings.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";
import { classifyDocument, mountDocument, packDocument, type PackedDocument, type WorkspaceFileSelection } from "./document-preview.ts";
import { MuxCallError } from "../kernel/mux-client.ts";
import { createContextMenu, isMenuKey, type ContextAction } from "../primitives/context-menu.ts";
import { createFileTypeIcon } from "../primitives/file-type-icon.ts";
import { icon, type WorkbenchIcon } from "../primitives/icon.ts";
import { createPanelDrag, createWidthDivider } from "../primitives/inspector-divider.ts";
import { createVirtualList } from "../primitives/virtual-list.ts";
import {
  copyImage,
  fileBlob,
  saveFile,
  saveFilePicker,
} from "../features/files/file-actions.ts";
import { localFileTarget, workspacePathHex, workspacePathText } from "../features/files/file-path.ts";
import type { FileTransferManager } from "../features/files/file-drag.ts";
import type { SessionObservations } from "../models/session-observations.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import { createDirectoryListing, type TreeEntry } from "../models/directory-listing.ts";
import { completeWorkspacePaths, sessionFileUrl, workspaceFiles } from "../models/workspace-files.ts";
import type { LocalLauncher } from "../features/open-in-app/open-in-app.ts";
import { renderPatch } from "./review-lines.ts";

interface CachedPreview extends WorkspaceFileSelection, PackedDocument {
  mime: string;
  bytes?: Uint8Array<ArrayBuffer>;
  format?: string;
  parser?: Blob;
  changing?: boolean;
}

function parentDirOf(relPath: string): string {
  const idx = relPath.lastIndexOf("/");
  return idx >= 0 ? relPath.slice(0, idx) : "";
}

interface InlinePreviewRenderer {
  render(payload: Record<string, unknown>): void;
  reset(): void;
  setTheme(theme: string | undefined): void;
  revealLine(line: number): void;
  forget(pathKey: string): void;
  dispose(): void;
}

const inlinePreviewRenderers = new WeakMap<HTMLElement, InlinePreviewRenderer>();
function needsIframeIsolation(spec: Pick<ReturnType<typeof classifyDocument>, "kind" | "format">): boolean {
  return spec.kind === "html" || spec.format === "xls";
}

export function syncPreviewTheme(inspector: HTMLElement) {
  const theme = inspector.ownerDocument.documentElement.dataset.theme;
  for (const frame of inspector.querySelectorAll<HTMLIFrameElement>(".rsi-file-viewer > iframe:not([hidden])")) {
    frame.contentWindow!.postMessage({type:"theme", theme}, "*");
  }
  for (const inline of inspector.querySelectorAll<HTMLElement>(".rsi-file-viewer > .rsi-inline-preview:not([hidden])")) {
    inlinePreviewRenderers.get(inline)?.setTheme(theme);
  }
}

let nextNavigator = 0;

export function mountWorkspaceFiles(
  content: HTMLElement,
  closeInspector: HTMLButtonElement,
  controller: WorkbenchController,
  {target, permission, directories:sharedListings}: SessionObservations,
  transfers: FileTransferManager,
  launcher: LocalLauncher,
  slots: SlotRegistry,
  handles: InstalledWorkbenchComposition["handles"],
  initialFile?: WorkspaceFileSelection,
  selectFile?: (file?:WorkspaceFileSelection) => void,
) {
  const doc = content.ownerDocument;
  const lifetime = new AbortController();
  const listeners = {signal: lifetime.signal};
  const contextMenu = createContextMenu(doc);
  const {mux, desktopBridge} = controller;
  const location = controller.store.getSnapshot().activeWorkspace?.location;
  const files = workspaceFiles(mux, target, location);

  function fileSource(entry: TreeEntry) {
    if (!location || !mux.deviceId) throw new Error(t("files.unconfirmed"));
    return {target, path:entry.path, location, device:mux.deviceId};
  }

  function fileUrl(entry: TreeEntry) {
    const source = fileSource(entry);
    return sessionFileUrl(target, source.path, source.location, source.device);
  }

  function mutationBlock() {
    if (!controller.store.getSnapshot().connected) return "status.reconnecting";
    if (!controller.localSessionWorkspace) return "files.sshMutationUnsupported";
    if (permission.getSnapshot()?.value.sandbox === "read-only") return "files.readOnlyMutation";
  }

  const tree = doc.createElement("nav");
  tree.className = "rsi-file-navigator";
  tree.id = initialFile ? "rsi-file-navigator-" + (++nextNavigator) : "rsi-file-navigator";
  tree.setAttribute("aria-label", t("files.navigator"));

  const navTop = doc.createElement("div");
  navTop.className = "rsi-file-nav-header";
  const search = doc.createElement("input");
  search.type = "search";
  search.className = "rsi-input";
  search.placeholder = t("files.searchHint");
  search.setAttribute("aria-label", t("files.find"));
  search.autocomplete = "off";
  search.spellcheck = false;

  const filters = button(t("files.searchSettings"),"sliders");
  const settings = searchSettings(filters,controller.store.getSnapshot().activeWorkspaceId,queryFiles);
  navTop.append(search,filters);
  const createButtons = (["file", "directory"] as const).map(kind => {
    const action = kind === "file" ? button(t("files.newFile"), "file-plus") : button(t("files.newFolder"), "folder-plus");
    action.dataset.fileToolbarAction = kind === "file" ? "new-file" : "new-folder";
    action.addEventListener("click", () => promptChange({kind, parent: ""}), listeners);
    navTop.append(action);
    return action;
  });
  function syncCreationActions() {
    const blocked = mutationBlock();
    for (const action of createButtons) {
      action.disabled = Boolean(blocked);
      action.title = blocked ? t(blocked) : action.getAttribute("aria-label")!;
    }
  }

  const actionStatus = doc.createElement("p");
  actionStatus.className = "rsi-file-action-status";
  actionStatus.setAttribute("role", "status");
  actionStatus.hidden = true;

  let inlinePrompt: {form: HTMLFormElement; close: () => void} | undefined;

  const browse = doc.createElement("div");
  const matches = doc.createElement("ul");
  matches.className = "rsi-file-list";
  const searchStatus = doc.createElement("p");
  searchStatus.setAttribute("role", "status");
  const fileList = doc.createElement("div");
  const actionRow = doc.createElement("div");
  const actions = handles["sidebar.right.tab.files.actions"]?.mountOutlet(actionRow, {
    visible:false,
    props:valid => ({
      get absolutePath() { return valid() ? controller.localSessionWorkspace ?? null : null; },
      focusSearch() { if (valid()) search.focus(); },
    }),
    focusOnRemoval:() => search.focus({preventScroll:true}),
  });

  const preview = doc.createElement("section");
  preview.className = "rsi-file-preview";
  content.append(preview);

  let readTask: BoundedPreviewTask<CachedPreview> | undefined;
  let selectedLine:number | undefined;
  let selected: (WorkspaceFileSelection & {button?: HTMLButtonElement}) | undefined;
  let documentView: ReturnType<typeof mountDocument> | undefined;
  let displayed: string | undefined;
  let viewerFrame: {frame: HTMLIFrameElement; ready: boolean} | undefined;
  let inlineView: {host: HTMLDivElement; renderer: InlinePreviewRenderer} | undefined;
  const workerBlobs: Partial<Record<"xls", Blob>> = {};

  const previewWatches = new Map<string, ReturnType<typeof files.observeEntry>>();
  const viewerPool = createViewerLruPool<string, CachedPreview>((key, entry) => {
    if (!entry.bytes) viewerFrame?.frame.contentWindow?.postMessage({type: "forget", pathKey: key}, "*");
    inlineView?.renderer.forget(key);
    if (selected?.path !== key) stopPreviewWatch(key);
  });
  const directories = new Map<Element, {
    path: string;
    refresh: (force: boolean) => Promise<void>;
    observe: () => void;
    dispose: () => void;
  }>();

  function observeEntry(key: string, invalidate: () => void, lost?: () => void) {
    if (!controller.localSessionWorkspace || !mux.connected) return;
    const path = workspacePathText(key);
    if (path !== null) return files.observeEntry(path, invalidate, lost);
  }

  function stopPreviewWatch(key: string) {
    previewWatches.get(key)?.stop();
    previewWatches.delete(key);
  }

  function observePreview(key: string) {
    if (previewWatches.has(key)) return;
    const watch = observeEntry(key, () => {
      if (selected?.path === key) void open(selected, true);
      else viewerPool.delete(key);
    }, () => {
      previewWatches.delete(key);
      viewerPool.delete(key);
    });
    if (watch) previewWatches.set(key, watch);
    return watch;
  }

  let pendingTransfer: Promise<unknown> | undefined;
  function showActionStatus(message: string | null) {
    pendingTransfer = undefined;
    actionStatus.textContent = message;
    actionStatus.hidden = !message;
  }

  function ensureFrame() {
    if (viewerFrame) return viewerFrame;
    const frame = doc.createElement("iframe");
    frame.setAttribute("sandbox", "allow-scripts");
    frame.hidden = true;
    const view = {frame, ready:false};
    frame.addEventListener("load", () => { view.ready = true; }, {once:true});
    frame.src = "/preview-local.html";
    viewer.append(frame);
    viewerFrame = view;
    return view;
  }

  function waitForViewer(frame: HTMLIFrameElement, signal: AbortSignal): Promise<void> {
    return new Promise((resolve, reject) => {
      signal.throwIfAborted();
      const abort = () => reject(signal.reason);
      signal.addEventListener("abort", abort, {once:true});
      frame.addEventListener("load", () => {
        signal.removeEventListener("abort", abort);
        resolve();
      }, {once:true, signal});
    });
  }

  async function ensureInlineView() {
    if (inlineView) return inlineView;
    const {createLocalPreviewRenderer} = await import("../../viewers/local-preview.js" as string);
    if (inlineView) return inlineView;
    lifetime.signal.throwIfAborted();
    const host = doc.createElement("div");
    host.className = "rsi-inline-preview";
    host.hidden = true;
    const renderer: InlinePreviewRenderer = createLocalPreviewRenderer(host);
    inlinePreviewRenderers.set(host, renderer);
    viewer.append(host);
    return inlineView = {host, renderer};
  }

  function teardownInlineView() {
    if (!inlineView) return;
    inlinePreviewRenderers.delete(inlineView.host);
    inlineView.renderer.dispose();
    inlineView.host.remove();
    inlineView = undefined;
  }

  function teardownFrame() {
    viewerFrame?.frame.remove();
    viewerFrame = undefined;
    displayed = undefined;
    for (const [path, entry] of viewerPool.entries()) {
      if (!entry.bytes) viewerPool.delete(path);
    }
  }

  function resetActivePreview() {
    previewStatus.hidden = true;
    if (inlineView && !inlineView.host.hidden) {
      inlineView.host.hidden = true;
      delete inlineView.host.dataset.previewName;
      inlineView.renderer.reset();
    }
    if (viewerFrame && !viewerFrame.frame.hidden) {
      viewerFrame.frame.hidden = true;
      viewerFrame.frame.contentWindow?.postMessage({ type: "reset" }, "*");
    }
    displayed = undefined;
  }

  function button(label: string, glyph?: WorkbenchIcon) {
    const node = doc.createElement("button");
    node.type = "button";
    node.className = "rsi-btn-ghost";
    if (glyph) {
      node.setAttribute("aria-label", label);
      node.title = label;
      node.append(icon(doc, glyph));
    } else {
      node.textContent = label;
    }
    return node;
  }

  const toolbar = doc.createElement("header");
  const heading = doc.createElement("strong");
  const previewActionsBtn = button(t("files.actions"), "more");
  previewActionsBtn.dataset.fileActionTrigger = "preview";
  previewActionsBtn.setAttribute("aria-haspopup", "menu");
  const back = button(t("files.close"), "close");
  const toggle = button(t("files.navigator"), "folder");
  toggle.setAttribute("aria-controls", tree.id);
  toggle.setAttribute("aria-expanded", "false");
  const openInApp = launcher.button({
    fileName: () => selected?.name,
    getTargetPath() {
      const root = controller.localSessionWorkspace;
      if (!root || !selected) return null;
      return localFileTarget(root, workspacePathText(selected.path));
    },
    onStatus: showActionStatus,
  });
  toolbar.append(heading, previewActionsBtn, openInApp.element, toggle, back);
  toolbar.hidden = true;
  const layout = doc.createElement("div");
  layout.className = "rsi-file-layout";
  const viewer = doc.createElement("div");
  viewer.className = "rsi-file-viewer";
  viewer.hidden = true;
  const previewStatus = doc.createElement("p");
  previewStatus.setAttribute("role", "status");
  previewStatus.hidden = true;
  viewer.append(previewStatus);
  layout.append(tree);
  preview.append(toolbar, actionStatus, layout);

  function place(append: (host: HTMLElement) => void) {
    return (valid: () => boolean) => ({
      label:toggle.title,
      placeContent(host: HTMLElement) { if (valid()) append(host); },
    });
  }
  const glyph = toggle.firstChild!;
  const stopToggle = slots.mountFactory("sidebar.files.navigator.toggle", toggle, place(host => host.append(glyph)));
  const stopTree = slots.mountFactory("sidebar.files.tree", fileList, place(host => {
    host.append(browse, matches, searchStatus);
  }), {focusOnRemoval:() => search.focus({preventScroll:true})});
  const stopNavigator = slots.mountFactory("sidebar.files.navigator", tree, place(host => {
    host.append(navTop,settings.panel);
    if (inlinePrompt) host.append(inlinePrompt.form);
    host.append(actionRow, fileList);
  }), {focusOnRemoval:() => closeInspector.focus({preventScroll:true})});

  function navigatorResizer() {
    const drag = createPanelDrag(doc);
    const {divider,sync} = createWidthDivider(tree,drag.bind,{
      className:"rsi-file-divider",edge:"left",minimum:180,
      resize(width) { layout.style.setProperty("--navigator",width+"px"); },
    });
    divider.setAttribute("aria-label",t("files.navigator"));
    tree.before(divider);
    const observer = new ResizeObserver(([entry]) => {
      const width = entry!.contentRect.width;
      if (width >= 400) sync(width - (width >= 560 ? 352 : 136),260);
    });
    return {
      show(show:boolean) {
        if (show) observer.observe(layout);
        else observer.disconnect();
      },
      dispose() { observer.disconnect(); drag.cancel(); },
    };
  }
  let resizer:ReturnType<typeof navigatorResizer> | undefined;
  function showNavigator(show: boolean) {
    if (show && selected) resizer ??= navigatorResizer();
    resizer?.show(show);
    if (show && !directories.has(browse)) directory(browse, "");
    tree.hidden = !show;
    actions?.show(show);
    toggle.setAttribute("aria-expanded", String(show));
    layout.classList.toggle("is-browsing", show);
  }
  let revealSelection = false;
  function focusSelection() {
    selected?.button?.focus();
    if (!selected?.button || doc.activeElement !== selected.button) {
      revealSelection = !!selected;
      search.focus();
    }
  }
  type FileChange =
    | {kind: "file" | "directory"; parent: string}
    | {kind: "rename" | "delete"; path: string; entry: TreeEntry};

  function promptChange(change: FileChange) {
    const reason = mutationBlock();
    if (reason) {
      showActionStatus(t(reason));
      return;
    }
    const opener = doc.activeElement;
    showNavigator(true);
    showActionStatus("");
    inlinePrompt?.form.remove();
    const form = doc.createElement("form");
    form.className = "rsi-file-inline-form";
    const submit = doc.createElement("button");
    submit.type = "submit";
    submit.className = "rsi-btn";
    const cancel = button(t("common.cancel"));
    let input: HTMLInputElement | undefined;
    if (change.kind === "delete") {
      const msg = doc.createElement("span");
      msg.textContent = t(change.entry.kind === "directory" ? "files.deleteFolderConfirm" : "files.deleteConfirm")
        .replace("{path}", () => change.path);
      form.setAttribute("aria-label", msg.textContent);
      submit.classList.add("is-danger");
      submit.dataset.confirmDelete = change.path;
      submit.textContent = t("files.delete");
      form.append(msg, cancel, submit);
    } else {
      input = doc.createElement("input");
      input.className = "rsi-input";
      input.required = true;
      input.value = "path" in change ? change.path : change.parent ? change.parent + "/" : "";
      input.placeholder = t(change.kind === "rename" ? "files.renamePrompt" : "files.namePrompt");
      input.setAttribute("aria-label", input.placeholder);
      submit.textContent = t(change.kind === "rename" ? "files.rename"
        : change.kind === "file" ? "files.newFile" : "files.newFolder");
      form.append(input, submit, cancel);
    }
    function close() {
      if (inlinePrompt?.form !== form) return;
      const restore = form.contains(doc.activeElement);
      inlinePrompt = undefined;
      form.remove();
      if (restore) {
        if (opener instanceof HTMLElement) opener.focus();
        if (doc.activeElement === doc.body) focusSelection();
      }
    }
    inlinePrompt = {form, close};
    cancel.addEventListener("click", close);
    form.onsubmit = async event => {
      event.preventDefault();
      if (inlinePrompt?.form !== form || submit.hasAttribute("aria-disabled")) return;
      const blocked = mutationBlock();
      if (blocked) {
        showActionStatus(t(blocked));
        return;
      }
      if (input) input.readOnly = true;
      submit.setAttribute("aria-disabled", "true");
      showActionStatus("");
      const path = change.kind === "delete" ? change.path : input!.value;
      const affected = new Set([parentDirOf(path)]);
      let unknown = false;
      try {
        switch (change.kind) {
          case "delete":
            await files.deleteEntry(path, change.entry.kind === "directory");
            break;
          case "rename":
            affected.add(parentDirOf(change.path));
            await files.renameEntry(change.path, path);
            break;
          default:
            affected.add(change.parent);
            await files.createEntry(path, change.kind, {createParents: true});
        }
      } catch (error) {
        unknown = error instanceof MuxCallError && error.kind === "outcome_unknown";
        if (inlinePrompt?.form === form) {
          if (unknown) showActionStatus(t("files.unconfirmed"));
          else {
            if (input) input.readOnly = false;
            submit.removeAttribute("aria-disabled");
            showActionStatus(`${t("files.actionFailed")} ${error instanceof Error ? error.message : String(error)}`);
          }
        }
        if (!unknown) return;
      }
      if (lifetime.signal.aborted) return;
      if ("entry" in change) {
        viewerPool.delete(change.entry.path);
        if (!unknown && inlinePrompt?.form === form && selected?.path === change.entry.path) closePreviewPane();
      }
      close();
      await refreshDirectories(affected, unknown);
    };
    navTop.after(form);
    (input ?? cancel).focus();
    input?.select();
  }

  function releaseReader() {
    readTask?.abort();
    readTask = undefined;
    if (selected) {
      viewerPool.delete(selected.path);
      stopPreviewWatch(selected.path);
    }
    if (viewerFrame && !viewerFrame.ready) teardownFrame();
    resetActivePreview();
  }

  function closePreviewPane() {
    documentView?.dispose();
    documentView = undefined;
    releaseReader();
    viewer.hidden = true;
    toolbar.hidden = true;
    showNavigator(true);
    selected?.button?.removeAttribute("aria-current");
    focusSelection();
    selected = undefined;
    openInApp.refresh();
    showActionStatus("");
  }

  async function fileBytes(path: string, image = false, signal = lifetime.signal) {
    const cached = viewerPool.get(path);
    if (cached?.bytes && (!image || cached.mime.startsWith("image/"))) return {mime: cached.mime, bytes: cached.bytes};
    return files.readDisplay(path, image ? "image" : "body", signal);
  }

  async function download(entry: TreeEntry) {
    if (desktopBridge) return desktopBridge.saveFile(entry.name, "download", fileSource(entry));
    const link = doc.createElement("a");
    link.href = fileUrl(entry);
    link.download = entry.name;
    doc.body.append(link);
    link.click();
    link.remove();
  }

  async function transfer(task: Promise<unknown>, copy = false) {
    showActionStatus("");
    pendingTransfer = task;
    try {
      await task;
      if (pendingTransfer === task) showActionStatus(copy ? t("files.copyImageDone") : "");
    } catch {
      if (pendingTransfer === task) showActionStatus(t(copy ? "files.copyImageFailed" : "files.saveFailed"));
    }
  }

  function buildActionsForEntry(entry: TreeEntry): ContextAction[] {
    const items: ContextAction[] = [];
    const blocked = Boolean(mutationBlock());

    if (entry.kind === "file") {
      items.push({
        id: "download",
        label: t("files.download"),
        onSelect: () => transfer(download(entry)),
      });
      const pick = saveFilePicker(doc);
      if (desktopBridge || pick) {
        const save = async () => {
          if (desktopBridge) return desktopBridge.saveFile(entry.name, "save_as", fileSource(entry));
          const handle = await pick!({suggestedName: entry.name});
          if (!handle || lifetime.signal.aborted) return;
          await saveFile(handle, fileUrl(entry), lifetime.signal);
        };
        items.push({
          id: "save-as",
          label: t("files.saveAs"),
          onSelect: () => transfer(save()),
        });
      }
      if (/\.(?:png|jpe?g|gif|webp|bmp|ico)$/i.test(entry.name)
        && typeof ClipboardItem !== "undefined" && typeof navigator.clipboard?.write === "function") {
        items.push({
          id: "copy-image",
          label: t("files.copyImage"),
          onSelect: () => transfer(copyImage(
            fileBytes(entry.path, true).then(({bytes, mime}) => fileBlob(bytes, mime)),
            lifetime.signal,
          ), true),
        });
      }
    }

    const path = workspacePathText(entry.path);
    if (path !== null) {
      const parent = entry.kind === "directory" ? path : parentDirOf(path);
      const create = (["file", "directory"] as const).map(kind => ({
        id: kind === "file" ? "new-file" : "new-folder",
        label: t(kind === "file" ? "files.newFile" : "files.newFolder"),
        disabled: blocked,
        onSelect: () => promptChange({kind, parent}),
      }));
      if (entry.kind === "file") items.push({id:"new",label:t("files.newHere"),disabled:blocked,children:create});
      else items.push(...create);
      items.push({
        id: "rename",
        label: t("files.rename"),
        disabled: blocked,
        onSelect: () => promptChange({kind: "rename", path, entry}),
      });
      items.push({
        id: "delete",
        label: t("files.delete"),
        disabled: blocked,
        danger: true,
        onSelect: () => promptChange({kind: "delete", path, entry}),
      });
    }
    return items;
  }

  previewActionsBtn.addEventListener("click", () => {
    if (!selected) return;
    const entry: TreeEntry = {
      name: selected.name,
      path: selected.path,
      kind: "file",
    };
    contextMenu.open(previewActionsBtn, buildActionsForEntry(entry));
  }, listeners);

  toggle.addEventListener("click", () => {
    showNavigator(Boolean(tree.hidden));
    if (!tree.hidden) focusSelection();
  }, listeners);
  tree.addEventListener("keydown", event => {
    if (event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
    if (isMenuKey(event)) return openRowMenu(event);
    if (event.key !== "Escape") return;
    if (inlinePrompt) {
      event.preventDefault();
      inlinePrompt.close();
      return;
    }
    if (search.value) {
      event.preventDefault();
      search.value = "";
      queryFiles(event);
      search.focus();
      return;
    }
    if (!selected) return;
    event.preventDefault();
    showNavigator(false);
    toggle.focus();
  }, listeners);
  back.addEventListener("click", selectFile ? () => selectFile() : closePreviewPane, listeners);

  async function loadParser(kind: "xls", signal: AbortSignal) {
    const response = await fetch(`assets/preview-${kind}.js`, { signal });
    if (!response.ok) throw new Error(t("files.parserUnavailable"));
    const blob = await response.blob();
    workerBlobs[kind] = blob;
    return blob;
  }

  async function readPreview({path, name}: WorkspaceFileSelection,
    {format, image, kind:viewerKind}: Pick<ReturnType<typeof classifyDocument>, "format" | "image" | "kind">,
    signal: AbortSignal): Promise<CachedPreview> {
    const opening = observePreview(path);
    if (opening) {
      const stop = () => stopPreviewWatch(path);
      signal.addEventListener("abort", stop, {once:true});
      void opening.ready.then(() => signal.removeEventListener("abort", stop));
    }
    const file = files.readDisplay(path, format ? "body" : image ? "image" : "document", signal, opening);
    const kind = format === "xls" ? "xls" : undefined;
    let parser = kind && workerBlobs[kind];
    let reply;
    if (kind && !parser) [reply, parser] = await Promise.all([file, loadParser(kind, signal)]);
    else reply = await file;
    signal.throwIfAborted();
    const packed = viewerKind === "markdown" || viewerKind === "html"
      ? await packDocument(doc,viewerKind,path,reply.bytes,(key,isImage)=>fileBytes(key,isImage,signal),signal)
      : undefined;
    signal.throwIfAborted();
    const canCache = !packed?.assets && !reply.changing && Boolean(
      reply.bytes && reply.bytes.byteLength <= MAX_CACHED_PREVIEW_BYTES && previewWatches.has(path),
    );
    const entry: CachedPreview = {name, path, ...reply, format, parser, ...packed};
    if (canCache) {
      viewerPool.set(path, entry);
    }
    return entry;
  }

  const rowEntries = new WeakMap<Element, TreeEntry>();

  tree.addEventListener("click", event => {
    const button = event.target instanceof Element ? event.target.closest("button") : null;
    const row = button?.parentElement;
    if (!button || !row) return;
    const entry = rowEntries.get(row);
    if (!entry) return;
    if (button === row.lastElementChild) {
      event.preventDefault();
      event.stopPropagation();
      contextMenu.open(button, buildActionsForEntry(entry));
    } else if (entry.kind === "directory") {
      const item = row.parentElement!;
      if (matches.contains(item)) {
        const children = item.querySelector("ul")!;
        children.hidden = !children.hidden;
        button.setAttribute("aria-expanded",String(!children.hidden));
        button.firstElementChild!.replaceWith(icon(doc,children.hidden ? "folder" : "folder-open"));
        return;
      }
      const expanded = directories.get(item);
      button.setAttribute("aria-expanded", String(!expanded));
      button.firstElementChild!.replaceWith(icon(doc, expanded ? "folder" : "folder-open"));
      if (expanded) expanded.dispose();
      else directory(item, entry.path);
    } else {
      if (selectFile) selectFile({path:entry.path, name:entry.name});
      else void open({path:entry.path, name:entry.name, button});
    }
  }, listeners);

  tree.addEventListener("dragstart", event => {
    const file = event.target;
    if (desktopBridge && file instanceof HTMLElement && file.classList.contains("rsi-file-native-drag")) {
      event.preventDefault();
      const entry = rowEntries.get(file.closest(".rsi-file-row")!)!;
      void transfer(desktopBridge.dragFile(entry.name, fileSource(entry)));
      return;
    }
    if (!(file instanceof HTMLButtonElement) || !event.dataTransfer) return;
    const entry = rowEntries.get(file.parentElement!);
    if (!entry) return;
    const cached = viewerPool.get(entry.path);
    transfers.beginDrag(file, event.dataTransfer, {
      sessionId: target,
      path: workspacePathText(entry.path) ?? "path_hex:" + entry.path,
      name: entry.name,
      mime: cached?.mime,
      bytes: cached?.bytes,
    });
  }, listeners);

  function openRowMenu(event: MouseEvent | KeyboardEvent) {
    const row = event.target instanceof Element ? event.target.closest(".rsi-file-row") : null;
    if (!row) return;
    event.preventDefault();
    contextMenu.open(row.lastElementChild as HTMLButtonElement, buildActionsForEntry(rowEntries.get(row)!),
      event instanceof MouseEvent ? event : undefined);
  }
  tree.addEventListener("contextmenu", openRowMenu, listeners);

  function displayInlinePreview(view: {host: HTMLDivElement; renderer: InlinePreviewRenderer}, entry: CachedPreview) {
    if (viewerFrame && !viewerFrame.frame.hidden) {
      viewerFrame.frame.hidden = true;
      viewerFrame.frame.contentWindow?.postMessage({ type: "reset" }, "*");
    }
    const {host, renderer} = view;
    const {bytes, name, path, mime, format} = entry;
    host.title = name;
    if (host.dataset.previewName) delete host.dataset.previewName;
    viewer.hidden = false;
    host.hidden = false;
    renderer.render({
      name,
      mime,
      format,
      bytes,
      assets: entry.assets,
      markdown: entry.markdown,
      renderPatch,
      line: selectedLine,
      theme: doc.documentElement.dataset.theme,
      locale: localeStore.getSnapshot(),
    });
    host.dataset.previewName = name;
    displayed = path;
    openInApp.refresh();
    previewStatus.hidden = !entry.changing;
    if (entry.changing) previewStatus.textContent = t("files.changing");
  }

  function displayPreview(view: NonNullable<typeof viewerFrame>, entry: CachedPreview) {
    if (inlineView && !inlineView.host.hidden) {
      inlineView.host.hidden = true;
      delete inlineView.host.dataset.previewName;
      inlineView.renderer.reset();
    }
    const {frame} = view;
    const {bytes, name, path, mime, format, parser} = entry;
    const transfer = bytes && bytes.byteLength >= 128 * 1024 && bytes.byteLength === bytes.buffer.byteLength;
    const payload = {
      name, mime, format, parser, bytes, assets:entry.assets, line:selectedLine,
      pathKey: !bytes || (transfer && viewerPool.has(path)) ? path : undefined,
      theme: doc.documentElement.dataset.theme,
      locale: localeStore.getSnapshot(),
    };
    frame.title = name;
    viewer.hidden = false;
    frame.hidden = false;
    if (transfer) {
      frame.contentWindow!.postMessage(payload, "*", [bytes.buffer]);
      entry.bytes = undefined;
    } else {
      frame.contentWindow!.postMessage(payload, "*");
    }
    displayed = path;
    openInApp.refresh();
    previewStatus.hidden = !entry.changing;
    if (entry.changing) previewStatus.textContent = t("files.changing");
  }

  async function open(file: WorkspaceFileSelection & {button?: HTMLButtonElement}, forceReload = false) {
    const {path, name} = file;
    if (!viewer.parentNode) layout.prepend(viewer);
    if (!forceReload) selectedLine = file.line;
    const opener = doc.activeElement;
    const needsReveal = !selected || viewer.hidden || !tree.hidden;
    let revealed = false;
    const revealLayout = () => {
      if (revealed) return;
      revealed = true;
      if (needsReveal) {
        const active = doc.activeElement;
        const shouldFocusToggle =
          !active || active === doc.body || active === opener || active === file.button;
        showNavigator(false);
        toolbar.hidden = false;
        if (shouldFocusToggle) toggle.focus({preventScroll:true});
      }
    };

    if (!file.button && selected?.path === path) file = selected;
    if (selected?.path === path && !forceReload && (documentView?.covered || readTask || (displayed === path && previewWatches.has(path)))) {
      if (selected?.button !== file.button) {
        selected?.button?.removeAttribute("aria-current");
        file.button?.setAttribute("aria-current", "true");
      }
      selected.button = file.button;
      if (selectedLine && displayed === path && !readTask) {
        if (inlineView && !inlineView.host.hidden) inlineView.renderer.revealLine(selectedLine);
        else viewerFrame?.frame.contentWindow?.postMessage({type:"line",line:selectedLine},"*");
      }
      revealLayout();
      return;
    }
    const previous = selected;
    selected = file;
    readTask?.abort();
    const spec = classifyDocument(name);
    if (previous?.button !== file.button) {
      previous?.button?.removeAttribute("aria-current");
      file.button?.setAttribute("aria-current","true");
    }
    if (previous && previous.path !== path) {
      documentView?.dispose();
      documentView = undefined;
      if (!viewerPool.has(previous.path)) stopPreviewWatch(previous.path);
    }
    const controls = documentView ??= mountDocument(handles,file,toolbar,previewStatus,viewer,
      () => void open(selected!,true),
      () => { showNavigator(true); focusSelection(); }, () => toggle.focus({preventScroll:true}));
    controls.clearFailure();
    if (openInApp.element.parentNode !== toolbar) toolbar.insertBefore(openInApp.element,toggle);
    openInApp.element.dataset.size = "compact";
    openInApp.refresh();
    heading.textContent = name;
    heading.title = name;
    if (controls.covered) {
      releaseReader();
      controls.ready();
      viewer.hidden = false;
      revealLayout();
      return;
    }
    const useFrame = needsIframeIsolation(spec);
    const view = useFrame ? ensureFrame() : undefined;
    if (forceReload) viewerPool.delete(path);
    const cached = viewerPool.get(path);
    const readyNow = useFrame ? Boolean(cached && view!.ready) : Boolean(cached && inlineView);
    const task = readyNow ? undefined : createBoundedPreviewTask(async signal => {
      if (useFrame) {
        const entry = cached ?? await readPreview(file, spec, signal);
        if (!view!.ready) await waitForViewer(view!.frame, signal);
        return {entry, inline: undefined};
      }
      const [entry, inline] = await Promise.all([
        cached ?? readPreview(file, spec, signal),
        ensureInlineView(),
      ]);
      signal.throwIfAborted();
      return {entry, inline};
    }, lifetime.signal) as unknown as BoundedPreviewTask<CachedPreview>;
    readTask = task;
    if (!readyNow && (useFrame ? view!.ready : Boolean(inlineView))) {
      revealLayout();
      previewStatus.hidden = true;
      viewer.hidden = false;
      if (useFrame) {
        if (inlineView && !inlineView.host.hidden) {
          inlineView.host.hidden = true;
          delete inlineView.host.dataset.previewName;
          inlineView.renderer.reset();
        }
        view!.frame.hidden = false;
      } else {
        if (viewerFrame && !viewerFrame.frame.hidden) {
          viewerFrame.frame.hidden = true;
          viewerFrame.frame.contentWindow?.postMessage({ type: "reset" }, "*");
        }
        delete inlineView!.host.dataset.previewName;
        inlineView!.host.hidden = false;
      }
    }

    const current = () => readTask === task && selected === file && !lifetime.signal.aborted;
    const showStatus = (text: string) => {
      revealLayout();
      resetActivePreview();
      viewer.hidden = false;
      previewStatus.textContent = text;
      previewStatus.hidden = false;
    };
    const loading = task && setTimeout(() => {
      if (current()) showStatus(t("files.loading"));
    }, 80);
    try {
      const resolved = task
        ? await (task.promise as unknown as Promise<{entry: CachedPreview; inline?: {host: HTMLDivElement; renderer: InlinePreviewRenderer}}>)
        : {entry: cached!, inline: inlineView};
      if (!current()) return;
      revealLayout();
      if (useFrame) displayPreview(view!, resolved.entry);
      else displayInlinePreview(resolved.inline ?? inlineView!, resolved.entry);
      controls.ready();
    } catch (error) {
      if (current()) {
        task?.abort();
        if (view && !view.ready) teardownFrame();
        showStatus(error instanceof DOMException && error.name === "TimeoutError"
          ? t("files.previewTimeout")
          : `${t("files.previewFailed")} ${error instanceof Error ? error.message : error}`);
        const retry = button(t("files.retry"));
        retry.className = "rsi-btn";
        const retryOpen = () => {
          if (selected !== file) return;
          toggle.focus();
          void open(file);
        };
        retry.onclick = retryOpen;
        openInApp.element.dataset.size = "large";
        previewStatus.append(" ", retry, " ", openInApp.element);
        controls.failed(retryOpen);
      }
    } finally {
      clearTimeout(loading);
      if (readTask === task) readTask = undefined;
    }
  }

  function searchRows(list:HTMLElement,level:SearchLevel,query:string) {
    for (const entry of level.values()) {
      const item = createEntryRow(entry,query,entry.display);
      if (entry.children) {
        const children = doc.createElement("ul");
        children.className = "rsi-file-list";
        searchRows(children,entry.children,query);
        item.append(children);
      }
      list.append(item);
    }
  }

  function createEntryRow(entry: TreeEntry,query?:string,display=entry.name) {
    const {name, path, kind} = entry;
    const item = doc.createElement("li");
    const row = doc.createElement("div");
    row.className = "rsi-file-row";
    rowEntries.set(row, entry);
    const main = button("");
    main.title = display;
    main.value = path;
    if (kind === "directory") {
      main.classList.add("rsi-file-dir-summary");
      main.setAttribute("aria-expanded", String(!!query));
      main.append(icon(doc,query ? "folder-open" : "folder"));
    } else {
      main.classList.add("rsi-file-entry-btn");
      main.draggable = true;
      if (selected?.path === path) {
        selected.button = main;
        main.setAttribute("aria-current", "true");
      }
      const glyph = createFileTypeIcon(doc, {path: name, size: 16});
      if (desktopBridge) {
        const drag = doc.createElement("span");
        drag.className = "rsi-file-native-drag";
        drag.title = t("files.dragOut");
        drag.draggable = true;
        drag.append(glyph);
        main.append(drag);
      } else main.append(glyph);
    }
    const label = doc.createElement("span");
    if (query) {
      main.setAttribute("aria-label",display);
      let start = 0;
      for (const [from,to] of matchSpans(name,query)) {
        const mark = doc.createElement("mark");
        mark.textContent = name.slice(from,to);
        label.append(name.slice(start,from),mark);
        start = to;
      }
      label.append(name.slice(start));
    } else label.textContent = name;
    main.append(label);
    const trigger = button("⋯");
    trigger.classList.add("rsi-file-row-menu");
    trigger.title = t("files.actions");
    trigger.setAttribute("aria-haspopup", "menu");
    trigger.setAttribute("aria-label", `${t("files.actions")}: ${name}`);
    row.append(main, trigger);
    item.append(row);
    return item;
  }

  function releaseRow(item: Element) {
    if (contextMenu.opener && item.contains(contextMenu.opener)) contextMenu.close();
    directories.get(item)?.dispose();
  }

  function directory(container: HTMLElement, path: string) {
    const list = doc.createElement("ul");
    list.className = "rsi-file-list";
    const status = doc.createElement("p");
    status.setAttribute("role", "status");
    const more = button(t("files.more"));
    more.hidden = true;
    container.append(list, status, more);
    const binding = new AbortController();
    const {signal} = binding;
    let previousCount = 0;
    const dirList = createVirtualList<TreeEntry, "tree">({
      doc,
      scrollPort: tree,
      host: list,
      spacerTag: "li",
      getKey: entry => entry.path,
      estimateHeight: () => 32,
      getGap: () => 4,
      threshold: 160,
      overscanPx: 400,
      getFocusTarget: el => el.querySelector("button"),
      renderItem: (entry, existing) => {
        if (existing && rowEntries.get(existing.firstElementChild!)!.kind === entry.kind) {
          if (entry.kind === "file") {
            const btn = existing.querySelector("button")!;
            if (selected?.path === entry.path) btn.setAttribute("aria-current", "true");
            else btn.removeAttribute("aria-current");
          }
          return existing;
        }
        return createEntryRow(entry);
      },
      onUnmountItem: (_, row) => releaseRow(row),
    });
    let listing = sharedListings.get(path);
    if (!listing) {
      const watchPath = controller.localSessionWorkspace ? workspacePathText(path) : null;
      listing = createDirectoryListing(mux,target,path,watchPath,files);
      sharedListings.set(path,listing);
    }
    const unsubscribe = listing.subscribe(({entries,loading,error,more:hasMore,truncated}) => {
      if (loading) {
        more.setAttribute("aria-disabled","true");
        if (!entries.length) status.textContent = t("files.loading");
        return;
      }
      more.removeAttribute("aria-disabled");
      more.hidden = !error && !hasMore;
      more.textContent = t(error ? "files.retry" : "files.more");
      status.textContent = error ?? (truncated ? t("files.truncated") : entries.length ? "" : t("files.empty"));
      if (!error) {
        dirList.update(entries, "tree");
        if (revealSelection && selected && !tree.hidden && doc.activeElement === search) {
          const key = selected.path;
          const index = entries.findIndex(entry => entry.path === key ||
            (entry.kind === "directory" && key.startsWith(entry.path+"2f")));
          if (index >= 0) {
            dirList.scrollToIndex(index,false);
            const target = list.querySelector<HTMLButtonElement>('button[value="'+CSS.escape(entries[index]!.path)+'"]');
            if (target?.classList.contains("rsi-file-dir-summary")) {
              if (target.getAttribute("aria-expanded") !== "true") target.click();
            } else {
              target?.focus();
              revealSelection = false;
            }
          }
        }
        if (doc.activeElement === more) {
          if (entries.length > 0) dirList.scrollToIndex(Math.min(previousCount, entries.length - 1), true);
          else (container.querySelector<HTMLButtonElement>(".rsi-file-dir-summary") ?? closeInspector).focus();
        }
        previousCount = entries.length;
      }
    });
    directories.set(container, {
      path,
      refresh:listing.refresh,
      observe:listing.observe,
      dispose() {
        directories.delete(container);
        binding.abort();
        if (unsubscribe()) sharedListings.delete(path);
        dirList.dispose();
        list.remove();
        status.remove();
        more.remove();
      },
    });
    more.addEventListener("click",listing.next,{signal});
  }

  async function refreshDirectories(paths: ReadonlySet<string>, force = false) {
    const tasks: Promise<void>[] = [];
    for (const dirPath of paths) {
      const key = workspacePathHex(dirPath);
      for (const dir of directories.values()) {
        if (dir.path === key) tasks.push(dir.refresh(force));
      }
    }
    await Promise.all(tasks);
  }

  const reveal = button("");
  reveal.append(icon(doc, "folder-open"));
  reveal.setAttribute("aria-label", t("files.revealWorkspace"));
  navTop.append(reveal);
  function syncReveal() {
    const path = controller.localSessionWorkspace;
    const {apps, busy} = launcher.state.getSnapshot();
    reveal.hidden = !path || !apps.some(app => app.category === "file_manager");
    if (reveal.hidden) return;
    reveal.title = t("files.revealWorkspace") + "\n" + path;
    if (busy) reveal.setAttribute("aria-disabled", "true");
    else reveal.removeAttribute("aria-disabled");
  }
  const stopReveal = launcher.state.subscribe(syncReveal);
  reveal.addEventListener("click", async () => {
    const path = controller.localSessionWorkspace;
    if (!path || launcher.state.getSnapshot().busy) return;
    showActionStatus("");
    const message = await launcher.launch(path);
    if (message && !lifetime.signal.aborted) showActionStatus(t(message));
  }, listeners);

  const stopPermission = permission.subscribe(syncCreationActions);
  syncFiles();
  if (initialFile) {
    showNavigator(false);
    void open(initialFile);
  } else {
    showNavigator(true);
  }

  let pendingSearch: ReturnType<typeof setTimeout> | undefined;
  let lookup: AbortController | undefined;
  function queryFiles(event?: Event) {
    clearTimeout(pendingSearch);
    lookup?.abort();
    const query = search.value.trim().replaceAll("\\","/");
    browse.hidden = Boolean(query);
    for (const item of matches.children) releaseRow(item);
    matches.replaceChildren();
    searchStatus.textContent = "";
    if (!query) {
      if (selected && !browse.contains(selected.button ?? null)) {
        const row = browse.querySelector<HTMLButtonElement>(`button[value="${CSS.escape(selected.path)}"]`);
        if (row) {
          selected.button = row;
          row.setAttribute("aria-current", "true");
        }
      }
      return;
    }
    if (event instanceof InputEvent && event.isComposing) return;
    pendingSearch = setTimeout(async () => {
      const request = new AbortController();
      lookup = request;
      searchStatus.textContent = t("files.loading");
      try {
        const { body } = await completeWorkspacePaths(mux, target, query, request.signal,settings.options());
        if (request.signal.aborted) return;
        searchRows(matches,buildSearchTree(body.items),query);
        searchStatus.textContent = body.incomplete ? t("files.truncated") : body.items.length ? "" : t("files.noMatches");
      } catch (error) {
        if (!request.signal.aborted) searchStatus.textContent = error instanceof Error ? error.message : String(error);
      }
    }, 150);
  }
  search.addEventListener("input", queryFiles, listeners);
  search.addEventListener("compositionend", queryFiles, listeners);

  function syncFiles() {
    syncCreationActions();
    if (!controller.store.getSnapshot().connected) return;
    syncReveal();
    openInApp.refresh();
    if (!controller.localSessionWorkspace) return;
    void launcher.load();
    for (const dir of directories.values()) dir.observe();
    if (selected && !documentView?.covered && !previewWatches.has(selected.path)) void open(selected, true);
  }

  return {
    syncFiles,
    openFile(file:WorkspaceFileSelection) {
      const item = (browse.hidden ? matches : browse).querySelector<HTMLButtonElement>(`button[value="${CSS.escape(file.path)}"]`);
      return open(item ? {...file, button:item} : file);
    },
    closePreview:closePreviewPane,
    focusFiles(path?:string) {
      showNavigator(true);
      const target = path && tree.querySelector<HTMLButtonElement>('button[value="'+CSS.escape(path)+'"]');
      if (target) target.focus();
      else search.focus();
    },
    dispose() {
      clearTimeout(pendingSearch);
      lookup?.abort();
      contextMenu.dispose();
      inlinePrompt = undefined;
      pendingTransfer = undefined;
      transfers.cancel();
      actions?.dispose();
      documentView?.dispose();
      resizer?.dispose();
      stopNavigator();
      stopTree();
      stopToggle();
      stopPermission();
      stopReveal();
      openInApp.dispose();
      lifetime.abort();
      teardownInlineView();
      teardownFrame();
      viewerPool.clear();
      for (const watch of previewWatches.values()) watch.stop();
      previewWatches.clear();
      for (const dir of directories.values()) dir.dispose();
    },
  };
}
