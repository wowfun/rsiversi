import {
  MAX_CACHED_PREVIEW_BYTES,
  createBoundedPreviewTask,
  createViewerLruPool,
  type BoundedPreviewTask,
} from "../kernel/dockkit.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import { MuxCallError, parseFrameJson } from "../kernel/mux-client.ts";
import { createFileTypeIcon } from "../primitives/file-type-icon.ts";
import { icon, type WorkbenchIcon } from "../primitives/icon.ts";
import { createVirtualList } from "../primitives/virtual-list.ts";
import {
  copyImage,
  fileBlob,
  createFileContextMenu,
  saveFile,
  saveFilePicker,
  type FileActionItem,
} from "../features/files/file-actions.ts";
import { localFileTarget, workspacePathHex, workspacePathText } from "../features/files/file-path.ts";
import type { FileTransferManager } from "../features/files/file-drag.ts";
import type { SessionObservations } from "../models/session-observations.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import { completeWorkspacePaths, FILES_API, workspaceFiles } from "../models/workspace-files.ts";
import type { LocalLauncher } from "../features/open-in-app/open-in-app.ts";

export interface WorkspaceFileSelection {
  path: string;
  name: string;
}

interface CachedPreview extends WorkspaceFileSelection {
  mime: string;
  bytes?: Uint8Array<ArrayBuffer>;
  format?: string;
  parser?: Blob;
}

interface TreeEntry {
  name: string;
  path: string;
  kind: "file" | "directory";
}

interface TreePage {
  entries: TreeEntry[];
  total: number;
  truncated: boolean;
}

const BINARY_PREVIEW_FORMATS = new Set(["csv", "tsv", "xls", "xlsx", "docx", "pptx", "pdf"]);

function detectBinaryPreviewFormat(name: string): string | undefined {
  const ext = /\.([a-z0-9]+)$/i.exec(name)?.[1]?.toLowerCase();
  return ext && BINARY_PREVIEW_FORMATS.has(ext) ? ext : undefined;
}

function parentDirOf(relPath: string): string {
  const idx = relPath.lastIndexOf("/");
  return idx >= 0 ? relPath.slice(0, idx) : "";
}

export function syncPreviewTheme(inspector: HTMLElement) {
  const theme = inspector.ownerDocument.documentElement.dataset.theme;
  for (const frame of inspector.querySelectorAll<HTMLIFrameElement>(".rsi-file-viewer > iframe:not([hidden])")) {
    frame.contentWindow!.postMessage({type:"theme", theme}, "*");
  }
}

export function mountWorkspaceFiles(
  content: HTMLElement,
  closeInspector: HTMLButtonElement,
  controller: WorkbenchController,
  {target, permission}: SessionObservations,
  transfers: FileTransferManager,
  launcher: LocalLauncher,
  initialFile?: WorkspaceFileSelection,
) {
  const doc = content.ownerDocument;
  const lifetime = new AbortController();
  const contextMenu = createFileContextMenu(doc);
  const {mux} = controller;
  const files = workspaceFiles(mux, target);

  function mutationBlock() {
    if (!controller.store.getSnapshot().connected) return "status.reconnecting";
    if (!controller.localSessionWorkspace) return "files.sshMutationUnsupported";
    if (permission.getSnapshot()?.value.sandbox === "read-only") return "files.readOnlyMutation";
  }

  const tree = doc.createElement("nav");
  tree.id = "rsi-file-navigator";
  tree.setAttribute("aria-label", t("files.navigator"));

  const navTop = doc.createElement("div");
  navTop.className = "rsi-file-nav-header";
  const search = doc.createElement("input");
  search.type = "search";
  search.className = "rsi-input";
  search.placeholder = t("files.find");
  search.setAttribute("aria-label", search.placeholder);
  search.autocomplete = "off";
  search.spellcheck = false;

  navTop.append(search);
  const createButtons = (["file", "directory"] as const).map(kind => {
    const action = kind === "file" ? button(t("files.newFile"), "file-plus") : button(t("files.newFolder"), "folder-plus");
    action.dataset.fileToolbarAction = kind === "file" ? "new-file" : "new-folder";
    action.addEventListener("click", () => promptChange({kind, parent: ""}), {signal: lifetime.signal});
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
  tree.append(navTop, browse, matches, searchStatus);

  const preview = doc.createElement("section");
  preview.className = "rsi-file-preview";
  content.append(preview);

  let readTask: BoundedPreviewTask<CachedPreview> | undefined;
  let selected: (WorkspaceFileSelection & {button?: HTMLButtonElement}) | undefined;
  let displayed: string | undefined;
  let viewerFrame: {frame: HTMLIFrameElement; ready: boolean; html: boolean} | undefined;
  const workerBlobs: Partial<Record<"xls" | "delimited", Blob>> = {};

  const previewWatches = new Map<string, ReturnType<typeof files.observeEntry>>();
  const viewerPool = createViewerLruPool<string, CachedPreview>((key, entry) => {
    if (!entry.bytes) viewerFrame?.frame.contentWindow?.postMessage({type: "forget", pathKey: key}, "*");
    if (selected?.path !== key) stopPreviewWatch(key);
  });
  const directories = new Map<HTMLElement, {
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
    const existing = previewWatches.get(key);
    if (existing) return existing.ready;
    const watch = observeEntry(key, () => {
      if (selected?.path === key) void open(selected, true);
      else viewerPool.delete(key);
    }, () => {
      previewWatches.delete(key);
      viewerPool.delete(key);
    });
    if (watch) previewWatches.set(key, watch);
    return watch?.ready;
  }

  let pendingTransfer: Promise<void> | undefined;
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
    const view = {frame, ready:false, html:false};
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
    if (viewerFrame?.html) teardownFrame();
    else if (viewerFrame && displayed) {
      viewerFrame.frame.hidden = true;
      viewerFrame.frame.contentWindow?.postMessage({ type: "reset" }, "*");
      displayed = undefined;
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

  const toolbar = doc.createElement("header");
  const heading = doc.createElement("strong");
  const previewActionsBtn = button(t("files.actions"), "more");
  previewActionsBtn.dataset.fileActionTrigger = "preview";
  const back = button(t("files.close"), "close");
  const toggle = button(t("files.navigator"), "folder");
  toggle.setAttribute("aria-controls", tree.id);
  toggle.setAttribute("aria-expanded", "false");
  const openInApp = launcher.button({
    getTargetPath() {
      const root = controller.localSessionWorkspace;
      if (!root || !selected || (!selected.button && displayed !== selected.path)) return null;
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
  layout.append(viewer, tree);
  preview.append(toolbar, actionStatus, layout);

  function showNavigator(show: boolean) {
    if (show && !directories.has(browse)) directory(browse, "");
    tree.hidden = !show;
    toggle.setAttribute("aria-expanded", String(show));
    layout.classList.toggle("is-browsing", show);
  }
  function focusSelection() {
    selected?.button?.focus();
    if (!selected?.button || doc.activeElement !== selected.button) search.focus();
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

  function closePreviewPane() {
    readTask?.abort();
    readTask = undefined;
    if (selected) {
      viewerPool.delete(selected.path);
      stopPreviewWatch(selected.path);
    }
    if (viewerFrame && !viewerFrame.ready) teardownFrame();
    resetActivePreview();
    viewer.hidden = true;
    toolbar.hidden = true;
    showNavigator(true);
    selected?.button?.removeAttribute("aria-current");
    focusSelection();
    selected = undefined;
    openInApp.refresh();
    showActionStatus("");
  }

  let downloadUrl: string | undefined;

  async function fileBytes(path: string, image = false) {
    const cached = viewerPool.get(path);
    if (cached?.bytes) return {mime: cached.mime, bytes: cached.bytes};
    const endpoint = image ? "workspace-image" : "workspace-body";
    const reply = await mux.callRaw(
      `/api/v2/${FILES_API}/files/${endpoint}/1/read`,
      {target, input: path},
      lifetime.signal,
    );
    return {mime: parseFrameJson<string>(reply), bytes: reply.binaryBytes};
  }

  function releaseDownload() {
    if (downloadUrl) URL.revokeObjectURL(downloadUrl);
    downloadUrl = undefined;
  }

  async function download(entry: TreeEntry) {
    const {mime, bytes} = await fileBytes(entry.path);
    lifetime.signal.throwIfAborted();
    releaseDownload();
    downloadUrl = URL.createObjectURL(fileBlob(bytes, mime));
    const link = doc.createElement("a");
    link.href = downloadUrl;
    link.download = entry.name;
    doc.body.append(link);
    link.click();
    link.remove();
  }

  async function transfer(task: Promise<void>, copy = false) {
    showActionStatus("");
    pendingTransfer = task;
    try {
      await task;
      if (pendingTransfer === task) showActionStatus(copy ? t("files.copyImageDone") : "");
    } catch {
      if (pendingTransfer === task) showActionStatus(t(copy ? "files.copyImageFailed" : "files.saveFailed"));
    }
  }

  function buildActionsForEntry(entry: TreeEntry): FileActionItem[] {
    const items: FileActionItem[] = [];
    const blocked = Boolean(mutationBlock());

    if (entry.kind === "file") {
      items.push({
        id: "download",
        label: t("files.download"),
        onSelect: () => transfer(download(entry)),
      });
      const pick = saveFilePicker(doc);
      if (pick) {
        const save = async () => {
          const handle = await pick({suggestedName: entry.name});
          if (!handle || lifetime.signal.aborted) return;
          const {bytes} = await fileBytes(entry.path);
          lifetime.signal.throwIfAborted();
          await saveFile(handle, bytes);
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
      for (const kind of ["file", "directory"] as const) {
        items.push({
          id: kind === "file" ? "new-file" : "new-folder",
          label: t(kind === "file" ? "files.newFile" : "files.newFolder"),
          disabled: blocked,
          onSelect: () => promptChange({kind, parent}),
        });
      }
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
    const rect = previewActionsBtn.getBoundingClientRect();
    const entry: TreeEntry = {
      name: selected.name,
      path: selected.path,
      kind: "file",
    };
    contextMenu.open(
      { x: rect.left, y: rect.bottom + 4, opener: previewActionsBtn },
      buildActionsForEntry(entry),
    );
  }, {signal: lifetime.signal});

  toggle.addEventListener("click", () => {
    showNavigator(Boolean(tree.hidden));
    if (!tree.hidden) focusSelection();
  });
  tree.addEventListener("keydown", event => {
    if (event.key !== "Escape" || event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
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
  });
  back.addEventListener("click", () => closePreviewPane());

  async function loadParser(kind: "xls" | "delimited", signal: AbortSignal) {
    const response = await fetch(`assets/preview-${kind}.js`, { signal });
    if (!response.ok) throw new Error(t("files.parserUnavailable"));
    const blob = await response.blob();
    workerBlobs[kind] = blob;
    return blob;
  }

  async function readPreview(path: string, name: string, signal: AbortSignal): Promise<CachedPreview> {
    const ready = observePreview(path);
    if (ready) {
      const stop = () => stopPreviewWatch(path);
      signal.addEventListener("abort", stop, { once: true });
      await ready;
      signal.removeEventListener("abort", stop);
      signal.throwIfAborted();
    }
    const format = detectBinaryPreviewFormat(name);
    const endpoint = format ? "workspace-body/1"
      : /\.(?:png|jpe?g|gif|webp|bmp|ico|svg)$/i.test(name) ? "workspace-image/1"
      : "document/2";
    const file = mux.callRaw(`/api/v2/${FILES_API}/files/${endpoint}/read`, { target, input: path }, signal);
    const kind = format === "xls" ? "xls" : format === "csv" || format === "tsv" ? "delimited" : undefined;
    let parser = kind && workerBlobs[kind];
    let reply;
    if (kind && !parser) [reply, parser] = await Promise.all([file, loadParser(kind, signal)]);
    else reply = await file;
    signal.throwIfAborted();
    const entry = { name, path, mime: parseFrameJson<string>(reply), bytes: reply.binaryBytes, format, parser };
    if (entry.bytes.byteLength <= MAX_CACHED_PREVIEW_BYTES && previewWatches.has(path)) viewerPool.set(path, entry);
    return entry;
  }

  tree.addEventListener("click", event => {
    const targetEl = event.target instanceof Element ? event.target : null;
    if (!targetEl) return;
    const menuTrigger = targetEl.closest<HTMLButtonElement>("button[data-file-menu-path]");
    if (menuTrigger) {
      event.preventDefault();
      event.stopPropagation();
      const rect = menuTrigger.getBoundingClientRect();
      contextMenu.open(
        { x: rect.left, y: rect.bottom + 4, opener: menuTrigger },
        buildActionsForEntry({
          path: menuTrigger.dataset.fileMenuPath!,
          name: menuTrigger.dataset.fileMenuName!,
          kind: (menuTrigger.dataset.fileMenuKind as TreeEntry["kind"]) ?? "file",
        }),
      );
      return;
    }
    const file = targetEl.closest<HTMLButtonElement>("button[value]");
    if (file) void open({path: file.value, name: file.dataset.fileName ?? "", button: file});
  }, {signal: lifetime.signal});

  tree.addEventListener("dragstart", event => {
    const file = event.target instanceof Element ? event.target.closest<HTMLButtonElement>("button[value]") : null;
    if (!file || !event.dataTransfer) return;
    const cached = viewerPool.get(file.value);
    transfers.beginDrag(file, event.dataTransfer, {
      sessionId: target,
      path: workspacePathText(file.value) ?? "path_hex:" + file.value,
      name: file.dataset.fileName!,
      mime: cached?.mime,
      bytes: cached?.bytes,
    });
  }, {signal: lifetime.signal});

  tree.addEventListener("contextmenu", event => {
    const targetEl = event.target instanceof Element ? event.target : null;
    const row = targetEl?.closest<HTMLElement>("[data-entry-path]");
    if (!row) return;
    event.preventDefault();
    contextMenu.open(
      { x: event.clientX, y: event.clientY, opener: row.querySelector("[data-file-menu-path]") },
      buildActionsForEntry({
        path: row.dataset.entryPath!,
        name: row.dataset.entryName!,
        kind: (row.dataset.entryKind as TreeEntry["kind"]) ?? "file",
      }),
    );
  }, {signal: lifetime.signal});

  function displayPreview(view: NonNullable<typeof viewerFrame>, entry: CachedPreview) {
    const {frame} = view;
    const {bytes, name, path, mime, format, parser} = entry;
    const transfer = bytes && bytes.byteLength >= 128 * 1024 && bytes.byteLength === bytes.buffer.byteLength;
    const payload = {
      name, mime, format, parser, bytes,
      pathKey: !bytes || (transfer && viewerPool.has(path)) ? path : undefined,
      theme: doc.documentElement.dataset.theme,
      locale: localeStore.getSnapshot(),
    };
    if (transfer) {
      frame.contentWindow!.postMessage(payload, "*", [bytes.buffer]);
      entry.bytes = undefined;
    } else {
      frame.contentWindow!.postMessage(payload, "*");
    }
    displayed = path;
    view.html = /\.html?$/i.test(name);
    if (!selected?.button) openInApp.refresh();
    previewStatus.hidden = true;
    frame.title = name;
    viewer.hidden = false;
    frame.hidden = false;
  }

  async function open(file: WorkspaceFileSelection & {button?: HTMLButtonElement}, forceReload = false) {
    const {path, name} = file;
    const needsReveal = !selected || viewer.hidden || doc.defaultView?.getComputedStyle(viewer).visibility === "hidden";
    let revealed = false;
    const revealLayout = () => {
      if (revealed) return;
      revealed = true;
      if (needsReveal) {
        const active = doc.activeElement;
        const shouldFocusToggle =
          !active || active === doc.body || active === file.button || !file.button || tree.contains(active);
        showNavigator(false);
        toolbar.hidden = false;
        if (shouldFocusToggle) toggle.focus();
      }
    };

    selected?.button?.removeAttribute("aria-current");
    file.button?.setAttribute("aria-current", "true");
    if (selected?.path === path && !forceReload && (readTask || (displayed === path && previewWatches.has(path)))) {
      selected.button = file.button;
      revealLayout();
      return;
    }
    if (selected && selected.path !== path && !viewerPool.has(selected.path)) stopPreviewWatch(selected.path);
    selected = file;
    openInApp.refresh();
    readTask?.abort();
    if (viewerFrame?.html) teardownFrame();
    heading.textContent = name;
    heading.title = name;
    const view = ensureFrame();
    if (forceReload) viewerPool.delete(path);
    const cached = viewerPool.get(path);
    const task = cached && view.ready ? undefined : createBoundedPreviewTask(async signal => {
      const entry = cached ?? await readPreview(path, name, signal);
      if (!view.ready) await waitForViewer(view.frame, signal);
      return entry;
    }, lifetime.signal);
    readTask = task;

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
      const entry = task ? await task.promise : cached!;
      if (!current()) return;
      displayPreview(view, entry);
      revealLayout();
    } catch (error) {
      if (current()) {
        task?.abort();
        if (!view.ready) teardownFrame();
        showStatus(error instanceof DOMException && error.name === "TimeoutError"
          ? t("files.previewTimeout")
          : `${t("files.previewFailed")} ${error instanceof Error ? error.message : error}`);
        const retry = button(t("files.retry"));
        retry.className = "rsi-btn";
        retry.addEventListener("click", () => {
          if (selected !== file) return;
          toggle.focus();
          void open(file);
        }, { once: true, signal: lifetime.signal });
        previewStatus.append(" ", retry);
      }
    } finally {
      clearTimeout(loading);
      if (readTask === task) readTask = undefined;
    }
  }

  function createRowMenuButton(name: string, path: string, kind: TreeEntry["kind"]): HTMLButtonElement {
    const trigger = button("⋯");
    trigger.className = "rsi-btn-ghost rsi-file-row-menu";
    trigger.title = t("files.actions");
    trigger.setAttribute("aria-label", `${t("files.actions")}: ${name}`);
    trigger.dataset.fileMenuPath = path;
    trigger.dataset.fileMenuName = name;
    trigger.dataset.fileMenuKind = kind;
    return trigger;
  }

  function createEntryRow(name: string, path: string, kind: TreeEntry["kind"]): HTMLLIElement {
    const row = doc.createElement("li");
    row.className = "rsi-file-row";
    row.dataset.entryPath = path;
    row.dataset.entryName = name;
    row.dataset.entryKind = kind;
    if (kind === "directory") {
      const details = doc.createElement("details");
      const summary = doc.createElement("summary");
      summary.className = "rsi-file-dir-summary";
      summary.append(
        createFileTypeIcon(doc, { kind: "folder", size: 16 }),
        doc.createTextNode(name),
      );
      details.append(summary);
      details.addEventListener("toggle", () => {
        if (!details.open) directories.get(details)?.dispose();
        else if (tree.contains(details)) directory(details, path);
      });
      row.append(details, createRowMenuButton(name, path, kind));
    } else {
      const file = doc.createElement("button");
      file.type = "button";
      file.className = "rsi-btn-ghost rsi-file-entry-btn";
      file.value = path;
      file.dataset.fileName = name;
      file.draggable = true;
      if (selected?.path === path) {
        selected.button = file;
        file.setAttribute("aria-current", "true");
      }
      file.append(createFileTypeIcon(doc, { path: name, size: 16 }), doc.createTextNode(name));
      row.append(file, createRowMenuButton(name, path, kind));
    }
    return row;
  }

  function releaseRow(row: Element) {
    const details = row.firstElementChild;
    if (details instanceof HTMLDetailsElement) directories.get(details)?.dispose();
  }

  function directory(container: HTMLElement, path: string) {
    const list = doc.createElement("ul");
    list.className = "rsi-file-list";
    const status = doc.createElement("p");
    status.setAttribute("role", "status");
    const more = button(t("files.more"));
    more.hidden = true;
    container.append(list, status, more);
    const controller = new AbortController();
    const {signal} = controller;
    let loadedEntries: TreeEntry[] = [];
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
      getFocusTarget: el => el.querySelector<HTMLElement>("button, summary"),
      renderItem: (entry, existing) => {
        if (existing?.dataset.entryKind === entry.kind) {
          if (entry.kind === "file") {
            const btn = existing.firstElementChild!;
            if (selected?.path === entry.path) btn.setAttribute("aria-current", "true");
            else btn.removeAttribute("aria-current");
          }
          return existing;
        }
        return createEntryRow(entry.name, entry.path, entry.kind);
      },
      onUnmountItem: (_, row) => releaseRow(row),
    });
    let dirty = false;
    let retryReset = false;
    let observation: ReturnType<typeof observeEntry>;
    async function load(reset: boolean) {
      if (signal.aborted) return;
      if (more.hasAttribute("aria-disabled")) {
        dirty ||= reset;
        return;
      }
      more.setAttribute("aria-disabled", "true");
      if (!loadedEntries.length) status.textContent = t("files.loading");
      const previousCount = loadedEntries.length;
      const entries = reset ? [] : loadedEntries;
      try {
        let body: TreePage;
        do {
          ({ body } = await mux.call<{ body: TreePage }>(
            `/api/v2/${FILES_API}/files/tree/1/read`,
            {target, input: {path, offset: entries.length, maximum: 200}}, signal,
          ));
          if (signal.aborted) return;
          entries.push(...body.entries);
        } while (entries.length < previousCount && entries.length < body.total && body.entries.length);
        loadedEntries = entries;
        dirList.update(entries, "tree");
        if (!reset && doc.activeElement === more) {
          if (entries.length > 0) dirList.scrollToIndex(Math.min(previousCount, entries.length - 1), true);
          else (container.querySelector<HTMLElement>("summary") ?? closeInspector).focus();
        }
        retryReset = false;
        more.hidden = entries.length >= body.total || !body.entries.length;
        more.textContent = t("files.more");
        status.textContent = body.truncated ? t("files.truncated") : body.total ? "" : t("files.empty");
      } catch (error) {
        if (signal.aborted) return;
        retryReset = reset;
        status.textContent = error instanceof Error ? error.message : String(error);
        more.textContent = t("files.retry");
        more.hidden = false;
      } finally {
        more.removeAttribute("aria-disabled");
        if (dirty) {
          dirty = false;
          void load(true);
        }
      }
    }
    function observe() {
      if (observation?.active) return;
      observation = observeEntry(path, () => void load(true));
      if (observation) void observation.ready.then(() => load(true));
      else void load(true);
    }
    directories.set(container, {
      path,
      async refresh(force) {
        if (force || !observation?.active) await load(true);
      },
      observe,
      dispose() {
        directories.delete(container);
        controller.abort();
        observation?.stop();
        dirList.dispose();
        list.remove();
        status.remove();
        more.remove();
      },
    });
    more.addEventListener("click", () => void load(retryReset));
    observe();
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
  });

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
  function queryFiles(event: Event) {
    clearTimeout(pendingSearch);
    lookup?.abort();
    const query = search.value.trim();
    browse.hidden = Boolean(query);
    for (const row of matches.children) releaseRow(row);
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
        const { body } = await completeWorkspacePaths(mux, target, query, request.signal);
        if (request.signal.aborted) return;
        for (const item of body.items) matches.append(createEntryRow(item.display_path, item.path, item.kind));
        searchStatus.textContent = body.incomplete ? t("files.truncated") : body.items.length ? "" : t("files.noMatches");
      } catch (error) {
        if (!request.signal.aborted) searchStatus.textContent = error instanceof Error ? error.message : String(error);
      }
    }, 150);
  }
  search.addEventListener("input", queryFiles);
  search.addEventListener("compositionend", queryFiles);

  function syncFiles() {
    syncCreationActions();
    if (!controller.store.getSnapshot().connected) return;
    syncReveal();
    openInApp.refresh();
    if (!controller.localSessionWorkspace) return;
    void launcher.load();
    for (const dir of directories.values()) dir.observe();
    if (selected && !previewWatches.has(selected.path)) void open(selected, true);
  }

  return {
    syncFiles,
    openFile: (file: WorkspaceFileSelection) => open(file, true),
    focusFiles() {
      showNavigator(true);
      search.focus();
    },
    dispose() {
      clearTimeout(pendingSearch);
      lookup?.abort();
      contextMenu.dispose();
      inlinePrompt = undefined;
      pendingTransfer = undefined;
      releaseDownload();
      transfers.cancel();
      stopPermission();
      stopReveal();
      openInApp.dispose();
      lifetime.abort();
      teardownFrame();
      viewerPool.clear();
      for (const watch of previewWatches.values()) watch.stop();
      previewWatches.clear();
      for (const dir of directories.values()) dir.dispose();
    },
  };
}
