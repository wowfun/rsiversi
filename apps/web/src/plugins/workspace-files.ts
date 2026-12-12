import {
  PREVIEW_DECODE_BOUNDS,
  createBoundedPreviewTask,
  createViewerLruPool,
  type BoundedPreviewTask,
} from "../kernel/dockkit.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import { MuxCallError } from "../kernel/mux-client.ts";
import { createFileTypeIcon } from "../primitives/file-type-icon.ts";
import { icon } from "../primitives/icon.ts";
import { createVirtualList } from "../primitives/virtual-list.ts";
import {
  copyImageBytes,
  createFileContextMenu,
  saveBytesToDisk,
  type FileActionItem,
} from "../features/files/file-actions.ts";
import { workspacePathHex, workspacePathText } from "../features/files/file-path.ts";
import type { FileTransferManager } from "../features/files/file-drag.ts";
import { DIRECTORY_PICKER_API, type WorkbenchController } from "../models/session-store.ts";
import { completeWorkspacePaths, FILES_API, workspaceFiles } from "../models/workspace-files.ts";
import { mountOpenInAppButton, type OpenInAppControl } from "../features/open-in-app/open-in-app.ts";

export interface WorkspaceFileSelection {
  path: string;
  name: string;
}

interface CachedPreview {
  name: string;
  path: string;
  mime: string;
  bytes: Uint8Array;
  format?: string;
  transferredToFrame?: boolean;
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
const SHEET_WORKER_FORMATS = new Set(["csv", "tsv", "xls"]);

function detectBinaryPreviewFormat(name: string): string | undefined {
  const ext = /\.([a-z0-9]+)$/i.exec(name)?.[1]?.toLowerCase();
  return ext && BINARY_PREVIEW_FORMATS.has(ext) ? ext : undefined;
}

function parentDirOf(relPath: string): string {
  const idx = relPath.lastIndexOf("/");
  return idx >= 0 ? relPath.slice(0, idx) : "";
}

export function mountWorkspaceFiles(
  content: HTMLElement,
  closeInspector: HTMLButtonElement,
  controller: WorkbenchController,
  target: string,
  transfers: FileTransferManager,
  initialFile?: WorkspaceFileSelection,
) {
  const doc = content.ownerDocument;
  const lifetime = new AbortController();
  const contextMenu = createFileContextMenu(doc);
  const {mux} = controller;
  const files = workspaceFiles(mux, target);

  function mutationBlock() {
    if (!controller.localSessionWorkspace) return "files.sshMutationUnsupported";
    if (controller.store.getSnapshot().sandboxMode === "read-only") return "files.readOnlyMutation";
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
    const action = button("");
    action.dataset.fileToolbarAction = kind === "file" ? "new-file" : "new-folder";
    action.setAttribute("aria-label", t(kind === "file" ? "files.newFile" : "files.newFolder"));
    action.append(icon(doc, kind === "file" ? "file-plus" : "folder-plus"));
    action.addEventListener("click", () => promptCreate(kind));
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
  syncCreationActions();

  const actionStatus = doc.createElement("p");
  actionStatus.className = "rsi-file-action-status";
  actionStatus.setAttribute("role", "status");
  actionStatus.hidden = true;

  const inlinePrompt = doc.createElement("form");
  inlinePrompt.className = "rsi-file-inline-form";
  inlinePrompt.hidden = true;

  const browse = doc.createElement("div");
  const matches = doc.createElement("ul");
  matches.className = "rsi-file-list";
  const searchStatus = doc.createElement("p");
  searchStatus.setAttribute("role", "status");
  tree.append(navTop, inlinePrompt, actionStatus, browse, matches, searchStatus);

  const preview = doc.createElement("section");
  preview.className = "rsi-file-preview";
  content.append(preview);

  let readTask: BoundedPreviewTask<void> | undefined;
  let selected: (WorkspaceFileSelection & {button?: HTMLButtonElement}) | undefined;
  let activePreview: CachedPreview | undefined;
  let activeFrame: HTMLIFrameElement | undefined;
  let warmFrame: HTMLIFrameElement | undefined;
  let warmFrameReady: Promise<void> | undefined;
  let warmFrameTainted = false;
  let workerBlob: Blob | undefined;
  let pendingPrefetch:
    | {
        pathKey: string;
        abort: AbortController;
        timer: ReturnType<typeof setTimeout>;
        promise: Promise<{
          reply: { jsonText?: string; jsonBytes: Uint8Array; binaryBytes: Uint8Array };
          worker?: Blob;
        }>;
      }
    | undefined;
  let openInApp: OpenInAppControl | undefined;

  function clearPendingPrefetch() {
    if (!pendingPrefetch) return;
    const {pathKey, timer, abort} = pendingPrefetch;
    pendingPrefetch = undefined;
    clearTimeout(timer);
    abort.abort();
    if (selected?.path !== pathKey) stopPreviewWatch(pathKey);
  }

  let localWorkspaceRoot: string | null = null;
  const previewWatches = new Map<string, ReturnType<typeof files.observeEntry>>();
  const transferredPoolKeys = new Set<string>();
  const viewerPool = createViewerLruPool<string, CachedPreview>(2, key => {
    transferredPoolKeys.delete(key);
    if (selected?.path !== key) stopPreviewWatch(key);
  });
  const directories = new Map<HTMLElement, {
    path: string;
    refresh: (force: boolean) => Promise<void>;
    observe: () => void;
    dispose: () => void;
  }>();

  function observeEntry(key: string, invalidate: () => void) {
    if (!controller.localSessionWorkspace || !mux.connected) return;
    const path = workspacePathText(key);
    if (path !== null) return files.observeEntry(path, invalidate);
  }

  function stopPreviewWatch(key: string) {
    previewWatches.get(key)?.stop();
    previewWatches.delete(key);
  }

  function observePreview(key: string) {
    const existing = previewWatches.get(key);
    if (existing?.active) return existing.ready;
    const watch = observeEntry(key, () => {
      if (pendingPrefetch?.pathKey === key) clearPendingPrefetch();
      if (selected?.path === key) void open(selected, true);
      else viewerPool.delete(key);
    });
    if (watch) previewWatches.set(key, watch);
    return watch?.ready;
  }

  doc.defaultView?.addEventListener(
    "message",
    event => {
      if (
        event.data?.type === "rsi-preview-painted" &&
        activeFrame &&
        event.source === activeFrame.contentWindow
      ) {
        viewer.dataset.previewPainted = String(event.data.name || "");
      }
    },
    { signal: lifetime.signal },
  );

  function showActionStatus(message: string) {
    if (!message) {
      actionStatus.hidden = true;
      actionStatus.textContent = "";
    } else {
      actionStatus.textContent = message;
      actionStatus.hidden = false;
    }
  }

  function clearViewerNotices() {
    for (const child of Array.from(viewer.children)) {
      if (child.tagName !== "IFRAME") child.remove();
    }
  }

  function ensureWarmFrame(): { frame: HTMLIFrameElement; ready: Promise<void> } {
    if (!warmFrame) {
      const frame = doc.createElement("iframe");
      frame.setAttribute("sandbox", "allow-scripts");
      frame.hidden = true;
      warmFrameReady = new Promise<void>(resolve => {
        frame.addEventListener("load", () => resolve(), { once: true });
      });
      frame.src = "/preview-local.html";
      viewer.append(frame);
      warmFrame = frame;
      warmFrameTainted = false;
    }
    return { frame: warmFrame, ready: warmFrameReady! };
  }

  function teardownActiveFrame() {
    activeFrame = undefined;
    warmFrame = undefined;
    warmFrameReady = undefined;
    warmFrameTainted = false;
    for (const key of transferredPoolKeys) viewerPool.delete(key);
    transferredPoolKeys.clear();
    delete viewer.dataset.previewPainted;
    for (const frame of viewer.querySelectorAll("iframe")) {
      frame.src = "about:blank";
      frame.remove();
    }
  }

  function resetActivePreview() {
    activePreview = undefined;
    activeFrame = undefined;
    delete viewer.dataset.previewPainted;
    clearViewerNotices();
    if (warmFrameTainted) {
      teardownActiveFrame();
      ensureWarmFrame();
    } else if (warmFrame) {
      warmFrame.hidden = true;
      warmFrame.contentWindow?.postMessage({ type: "reset" }, "*");
    }
  }

  function button(label: string) {
    const node = doc.createElement("button");
    node.type = "button";
    node.className = "rsi-btn-ghost";
    node.textContent = label;
    return node;
  }

  const toolbar = doc.createElement("header");
  const heading = doc.createElement("strong");
  const previewActionsBtn = button("⋯");
  previewActionsBtn.title = t("files.actions");
  previewActionsBtn.setAttribute("aria-label", t("files.actions"));
  previewActionsBtn.dataset.fileActionTrigger = "preview";
  const back = button(t("files.close"));
  const toggle = button(t("files.navigator"));
  toggle.setAttribute("aria-controls", tree.id);
  toggle.setAttribute("aria-expanded", "false");
  toolbar.append(heading, previewActionsBtn, toggle, back);
  toolbar.hidden = true;
  const layout = doc.createElement("div");
  layout.className = "rsi-file-layout";
  const viewer = doc.createElement("div");
  viewer.className = "rsi-file-viewer";
  viewer.hidden = true;
  layout.append(viewer, tree);
  preview.append(toolbar, layout);
  ensureWarmFrame();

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
  function closeInlinePrompt() {
    inlinePrompt.hidden = true;
    inlinePrompt.replaceChildren();
  }

  function openInlinePrompt(
    label: string,
    initialValue: string,
    submitLabel: string,
    onSubmit: (value: string) => Promise<void>,
  ) {
    inlinePrompt.replaceChildren();
    const input = doc.createElement("input");
    input.type = "text";
    input.className = "rsi-input";
    input.value = initialValue;
    input.placeholder = label;
    input.setAttribute("aria-label", label);
    const submitBtn = doc.createElement("button");
    submitBtn.type = "submit";
    submitBtn.className = "rsi-btn";
    submitBtn.textContent = submitLabel;
    const cancelBtn = button(t("settings.close"));
    cancelBtn.addEventListener("click", () => {
      closeInlinePrompt();
      focusSelection();
    });
    inlinePrompt.onsubmit = async event => {
      event.preventDefault();
      const val = input.value.trim();
      if (!val) return;
      submitBtn.disabled = true;
      try {
        await onSubmit(val);
        closeInlinePrompt();
      } catch (error) {
        showActionStatus(
          `${t("files.actionFailed")} ${error instanceof Error ? error.message : String(error)}`,
        );
      } finally {
        submitBtn.disabled = false;
      }
    };
    inlinePrompt.append(input, submitBtn, cancelBtn);
    inlinePrompt.hidden = false;
    input.focus();
    input.select();
  }

  function openDeleteConfirm(relPath: string, pathKey: string, isDirectory: boolean) {
    inlinePrompt.replaceChildren();
    const msg = doc.createElement("span");
    msg.textContent = t("files.deleteConfirm").replace("{path}", relPath);
    const confirmBtn = doc.createElement("button");
    confirmBtn.type = "submit";
    confirmBtn.className = "rsi-btn is-danger";
    confirmBtn.dataset.confirmDelete = relPath;
    confirmBtn.textContent = t("files.delete");
    const cancelBtn = button(t("settings.close"));
    cancelBtn.addEventListener("click", () => {
      closeInlinePrompt();
      focusSelection();
    });
    inlinePrompt.onsubmit = async event => {
      event.preventDefault();
      confirmBtn.disabled = true;
      showActionStatus("");
      try {
        await files.deleteEntry(relPath, isDirectory);
        closeInlinePrompt();
        viewerPool.delete(pathKey);
        if (selected?.path === pathKey) closePreviewPane();
        await refreshDirectories(new Set([parentDirOf(relPath)]));
      } catch (error) {
        closeInlinePrompt();
        const isUnknown =
          error instanceof MuxCallError &&
          (error.kind === "outcome_unknown" ||
            (error.detail as { code?: string } | null)?.code === "outcome_unknown");
        if (isUnknown) {
          showActionStatus(t("files.deleteUnknown"));
          await refreshDirectories(new Set([parentDirOf(relPath)]), true);
        } else {
          showActionStatus(
            `${t("files.actionFailed")} ${error instanceof Error ? error.message : String(error)}`,
          );
        }
      }
    };
    inlinePrompt.append(msg, confirmBtn, cancelBtn);
    inlinePrompt.hidden = false;
    confirmBtn.focus();
  }

  function closePreviewPane() {
    readTask?.abort();
    readTask = undefined;
    clearPendingPrefetch();
    if (selected) {
      viewerPool.delete(selected.path);
      stopPreviewWatch(selected.path);
    }
    resetActivePreview();
    viewer.hidden = true;
    toolbar.hidden = true;
    showNavigator(true);
    selected?.button?.removeAttribute("aria-current");
    focusSelection();
    selected = undefined;
  }

  async function fetchRawBytes(relPath: string): Promise<{ mime: string; bytes: Uint8Array }> {
    const cached = viewerPool.get(relPath);
    if (cached && cached.bytes.byteLength > 0) return { mime: cached.mime, bytes: cached.bytes };
    const reply = await mux.callRaw(
      `/api/v2/${FILES_API}/files/workspace-body/1/read`,
      { target, input: relPath },
      lifetime.signal,
    );
    const mime: string =
      reply.jsonText !== undefined
        ? JSON.parse(reply.jsonText)
        : JSON.parse(new TextDecoder().decode(reply.jsonBytes));
    return { mime, bytes: reply.binaryBytes };
  }

  function buildActionsForEntry(entry: TreeEntry): FileActionItem[] {
    const items: FileActionItem[] = [];
    const blocked = Boolean(mutationBlock());

    if (entry.kind === "file") {
      items.push({
        id: "download",
        label: t("files.download"),
        onSelect: async () => {
          const { mime, bytes } = await fetchRawBytes(entry.path);
          await saveBytesToDisk(doc, entry.name, mime, bytes, false);
        },
      });
      items.push({
        id: "save-as",
        label: t("files.saveAs"),
        onSelect: async () => {
          const { mime, bytes } = await fetchRawBytes(entry.path);
          await saveBytesToDisk(doc, entry.name, mime, bytes, true);
        },
      });
      if (/\.(?:png|jpe?g|gif|webp|bmp)$/i.test(entry.name)) {
        items.push({
          id: "copy-image",
          label: t("files.copyImage"),
          onSelect: async () => {
            const { mime, bytes } = await fetchRawBytes(entry.path);
            await copyImageBytes(mime, bytes);
            showActionStatus(t("files.copyImageDone"));
          },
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
          onSelect: () => promptCreate(kind, parent),
        });
      }
      items.push({
        id: "rename",
        label: t("files.rename"),
        disabled: blocked,
        onSelect: () => {
          showNavigator(true);
          openInlinePrompt(
            t("files.renamePrompt"),
            path,
            t("files.rename"),
            async value => {
              await files.renameEntry(path, value);
              viewerPool.delete(entry.path);
              if (selected?.path === entry.path) closePreviewPane();
              await refreshDirectories(new Set([parent, parentDirOf(value)]));
            },
          );
        },
      });
      items.push({
        id: "delete",
        label: t("files.delete"),
        disabled: blocked,
        danger: true,
        onSelect: () => {
          showNavigator(true);
          openDeleteConfirm(path, entry.path, entry.kind === "directory");
        },
      });
    }
    return items;
  }

  function promptCreate(kind: "file" | "directory", parent = "") {
    const reason = mutationBlock();
    if (reason) {
      showActionStatus(t(reason));
      return;
    }
    showNavigator(true);
    showActionStatus("");
    openInlinePrompt(
      t("files.namePrompt"),
      parent ? parent + "/" : "",
      t(kind === "file" ? "files.newFile" : "files.newFolder"),
      async value => {
        await files.createEntry(value, kind, {createParents: true});
        await refreshDirectories(new Set([parent, parentDirOf(value)]));
      },
    );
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
  });

  toggle.addEventListener("click", () => {
    showNavigator(Boolean(tree.hidden));
    if (!tree.hidden) focusSelection();
  });
  tree.addEventListener("keydown", event => {
    if (event.key !== "Escape" || event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
    if (!inlinePrompt.hidden) {
      event.preventDefault();
      closeInlinePrompt();
      focusSelection();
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

  function fetchPreviewPayload(pathKey: string, name: string, signal: AbortSignal) {
    const format = detectBinaryPreviewFormat(name);
    const needsSheetWorker = Boolean(format && SHEET_WORKER_FORMATS.has(format));
    const isImage = !format && /\.(?:png|jpe?g|gif|webp|bmp|ico|svg)$/i.test(name);
    let endpoint = "document/2";
    if (format) endpoint = "workspace-body/1";
    else if (isImage) endpoint = "workspace-image/1";
    const file = mux.callRaw(`/api/v2/${FILES_API}/files/${endpoint}/read`, { target, input: pathKey }, signal);
    if (needsSheetWorker && !workerBlob) {
      const workerUrl =
        typeof location !== "undefined" && location.pathname.startsWith("/document/")
          ? "/document/assets/preview-sheet.js"
          : "/assets/preview-sheet.js";
      const parser = fetch(workerUrl, { signal }).then(response => {
        if (!response.ok) throw new Error(t("files.parserUnavailable"));
        return response.blob();
      });
      return Promise.all([file, parser]).then(([reply, worker]) => ({ reply, worker }));
    }
    return file.then(reply => ({ reply, worker: undefined as Blob | undefined }));
  }

  tree.addEventListener("pointerdown", event => {
    if (event.button !== 0 || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    const targetEl = event.target instanceof Element ? event.target : null;
    if (!targetEl || targetEl.closest("button[data-file-menu-path]")) return;
    const file = targetEl.closest<HTMLButtonElement>("button[value]");
    if (!file) return;
    const pathKey = file.value;
    if (selected?.path === pathKey || viewerPool.has(pathKey) || pendingPrefetch?.pathKey === pathKey) return;
    clearPendingPrefetch();
    const abort = new AbortController();
    const onLifetimeAbort = () => abort.abort();
    lifetime.signal.addEventListener("abort", onLifetimeAbort, { once: true });
    const name = file.dataset.fileName ?? file.textContent ?? "";
    const promise = Promise.resolve(observePreview(pathKey)).then(() => {
      abort.signal.throwIfAborted();
      return fetchPreviewPayload(pathKey, name, abort.signal);
    });
    promise.then(
      () => lifetime.signal.removeEventListener("abort", onLifetimeAbort),
      () => lifetime.signal.removeEventListener("abort", onLifetimeAbort),
    );
    const timer = setTimeout(() => {
      if (pendingPrefetch?.abort === abort) clearPendingPrefetch();
    }, 2_000);
    pendingPrefetch = { pathKey, abort, timer, promise };
  });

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
  });

  tree.addEventListener("contextmenu", event => {
    const targetEl = event.target instanceof Element ? event.target : null;
    const row = targetEl?.closest<HTMLElement>("[data-entry-path]");
    if (!row) return;
    event.preventDefault();
    contextMenu.open(
      { x: event.clientX, y: event.clientY, opener: row },
      buildActionsForEntry({
        path: row.dataset.entryPath!,
        name: row.dataset.entryName!,
        kind: (row.dataset.entryKind as TreeEntry["kind"]) ?? "file",
      }),
    );
  });

  function deliverToPreviewFrame(
    frame: HTMLIFrameElement,
    previewEntry: CachedPreview,
    status: HTMLElement,
    revealLayout: () => void,
    transferDirectly = false,
  ) {
    activePreview = previewEntry;
    if (!selected?.button) openInApp?.refresh();
    activeFrame = frame;
    if (/\.html?$/i.test(previewEntry.name)) {
      warmFrameTainted = true;
    }
    const payload = {
      name: previewEntry.name,
      pathKey: previewEntry.path,
      mime: previewEntry.mime,
      bytes: previewEntry.bytes,
      theme: doc.documentElement.dataset.theme,
      locale: localeStore.getSnapshot(),
      sheet: previewEntry.format,
      format: previewEntry.format,
      parser: previewEntry.format && SHEET_WORKER_FORMATS.has(previewEntry.format) ? workerBlob : undefined,
    };
    const reuseFrameCache = Boolean(previewEntry.transferredToFrame && previewEntry.bytes.byteLength === 0);
    const shouldTransfer =
      !reuseFrameCache &&
      (transferDirectly || previewEntry.bytes.byteLength >= 128 * 1024) &&
      previewEntry.bytes.byteLength > 0 &&
      previewEntry.bytes.byteOffset === 0 &&
      previewEntry.bytes.byteLength === previewEntry.bytes.buffer.byteLength;
    // Dispatch before parent layout/focus reveal so the out-of-process iframe decodes in parallel.
    if (reuseFrameCache) {
      frame.contentWindow?.postMessage({ ...payload, useFrameCache: true }, "*");
    } else if (shouldTransfer) {
      previewEntry.transferredToFrame = true;
      transferredPoolKeys.add(previewEntry.path);
      frame.contentWindow?.postMessage(payload, "*", [previewEntry.bytes.buffer]);
    } else {
      frame.contentWindow?.postMessage(payload, "*");
    }
    frame.title = previewEntry.name;
    clearViewerNotices();
    status.remove();
    viewer.hidden = false;
    frame.hidden = false;
    revealLayout();
  }

  async function open(file: WorkspaceFileSelection & {button?: HTMLButtonElement}, forceReload = false) {
    const replacing = Boolean(selected);
    const viewerWasHidden =
      viewer.hidden || doc.defaultView?.getComputedStyle(viewer).visibility === "hidden";
    const needsReveal = !replacing || viewerWasHidden;
    const sameFile = selected?.path === file.path;
    if (selected && !sameFile && !viewerPool.has(selected.path)) stopPreviewWatch(selected.path);
    selected?.button?.removeAttribute("aria-current");
    selected = file;
    if (!file.button) activePreview = undefined;
    file.button?.setAttribute("aria-current", "true");
    openInApp?.refresh();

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

    if (sameFile && !forceReload) {
      revealLayout();
      return;
    }
    readTask?.abort();
    delete viewer.dataset.previewPainted;
    if (warmFrameTainted) {
      teardownActiveFrame();
    }
    const {path: pathKey, name} = file;
    heading.textContent = name;
    heading.title = name;
    const status = doc.createElement("p");
    status.setAttribute("role", "status");
    status.textContent = t("files.loading");

    const { frame, ready: frameReady } = ensureWarmFrame();

    if (forceReload) {
      viewerPool.delete(pathKey);
      clearPendingPrefetch();
    }
    const cached = viewerPool.get(pathKey);
    const cachedNeedsWorker = Boolean(cached?.format && SHEET_WORKER_FORMATS.has(cached.format));
    if (cached && (!cachedNeedsWorker || workerBlob)) {
      const task = createBoundedPreviewTask(async signal => {
        await frameReady;
        if (signal.aborted) return;
        deliverToPreviewFrame(frame, cached, status, revealLayout, false);
      }, PREVIEW_DECODE_BOUNDS.timeoutMs, lifetime.signal);
      readTask = task;
      await task.promise.catch(() => {});
      return;
    }

    const joinedPrefetch = pendingPrefetch?.pathKey === pathKey ? pendingPrefetch : undefined;
    if (joinedPrefetch) {
      clearTimeout(joinedPrefetch.timer);
      pendingPrefetch = undefined;
    }

    let loadingTimer: ReturnType<typeof setTimeout> | undefined;
    const task = createBoundedPreviewTask(async signal => {
      const format = detectBinaryPreviewFormat(name);
      const isImage = !format && /\.(?:png|jpe?g|gif|webp|bmp|ico|svg)$/i.test(name);
      let payloadPromise: Promise<{
        reply: { jsonText?: string; jsonBytes: Uint8Array; binaryBytes: Uint8Array };
        worker?: Blob;
      }>;
      if (joinedPrefetch) {
        const forwardAbort = () => joinedPrefetch.abort.abort();
        signal.addEventListener("abort", forwardAbort, { once: true });
        payloadPromise = joinedPrefetch.promise.finally(() =>
          signal.removeEventListener("abort", forwardAbort),
        );
      } else {
        await observePreview(pathKey);
        if (signal.aborted) return;
        payloadPromise = fetchPreviewPayload(pathKey, name, signal);
      }
      const [payload] = await Promise.all([payloadPromise, frameReady]);
      if (payload.worker && !workerBlob) {
        workerBlob = payload.worker;
      }
      const reply = payload.reply;
      if (signal.aborted) return;
      const { jsonText, jsonBytes, binaryBytes } = reply;
      const mime: string =
        jsonText !== undefined ? JSON.parse(jsonText) : JSON.parse(new TextDecoder().decode(jsonBytes));
      const maxBytes = format
        ? PREVIEW_DECODE_BOUNDS.maxDocumentBytes
        : isImage || mime.startsWith("image/")
          ? PREVIEW_DECODE_BOUNDS.maxImageBytes
          : PREVIEW_DECODE_BOUNDS.maxTextBytes;
      const entry: CachedPreview = { name, path: pathKey, mime, bytes: binaryBytes, format };
      const cacheable = binaryBytes.byteLength <= maxBytes;
      if (cacheable) {
        viewerPool.set(pathKey, entry);
      }
      clearTimeout(loadingTimer);
      deliverToPreviewFrame(frame, entry, status, revealLayout, !cacheable);
    }, PREVIEW_DECODE_BOUNDS.timeoutMs, lifetime.signal);
    readTask = task;
    loadingTimer = setTimeout(() => {
      if (readTask !== task || lifetime.signal.aborted) return;
      revealLayout();
      resetActivePreview();
      viewer.hidden = false;
      viewer.prepend(status);
    }, 80);
    try {
      await task.promise;
    } catch (error) {
      clearTimeout(loadingTimer);
      if (readTask === task && !lifetime.signal.aborted) {
        task.abort();
        revealLayout();
        resetActivePreview();
        viewer.hidden = false;
        viewer.prepend(status);
        status.textContent = `${t("files.previewFailed")} ${error instanceof Error ? error.message : error}`;
      }
    } finally {
      clearTimeout(loadingTimer);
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
      file.addEventListener("dragstart", event => {
        const cached = viewerPool.get(path);
        transfers.beginDrag(
          {
            sessionId: target,
            path: workspacePathText(path) ?? "path_hex:" + path,
            name,
            mime: cached?.mime,
            bytes: cached?.bytes,
          },
          event.dataTransfer,
        );
      });
      file.addEventListener("dragend", () => transfers.cancel());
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
    if (!controller.localSessionWorkspace || !mux.connected) return;
    for (const dir of directories.values()) dir.observe();
    for (const key of viewerPool.keys()) {
      if (!previewWatches.get(key)?.active) viewerPool.delete(key);
    }
    if (selected && !previewWatches.get(selected.path)?.active) void open(selected, true);
  }

  function offerFileManager(localWorkspace: string) {
    syncFiles();
    localWorkspaceRoot = localWorkspace;
    const notice = doc.createElement("p");
    notice.setAttribute("role", "status");
    notice.hidden = true;
    preview.prepend(notice);
    const joinLocalTarget = () => {
      if (!localWorkspaceRoot) return null;
      if (!selected) return localWorkspaceRoot;
      if (!selected.button && activePreview?.path !== selected.path) return null;
      const rel = workspacePathText(selected.path);
      if (rel === null) return null;
      const base = localWorkspaceRoot.replace(/[/\\]+$/, "");
      return base + "/" + rel;
    };
    openInApp?.dispose();
    openInApp = mountOpenInAppButton({
      doc,
      mux,
      getTargetPath: joinLocalTarget,
      isLocalTarget: () => Boolean(localWorkspaceRoot),
      onStatus: message => {
        if (!message) {
          notice.hidden = true;
          notice.textContent = "";
        } else {
          notice.textContent = message;
          notice.hidden = false;
        }
      },
      signal: lifetime.signal,
    });
    closeInspector.before(openInApp.element);

    void mux.call<boolean>(`${DIRECTORY_PICKER_API}/desktop/1/read`, null, lifetime.signal).then(available => {
      if (!available || lifetime.signal.aborted) return;
      const reveal = button(t("files.fileManager"));
      reveal.className = "rsi-btn rsi-reveal-workspace";
      reveal.setAttribute("aria-label", t("files.revealWorkspace"));
      reveal.title = t("files.revealWorkspace") + "\n" + localWorkspace;
      reveal.onclick = async () => {
        if (reveal.hasAttribute("aria-disabled")) return;
        reveal.setAttribute("aria-disabled", "true");
        notice.hidden = true;
        try {
          await mux.call(`${DIRECTORY_PICKER_API}/reveal/1/mutation`, localWorkspace, lifetime.signal);
        } catch (error) {
          if (lifetime.signal.aborted) return;
          const uncertain = error instanceof MuxCallError && (error.kind === "outcome_unknown" ||
            (error.detail as { kind?: string } | null)?.kind === "reveal_unknown");
          notice.textContent = t(uncertain ? "files.revealUnknown" : "files.revealFailed");
          notice.hidden = false;
        } finally {
          reveal.removeAttribute("aria-disabled");
        }
      };
      openInApp?.element.before(reveal);
    }, () => {});
  }

  return {
    offerFileManager,
    sync: syncFiles,
    openFile: (file: WorkspaceFileSelection) => open(file, true),
    focusFiles() {
      showNavigator(true);
      search.focus();
    },
    getActivePreview: () => activePreview,
    dispose() {
      clearTimeout(pendingSearch);
      lookup?.abort();
      contextMenu.dispose();
      transfers.cancel();
      openInApp?.dispose();
      openInApp = undefined;
      lifetime.abort();
      clearPendingPrefetch();
      readTask?.abort();
      readTask = undefined;
      activePreview = undefined;
      teardownActiveFrame();
      viewerPool.clear();
      workerBlob = undefined;
      for (const watch of previewWatches.values()) watch.stop();
      previewWatches.clear();
      for (const dir of directories.values()) dir.dispose();
    },
  };
}
