import { documentKey, type DocumentBuffer } from "../models/document-editor.ts";
import { allowClose, editorNotice, mountCodeEditor } from "../features/files/code-editor.ts";
import { createBoundedPreviewTask, type WorkspaceFileSelection } from "../kernel/dockkit.ts";
import { buildSearchTree, matchSpans, type SearchLevel } from "../features/files/file-search.ts";
import { searchSettings } from "../features/files/search-settings.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import { FONT_FAMILIES, FONT_SIZES } from "../kernel/theme.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";
import { mountDocument, packDocument } from "./document-preview.ts";
import { MuxCallError } from "../kernel/mux-client.ts";
import { createContextMenu, isMenuKey, type ContextAction } from "../primitives/context-menu.ts";
import { copyButton, type CopyText } from "../primitives/copy-button.ts";
import { createFileTypeIcon } from "../primitives/file-type-icon.ts";
import { icon, type WorkbenchIcon } from "../primitives/icon.ts";
import { focusFromFrame } from "../primitives/input-modality.ts";
import { createPanelDrag, createWidthDivider } from "../primitives/inspector-divider.ts";
import { createVirtualList } from "../primitives/virtual-list.ts";
import {
  copyImage,
  fileBlob,
  saveFile,
  saveFilePicker,
} from "../features/files/file-actions.ts";
import { workspacePathHex, workspacePathText } from "../features/files/file-path.ts";
import type { FileTransferManager } from "../features/files/file-drag.ts";
import { layoutSession, loadLegacyParser, retainFileNavigator } from "../models/preview-layout.ts";
import type { SessionObservations } from "../models/session-observations.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import { createDirectoryListing, type DirectoryState, type TreeEntry } from "../models/directory-listing.ts";
import { completeWorkspacePaths, sessionFileUrl, workspaceFiles, type PreviewRead } from "../models/workspace-files.ts";
import type { LocalLauncher } from "../features/open-in-app/open-in-app.ts";
import { renderPatch } from "./review-lines.ts";

interface Preview {
  reply: PreviewRead;
  parser?: Blob;
  signal: AbortSignal;
}

function parentDirOf(relPath: string): string {
  const idx = relPath.lastIndexOf("/");
  return idx >= 0 ? relPath.slice(0, idx) : "";
}

type SourcePosition = {anchorLine?:number; top:number; left:number; wrapped:boolean; focused:boolean};

interface InlinePreviewRenderer {
  readonly findSource?: () => void;
  render(payload: Record<string, unknown>): Blob | undefined;
  sourcePosition(): SourcePosition | undefined;
  reset(): void;
  revealLine(line: number): void;
  dispose(): void;
}

let nextNavigator = 0;

export function mountWorkspaceFiles(
  content: HTMLElement,
  closeInspector: HTMLButtonElement,
  controller: WorkbenchController,
  {target, permission, directories:sharedListings}: SessionObservations,
  transfers: FileTransferManager,
  launcher: LocalLauncher,
  copyText: CopyText,
  slots: SlotRegistry,
  handles: InstalledWorkbenchComposition["handles"],
  initialFile: WorkspaceFileSelection | undefined,
  selectFile: (file?:WorkspaceFileSelection) => void,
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
  const navigatorLabel = t("files.navigator");
  tree.setAttribute("aria-label", navigatorLabel);
  tree.hidden = true;

  const actionStatus = doc.createElement("p");
  actionStatus.className = "rsi-file-action-status";
  actionStatus.setAttribute("role", "status");
  actionStatus.hidden = true;

  const preview = doc.createElement("section");
  preview.className = "rsi-file-preview";
  content.append(preview);

  const layout = doc.createElement("div");
  layout.className = "rsi-file-layout";
  layout.append(tree);
  preview.append(actionStatus, layout);

  type FileSelection = WorkspaceFileSelection & {button?: HTMLButtonElement; toggle: HTMLButtonElement};
  const selected: FileSelection | undefined = initialFile && {...initialFile, toggle:button(navigatorLabel,"folder")};
  let documentView: ReturnType<typeof mountDocument> | undefined;
  type Reader = {abort():void; state:"reading" | "displayed" | "missing"; pending?:Preview};
  let reader: Reader | undefined;
  let previewWatch: ReturnType<typeof files.observeEntry> | undefined;
  let retained: PreviewRead | Blob | undefined;
  type Frame = {frame: HTMLIFrameElement; pending?: Promise<void>; receive(event: MessageEvent): void};
  let viewerFrame: Frame | undefined;
  let inlineView: {host: HTMLDivElement; renderer: InlinePreviewRenderer; suspended?:SourcePosition} | undefined;

  function stopPreviewWatch() {
    previewWatch?.stop();
    previewWatch = retained = undefined;
  }

  function invalidatePreview() {
    if (content.closest("[hidden]")) releaseReader();
    else void open(true);
  }

  function observePreview(signal: AbortSignal) {
    if (previewWatch || !selected?.textPath || !controller.localSessionWorkspace || !mux.connected) return;
    const watch = files.observeEntry(selected.textPath, invalidatePreview, () => {
      previewWatch = retained = undefined;
      if (reader?.pending) releaseReader();
    });
    if (!watch.active) return;
    previewWatch = watch;
    signal.addEventListener("abort", stopPreviewWatch, {once:true});
    void watch.ready.then(version => {
      signal.removeEventListener("abort", stopPreviewWatch);
      if (version && previewWatch === watch && reader?.state === "missing") invalidatePreview();
    });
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
    const view: Frame = {frame, receive};
    // Browsers fire load even if the renderer returned an error document.
    let ready: () => void;
    view.pending = new Promise(resolve => { ready = resolve; });
    function receive(event: MessageEvent) {
      if (event.origin !== "null" || event.source !== frame.contentWindow) return;
      if (view.pending) {
        if (event.data !== "rsi.preview.ready") return;
        view.pending = undefined;
        ready();
      } else {
        if (event.data?.type !== "rsi.preview.reset") return;
        const active = doc.activeElement;
        if (event.data.focused && frame.hidden && !active?.matches(":focus")) {
          focusFromFrame(active === toggle ? previewActionsBtn : toggle);
        }
      }
      doc.defaultView!.removeEventListener("message", receive);
    }
    doc.defaultView!.addEventListener("message", receive);
    frame.src = "/preview-local.html";
    viewer.append(frame);
    viewerFrame = view;
    return view;
  }

  function createInlineView(create: (host: HTMLDivElement,
    options: {icon: typeof icon; sourceCopy(text: string): HTMLButtonElement}) => InlinePreviewRenderer) {
    const host = doc.createElement("div");
    host.className = "rsi-inline-preview";
    host.hidden = true;
    const renderer = create(host, {icon, sourceCopy:text => copyButton(doc, "source", () => text, copyText)});
    viewer.append(host);
    inlineView = {host, renderer};
  }

  function teardownInlineView() {
    if (!inlineView) return;
    inlineView.renderer.dispose();
    inlineView.host.remove();
    inlineView = undefined;
  }

  function teardownFrame() {
    if (viewerFrame) doc.defaultView!.removeEventListener("message", viewerFrame.receive);
    viewerFrame?.frame.remove();
    viewerFrame = undefined;
  }

  function resetActivePreview() {
    previewStatus.hidden = true;
    if (inlineView && !inlineView.host.hidden) {
      inlineView.suspended ??= inlineView.renderer.sourcePosition();
      inlineView.host.hidden = true;
      delete inlineView.host.dataset.previewName;
      inlineView.renderer.reset();
    }
    if (viewerFrame && !viewerFrame.frame.hidden) {
      const {frame, receive} = viewerFrame;
      const active = doc.activeElement;
      // WebKit can report the preceding parent control as active while the frame holds focus.
      const checkFocus = active !== frame && !active?.matches(":focus") && doc.hasFocus();
      if (active === frame) focusFromFrame(toggle);
      else if (checkFocus) doc.defaultView!.addEventListener("message", receive);
      frame.hidden = true;
      frame.contentWindow?.postMessage({ type: "reset", checkFocus }, "*");
    }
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

  function place(append: (host: HTMLElement) => void) {
    return (valid: () => boolean) => ({
      label:navigatorLabel,
      placeContent(host: HTMLElement) { if (valid()) append(host); },
    });
  }

  type FileChange =
    | {kind: "file" | "directory"; parent: string}
    | {kind: "rename" | "delete"; path: string; entry: TreeEntry};

  let navigatorBody: ReturnType<typeof mountNavigator> | undefined;
  function showNavigator() {
    navigatorBody ??= mountNavigator();
    if (tree.hidden) navigatorBody.show(true);
    return navigatorBody;
  }
  function hideNavigator() {
    if (!tree.hidden) navigatorBody?.show(false);
  }

  function focusFiles(path?:string) {
    showNavigator().focusFiles(path);
  }

  function syncNavigator() {
    if (!tree.hidden) navigatorBody?.reconnect();
  }

  function disposeNavigator() {
    contextMenu.dispose();
    pendingTransfer = undefined;
    transfers.cancel();
    navigatorBody?.dispose();
    lifetime.abort();
  }

  if (!selected) {
    showNavigator();
    return {focusFiles, syncFiles:syncNavigator, dispose:disposeNavigator};
  }

  const toolbar = doc.createElement("header");
  const heading = doc.createElement("strong");
  const {textPath, name, toggle} = selected;
  const prefix = textPath?.slice(0, textPath.lastIndexOf("/") + 1);
  heading.title = textPath ?? name;
  const label = doc.createElement("bdi");
  label.dir = "ltr";
  label.textContent = name;
  if (prefix) {
    const path = doc.createElement("span");
    path.dir = "ltr";
    const directory = doc.createElement("span");
    directory.className = "rsi-file-directory";
    directory.textContent = prefix;
    path.append(directory, label);
    heading.append(path);
  } else heading.append(label);
  const workspace = controller.localSessionWorkspace;
  const registry = controller.documents;
  const key = workspace && textPath ? documentKey(workspace,textPath) : undefined;
  let editor:ReturnType<typeof mountCodeEditor> | undefined;
  const currentBuffer = () => key ? registry.get(key) : undefined;
  const edit = button(t("edit.open"));
  edit.dataset.codeViewerEdit = "";
  edit.hidden = true;
  let editable:PreviewRead|undefined;
  function syncEditor() {
    edit.hidden = !!editor || !editable || !permission.getSnapshot() || !!mutationBlock();
    editor?.update();
    if (mux.connected) currentBuffer()?.watch();
  }
  const stopPermission = permission.subscribe(syncEditor);
  function closeWhenReady(done:()=>void) {
    const buffer = currentBuffer();
    if (!buffer) return done();
    void allowClose(doc,registry,[buffer]).then(allowed => {
      if (allowed && !lifetime.signal.aborted) done();
    });
  }
  function enter(buffer:DocumentBuffer) {
    releaseReader();
    teardownInlineView();
    editable = undefined;
    editor = mountCodeEditor(viewer,buffer,() => buffer.target !== target || !!mutationBlock() || !permission.getSnapshot(),() => closeWhenReady(() => {
      editor?.dispose();
      editor = undefined;
      void open(true);
    }));
    syncEditor();
    revealActions();
  }
  edit.onclick = () => {
    if (!textPath || !workspace || !editable?.version || mutationBlock()) return;
    try {
      enter(registry.open(workspace,target,textPath,selected!.path,{bytes:editable.bytes,version:editable.version},files));
    } catch (error) { editorNotice(doc,error); }
  };
  const previewActionsBtn = button(t("files.actions"), "more");
  previewActionsBtn.dataset.fileActionTrigger = "preview";
  previewActionsBtn.setAttribute("aria-haspopup", "menu");
  const back = button(t("files.close"), "close");
  toggle.setAttribute("aria-controls", tree.id);
  toggle.setAttribute("aria-expanded", "false");
  let openInApp: ReturnType<LocalLauncher["button"]> | undefined;
  toolbar.append(heading, edit, toggle, back);
  preview.prepend(toolbar);

  function revealActions(target: HTMLElement | null = toolbar) {
    if (!previewActionsBtn.parentNode) toggle.before(previewActionsBtn);
    if (!textPath) return;
    if (!target) {
      openInApp?.dispose();
      openInApp?.element.remove();
      openInApp = undefined;
      return;
    }
    const {element} = openInApp ??= launcher.button({
      path: textPath,
      name,
      workspace: () => controller.localSessionWorkspace,
      onStatus: showActionStatus,
    });
    if (element.parentNode === target) return;
    if (target === toolbar) {
      element.dataset.size = "compact";
      toggle.before(element);
    } else {
      element.dataset.size = "large";
      target.append(" ", element);
    }
  }

  const viewer = doc.createElement("div");
  viewer.className = "rsi-file-viewer";
  const previewStatus = doc.createElement("p");
  previewStatus.setAttribute("role", "status");
  previewStatus.hidden = true;
  viewer.append(previewStatus);
  layout.prepend(viewer);

  const glyph = toggle.firstChild!;
  const stopToggle = slots.mountFactory("sidebar.files.navigator.toggle", toggle, place(host => host.append(glyph)));

  function releaseReader() {
    reader?.abort();
    reader = undefined;
    stopPreviewWatch();
    teardownFrame();
    resetActivePreview();
  }

  function fileBytes(path: string, image: boolean, signal: AbortSignal) {
    return files.readDisplay(path, image ? "image" : "body", signal);
  }

  function cachedBlob(path: string) {
    if (!retained || selected?.path !== path) return;
    return retained instanceof Blob ? retained : fileBlob(retained.bytes, retained.mime);
  }

  async function imageBlob(path: string) {
    const cached = cachedBlob(path);
    if (cached?.type.startsWith("image/")) return cached;
    const {bytes, mime} = await files.readDisplay(path, "image", lifetime.signal);
    return fileBlob(bytes, mime);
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

  async function transfer(task: Promise<unknown>, success = "", failure = t("files.saveFailed")) {
    showActionStatus("");
    pendingTransfer = task;
    try {
      await task;
      if (pendingTransfer === task) showActionStatus(success);
    } catch {
      if (pendingTransfer === task) showActionStatus(failure);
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
          onSelect: () => transfer(copyImage(imageBlob(entry.path), lifetime.signal),
            t("files.copyImageDone"), t("files.copyImageFailed")),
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
        onSelect: () => showNavigator().promptChange({kind, parent}),
      }));
      if (entry.kind === "file") items.push({id:"new",label:t("files.newHere"),disabled:blocked,children:create});
      else items.push(...create);
      items.push({
        id: "rename",
        label: t("files.rename"),
        disabled: blocked,
        onSelect: () => showNavigator().promptChange({kind: "rename", path, entry}),
      });
      items.push({
        id: "delete",
        label: t("files.delete"),
        disabled: blocked,
        danger: true,
        onSelect: () => showNavigator().promptChange({kind: "delete", path, entry}),
      });
    }
    return items;
  }

  previewActionsBtn.addEventListener("click", () => {
    const entry: TreeEntry = {
      name,
      path: selected.path,
      kind: "file",
    };
    contextMenu.open(previewActionsBtn, buildActionsForEntry(entry));
  }, listeners);

  toggle.addEventListener("click", () => {
    if (tree.hidden) showNavigator().focusSelection();
    else hideNavigator();
  }, listeners);
  back.addEventListener("click", () => closeWhenReady(() => selectFile()), listeners);

  async function readPreview({path}: WorkspaceFileSelection, controls: ReturnType<typeof mountDocument>, signal: AbortSignal): Promise<Preview> {
    const {format, image} = controls;
    const opening = observePreview(signal);
    const file = retained && !(retained instanceof Blob) ? retained
      : files.readDisplay(path, format || (key && controls.kind === "code") ? "body" : image ? "image" : "document", signal, opening);
    const [reply,parser] = format === "xls"
      ? await Promise.all([file,loadLegacyParser(t("files.parserUnavailable"))])
      : [await file];
    signal.throwIfAborted();
    if (previewWatch && !reply.changing && reply.bytes.byteLength <= 16 * 1024 * 1024) retained = reply;
    return {reply, parser, signal};
  }

  function frameTheme() {
    const {dataset,style} = doc.documentElement;
    const theme = dataset.theme;
    if (documentView?.kind !== "html") return {theme};
    return {
      theme,
      codeSize:style.getPropertyValue(FONT_SIZES.codeFontSize.css),
      codeFont:style.getPropertyValue(FONT_FAMILIES.codeFontFamily.css),
    };
  }

  const display = (active: Reader, {reply,parser,signal}: Preview) => {
    const {name,line,textPath} = selected;
    const controls = documentView!;
    const {kind,format} = controls;
    let codeText:string | undefined;
    if (key && kind === "code" && reply.version && !reply.changing && !reply.bytes.includes(0)) {
      try {
        codeText = new TextDecoder("utf-8",{fatal:true}).decode(reply.bytes);
        editable = reply;
      } catch { editable = undefined; }
    }
    syncEditor();
    const packed = kind === "markdown" || kind === "html"
      ? packDocument(doc,kind,textPath,reply.bytes,fileBytes,signal)
      : undefined;
    const frame = viewerFrame?.frame;
    const locale = localeStore.getSnapshot();
    if (frame) {
      frame.title = name;
      frame.hidden = false;
      const {bytes} = reply;
      const linked = packed?.linked;
      const transfer:Transferable[] = linked ? [linked] : [];
      if (bytes.byteLength >= 128 * 1024 && bytes.byteLength === bytes.buffer.byteLength) {
        transfer.push(bytes.buffer);
        retained = undefined;
      }
      frame.contentWindow!.postMessage({...reply,name,line,locale,format,parser,linked,...frameTheme()}, "*", transfer);
    } else {
      const inline = inlineView!;
      const {host, renderer} = inline;
      const restore = inline.suspended ?? renderer.sourcePosition();
      inline.suspended = undefined;
      host.title = name;
      host.hidden = false;
      const image = renderer.render({...reply,name,line,locale,format,codeText,markdown:packed?.markdown,renderPatch,layoutSession,restore});
      host.dataset.previewName = name;
      if (format === "pdf" || format === "xlsx") retained = undefined;
      else if (image && retained) retained = image;
    }
    previewStatus.hidden = !reply.changing;
    if (reply.changing) previewStatus.textContent = t("files.changing");
    selected.line = undefined;
    active.state = "displayed";
    controls.ready();
    revealActions();
  };

  function showStatus(text: string) {
    resetActivePreview();
    previewStatus.textContent = text;
    previewStatus.hidden = false;
  }

  function fail(active: Reader, error: unknown) {
    const domain = error instanceof MuxCallError && error.kind === "domain";
    const missing = domain && error.detail === "missing";
    if (missing && previewWatch) active.state = "missing";
    else {
      active.abort();
      reader = undefined;
    }
    if (viewerFrame?.pending) teardownFrame();
    if (domain) showStatus(t(missing ? "files.missing" : "files.previewFailed"));
    else if (error instanceof DOMException && error.name === "TimeoutError") showStatus(t("files.previewTimeout"));
    else showStatus(`${t("files.previewFailed")} ${error instanceof Error ? error.message : error}`);
    const retry = button(t("files.retry"));
    retry.className = "rsi-btn";
    const retryOpen = () => {
      if (lifetime.signal.aborted) return;
      toggle.focus();
      void open();
    };
    retry.onclick = retryOpen;
    previewStatus.append(" ", retry);
    revealActions(missing ? null : previewStatus);
    documentView!.failed(retryOpen);
  }

  const open = async (forceReload = false) => {
    if (editor) return;
    const existing = currentBuffer();
    if (existing) return enter(existing);
    const {line} = selected;

    if (!forceReload && (documentView?.covered || reader?.state === "reading" || (reader?.state === "displayed" && previewWatch))) {
      if (line && reader?.state === "displayed") {
        if (inlineView) inlineView.renderer.revealLine(line);
        else viewerFrame?.frame.contentWindow?.postMessage({type:"line",line},"*");
        selected.line = undefined;
      }
      return;
    }
    reader?.abort();
    editable = undefined;
    edit.hidden = true;
    if (forceReload) retained = undefined;
    const controls = documentView ??= mountDocument(handles,selected,toolbar,previewStatus,viewer,
      () => void open(true),
      () => showNavigator().focusSelection(), () => toggle.focus({preventScroll:true}));
    controls.clearFailure();
    if (controls.covered) {
      releaseReader();
      controls.ready();
      revealActions();
      return;
    }
    const view = controls.kind === "html" || controls.format === "xls" ? ensureFrame() : undefined;
    const task = createBoundedPreviewTask(async signal => {
      const read = readPreview(selected, controls, signal);
      const pending = view ? view.pending : !inlineView && import("../../viewers/local-preview.js" as string);
      if (!pending) return read;
      const [entry, module] = await Promise.all([read, pending]);
      if (module) {
        signal.throwIfAborted();
        createInlineView(module.createLocalPreviewRenderer);
      }
      return entry;
    }, lifetime.signal);
    // The tab owns the raw result only until its first visible display.
    const active: Reader = {abort:task.abort, state:"reading"};
    reader = active;
    const current = () => reader === active && !lifetime.signal.aborted;
    const loading = setTimeout(() => {
      if (!current()) return;
      showStatus(t("files.loading"));
      revealActions();
    }, 80);
    try {
      const entry = await task.promise;
      if (!current()) return;
      if (!content.closest("[hidden]")) display(active,entry);
      else if (previewWatch) active.pending = entry;
      else releaseReader();
    } catch (error) {
      if (current()) fail(active,error);
    } finally {
      clearTimeout(loading);
    }
  };

  function mountNavigator() {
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
    const fileTools = doc.createElement("div");
    navTop.append(search,filters,fileTools);
    const createButtons = (["file", "directory"] as const).map(kind => {
      const action = kind === "file" ? button(t("files.newFile"), "file-plus") : button(t("files.newFolder"), "folder-plus");
      action.dataset.fileToolbarAction = kind === "file" ? "new-file" : "new-folder";
      action.addEventListener("click", () => promptChange({kind, parent: ""}), listeners);
      fileTools.append(action);
      return action;
    });
    function syncCreationActions() {
      const blocked = mutationBlock();
      for (const action of createButtons) {
        action.disabled = Boolean(blocked);
        action.title = blocked ? t(blocked) : action.getAttribute("aria-label")!;
      }
    }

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

    const stopTree = slots.mountFactory("sidebar.files.tree", fileList, place(host => {
      host.append(browse, matches, searchStatus);
    }), {focusOnRemoval:() => search.focus({preventScroll:true})});
    const stopNavigator = slots.mountFactory("sidebar.files.navigator", tree, place(host => {
      host.append(navTop,settings.panel);
      if (inlinePrompt) host.append(inlinePrompt.form);
      host.append(actionRow, fileList);
    }), {focusOnRemoval:() => closeInspector.focus({preventScroll:true})});

    function navigatorResizer(toggle: HTMLButtonElement) {
      const drag = createPanelDrag(doc);
      const {divider,sync} = createWidthDivider(tree,drag.bind,{
        className:"rsi-file-divider",edge:"left",minimum:180,
        resize(width) { layout.style.setProperty("--navigator",width+"px"); },
      });
      divider.setAttribute("aria-label",navigatorLabel);
      tree.before(divider);
      function resize(width:number) {
        if (width >= 400) sync(width - (width >= 560 ? 352 : 136),260);
      }
      const observer = new ResizeObserver(([entry]) => resize(entry!.contentRect.width));
      return {
        show(show:boolean) {
          toggle.setAttribute("aria-expanded", String(show));
          layout.classList.toggle("is-browsing", show);
          if (show) {
            resize(layout.getBoundingClientRect().width);
            observer.observe(layout);
          } else observer.disconnect();
        },
        dispose() { observer.disconnect(); drag.cancel(); },
      };
    }
    const resizer = selected && navigatorResizer(selected.toggle);
    const directories = new Map<Element, {
      path:string;
      hold: (active:boolean) => void;
      dispose: () => void;
    }>();

    let revealSelection = false;
    function focusSelection() {
      selected?.button?.focus();
      if (!selected?.button || doc.activeElement !== selected.button) {
        revealSelection = !!selected;
        search.focus();
      }
    }
    function promptChange(change: FileChange) {
      const reason = mutationBlock();
      if (reason) {
        showActionStatus(t(reason));
        return;
      }
      const opener = doc.activeElement;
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
        const retire = !unknown && "entry" in change && inlinePrompt?.form === form && selected?.path === change.entry.path;
        close();
        await refreshDirectories(affected, unknown);
        if (retire && !lifetime.signal.aborted) selectFile();
      };
      navTop.after(form);
      (input ?? cancel).focus();
      input?.select();
    }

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
      hideNavigator();
      selected.toggle.focus();
    }, listeners);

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
        selectFile({path:entry.path, textPath:workspacePathText(entry.path), name:entry.name});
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
      transfers.beginDrag(file, event.dataTransfer, {
        sessionId: target,
        path: workspacePathText(entry.path) ?? "path_hex:" + entry.path,
        name: entry.name,
        blob: cachedBlob(entry.path),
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
      function render({entries,loading,error,more:hasMore,truncated}: DirectoryState) {
        if (loading) {
          more.setAttribute("aria-disabled","true");
          if (!entries.length) status.textContent = t("files.loading");
          return;
        }
        more.removeAttribute("aria-disabled");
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
        more.hidden = !error && !hasMore;
      }
      let release: (() => boolean) | undefined;
      function hold(active:boolean) {
        if (!active) {
          if (release?.()) sharedListings.delete(path);
          release = undefined;
          return;
        }
        let listing = sharedListings.get(path);
        if (!listing) {
          const watchPath = controller.localSessionWorkspace ? workspacePathText(path) : null;
          listing = createDirectoryListing(mux,target,path,watchPath,files);
          sharedListings.set(path,listing);
        }
        release = listing.subscribe(render);
      }
      directories.set(container, {
        path,
        hold,
        dispose() {
          directories.delete(container);
          binding.abort();
          hold(false);
          dirList.dispose();
          list.remove();
          status.remove();
          more.remove();
        },
      });
      hold(true);
      more.addEventListener("click",() => void sharedListings.get(path)?.next(),{signal});
    }

    async function refreshDirectories(paths: ReadonlySet<string>, force = false) {
      const tasks: Promise<void>[] = [];
      for (const dirPath of paths) {
        const listing = sharedListings.get(workspacePathHex(dirPath));
        if (listing) tasks.push(listing.refresh(force));
      }
      await Promise.all(tasks);
    }

    const reveal = button("");
    reveal.append(icon(doc, "folder-open"));
    reveal.setAttribute("aria-label", t("files.revealWorkspace"));
    fileTools.append(reveal);
    function syncReveal() {
      const path = controller.localSessionWorkspace;
      const {apps, busy} = launcher.state.getSnapshot();
      reveal.hidden = !path || !apps.some(app => app.category === "file_manager");
      if (reveal.hidden) return;
      reveal.title = t("files.revealWorkspace") + "\n" + path;
      if (busy) reveal.setAttribute("aria-disabled", "true");
      else reveal.removeAttribute("aria-disabled");
    }
    reveal.addEventListener("click", async () => {
      const path = controller.localSessionWorkspace;
      if (!path || launcher.state.getSnapshot().busy) return;
      showActionStatus("");
      const message = await launcher.launch(path);
      if (message && !lifetime.signal.aborted) showActionStatus(t(message));
    }, listeners);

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

    let stopControls: (() => void) | undefined;
    function sync() {
      syncCreationActions();
      syncReveal();
      if (controller.localSessionWorkspace && controller.store.getSnapshot().connected) void launcher.load();
    }
    return {
      focusSelection,
      promptChange,
      focusFiles(path?:string) {
        const target = path && tree.querySelector<HTMLButtonElement>('button[value="'+CSS.escape(path)+'"]');
        if (target) target.focus();
        else search.focus();
      },
      show(active:boolean) {
        tree.hidden = !active;
        resizer?.show(active);
        actions?.show(active);
        if (active) {
          const stopReveal = launcher.state.subscribe(syncReveal);
          const stopPermission = permission.subscribe(syncCreationActions);
          const releaseLayout = retainFileNavigator();
          stopControls = () => {
            stopReveal();
            stopPermission();
            releaseLayout();
          };
          sync();
        } else {
          stopControls?.();
          stopControls = undefined;
        }
        if (active && !directories.size) directory(browse, "");
        else for (const dir of directories.values()) dir.hold(active);
      },
      reconnect() {
        sync();
        if (controller.localSessionWorkspace && controller.store.getSnapshot().connected) {
          for (const {path} of directories.values()) sharedListings.get(path)?.observe();
        }
      },
      dispose() {
        clearTimeout(pendingSearch);
        lookup?.abort();
        inlinePrompt = undefined;
        actions?.dispose();
        resizer?.dispose();
        stopNavigator();
        stopTree();
        stopControls?.();
        for (const dir of directories.values()) dir.dispose();
      },
    };
  }

  const opener = doc.activeElement;
  void open();
  // The tab host attaches after mounting its content.
  queueMicrotask(() => {
    const active = doc.activeElement;
    if (!active || active === doc.body || active === opener) toggle.focus({preventScroll:true});
  });

  function syncFiles() {
    syncEditor();
    syncNavigator();
    if (!controller.store.getSnapshot().connected) return;
    openInApp?.refresh();
    if (!controller.localSessionWorkspace) return;
    if (!content.closest("[hidden]")) refreshUnwatched();
  }

  function refreshUnwatched() {
    if (documentView && !documentView.covered && !previewWatch && reader?.state !== "reading") void open(true);
  }

  return {
    syncFiles,
    syncPreviewTheme(colorChanged: boolean) {
      const frame = viewerFrame?.frame;
      if (frame && !frame.hidden && (colorChanged || documentView?.kind === "html")) {
        frame.contentWindow?.postMessage({type:"theme",...frameTheme()},"*");
      }
    },
    setVisible(shown:boolean) {
      if (!shown) {
        if (inlineView && !inlineView.host.hidden) inlineView.suspended = inlineView.renderer.sourcePosition();
        if (inlineView?.suspended) inlineView.suspended.focused = false;
        return;
      }
      if (reader?.pending) {
        const active = reader;
        const entry = reader.pending;
        active.pending = undefined;
        try {
          display(active,entry);
        } catch (error) {
          fail(active,error);
        }
        return;
      }
      if (inlineView?.suspended && !inlineView.host.hidden) inlineView.suspended = undefined;
      refreshUnwatched();
    },
    findSource(target: Element) {
      const find = inlineView?.renderer.findSource;
      if (!find || !preview.contains(target) || tree.contains(target)) return false;
      find();
      return true;
    },
    openFile(line?: number) {
      selected.line = line;
      if (!tree.hidden) {
        hideNavigator();
        toggle.focus({preventScroll:true});
      }
      return open();
    },
    focusFiles,
    dispose() {
      editor?.dispose();
      stopPermission();
      documentView?.dispose();
      disposeNavigator();
      reader = undefined;
      stopToggle();
      openInApp?.dispose();
      teardownInlineView();
      teardownFrame();
      stopPreviewWatch();
    },
  };
}
