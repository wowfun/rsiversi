import {
  PREVIEW_DECODE_BOUNDS,
  createBoundedPreviewTask,
  createViewerLruPool,
  type BoundedPreviewTask,
} from "../kernel/dockkit.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { createFileTypeIcon } from "../primitives/file-type-icon.ts";
import { createVirtualList, type VirtualListController } from "../primitives/virtual-list.ts";
import {
  copyImageBytes,
  createFileContextMenu,
  saveBytesToDisk,
  type FileActionItem,
} from "../features/files/file-actions.ts";
import { workspacePathHex, workspacePathText } from "../features/files/file-path.ts";
import { createFileTransferManager, type FileTransferManager } from "../features/files/file-drag.ts";
import {
  completeWorkspacePaths,
  DIRECTORY_PICKER_API,
  FILES_API,
  type WorkspaceDeleteResult,
  type WorkspaceFileMutationReceipt,
  type WorkspaceFileWatchEvent,
} from "../models/session-store.ts";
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

export interface WorkspaceFilesMutationHost {
  readonly canMutate: () => { allowed: boolean; reasonKey?: string };
  readonly createEntry: (
    path: string,
    kind: "file" | "directory",
    createParents?: boolean,
  ) => Promise<WorkspaceFileMutationReceipt | null>;
  readonly renameEntry: (
    from: string,
    to: string,
    replace?: boolean,
  ) => Promise<{ from: string; to: string; kind: "file" | "directory"; version: string | null } | null>;
  readonly deleteEntry: (path: string, recursive?: boolean) => Promise<WorkspaceDeleteResult>;
  readonly watchFiles?: (
    path: string,
    onChanges: (events: WorkspaceFileWatchEvent[], rescanRequired: boolean) => void,
  ) => () => void;
  readonly transfers?: FileTransferManager;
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

function joinRelPath(parent: string, leaf: string): string {
  const cleanLeaf = leaf.trim().replace(/^\/+/, "");
  if (!parent) return cleanLeaf;
  return `${parent.replace(/\/+$/, "")}/${cleanLeaf}`;
}

export function mountWorkspaceFiles(
  content: HTMLElement,
  closeInspector: HTMLButtonElement,
  mux: MuxClient,
  target: string,
  host?: WorkspaceFilesMutationHost,
  initialFile?: WorkspaceFileSelection,
) {
  const doc = content.ownerDocument;
  const lifetime = new AbortController();
  const contextMenu = createFileContextMenu(doc);
  const ownedTransfers = host?.transfers ? null : createFileTransferManager();
  const transfers = host?.transfers ?? ownedTransfers!;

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

  const newFileBtn = button("+");
  newFileBtn.title = t("files.newFile");
  newFileBtn.setAttribute("aria-label", t("files.newFile"));
  newFileBtn.dataset.fileToolbarAction = "new-file";

  const newFolderBtn = button("📁+");
  newFolderBtn.title = t("files.newFolder");
  newFolderBtn.setAttribute("aria-label", t("files.newFolder"));
  newFolderBtn.dataset.fileToolbarAction = "new-folder";

  navTop.append(search, newFileBtn, newFolderBtn);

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

  function clearPendingPrefetch(abortInFlight = false) {
    if (!pendingPrefetch) return;
    clearTimeout(pendingPrefetch.timer);
    if (abortInFlight) pendingPrefetch.abort.abort();
    pendingPrefetch = undefined;
  }
  let localWorkspaceRoot: string | null = null;
  let watchRefreshTimer: ReturnType<typeof setTimeout> | undefined;
  const viewerPool = createViewerLruPool<string, CachedPreview>(2);
  const transferredPoolKeys = new Set<string>();
  const directoryLists: VirtualListController<TreeEntry, "tree">[] = [];
  const reloaders = new Map<string, () => Promise<void>>();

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
    if (show && !reloaders.has("")) directory(browse, "");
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
      if (!host) return;
      confirmBtn.disabled = true;
      showActionStatus("");
      try {
        const res = await host.deleteEntry(relPath, isDirectory);
        closeInlinePrompt();
        if (res.ok) {
          viewerPool.delete(pathKey);
          if (selected?.path === pathKey) {
            closePreviewPane();
          }
          await refreshDirectories(new Set([parentDirOf(relPath)]));
        } else if (res.outcomeUnknown) {
          showActionStatus(t("files.deleteUnknown"));
          await refreshAllDirectories();
        } else {
          showActionStatus(
            `${t("files.actionFailed")} ${res.errorCode ?? ""}`.trim(),
          );
        }
      } catch (error) {
        closeInlinePrompt();
        const isUnknown =
          error instanceof MuxCallError &&
          (error.kind === "outcome_unknown" ||
            (error.detail as { code?: string } | null)?.code === "outcome_unknown");
        if (isUnknown) {
          showActionStatus(t("files.deleteUnknown"));
          await refreshAllDirectories();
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
    clearPendingPrefetch(true);
    if (selected) viewerPool.delete(selected.path);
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
    const mutPolicy = host?.canMutate() ?? { allowed: false, reasonKey: "files.readOnlyMutation" };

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
    if (host && path !== null) {
      const parent = entry.kind === "directory" ? path : parentDirOf(path);
      items.push({
        id: "new-file",
        label: t("files.newFile"),
        disabled: !mutPolicy.allowed,
        onSelect: () => {
          showNavigator(true);
          openInlinePrompt(
            t("files.namePrompt"),
            parent ? `${parent}/` : "",
            t("files.newFile"),
            async value => {
              await host.createEntry(joinRelPath("", value), "file", true);
              await refreshDirectories(new Set(["", parent, parentDirOf(value)]));
            },
          );
        },
      });
      items.push({
        id: "new-folder",
        label: t("files.newFolder"),
        disabled: !mutPolicy.allowed,
        onSelect: () => {
          showNavigator(true);
          openInlinePrompt(
            t("files.namePrompt"),
            parent ? `${parent}/` : "",
            t("files.newFolder"),
            async value => {
              await host.createEntry(joinRelPath("", value), "directory", true);
              await refreshDirectories(new Set(["", parent, parentDirOf(value)]));
            },
          );
        },
      });
      items.push({
        id: "rename",
        label: t("files.rename"),
        disabled: !mutPolicy.allowed,
        onSelect: () => {
          showNavigator(true);
          openInlinePrompt(
            t("files.renamePrompt"),
            path,
            t("files.rename"),
            async value => {
              await host.renameEntry(path, value, false);
              viewerPool.delete(entry.path);
              if (selected?.path === entry.path) closePreviewPane();
              await refreshDirectories(new Set(["", parent, parentDirOf(value)]));
            },
          );
        },
      });
      items.push({
        id: "delete",
        label: t("files.delete"),
        disabled: !mutPolicy.allowed,
        danger: true,
        onSelect: () => {
          showNavigator(true);
          openDeleteConfirm(path, entry.path, entry.kind === "directory");
        },
      });
    }
    return items;
  }

  function triggerToolbarCreate(kind: "file" | "directory") {
    if (!host) return;
    const policy = host.canMutate();
    if (!policy.allowed) {
      showActionStatus(t(policy.reasonKey ?? "files.readOnlyMutation"));
      return;
    }
    showActionStatus("");
    openInlinePrompt(
      t("files.namePrompt"),
      "",
      t(kind === "file" ? "files.newFile" : "files.newFolder"),
      async value => {
        await host.createEntry(joinRelPath("", value), kind, true);
        await refreshDirectories(new Set(["", parentDirOf(value)]));
      },
    );
  }

  newFileBtn.addEventListener("click", () => triggerToolbarCreate("file"));
  newFolderBtn.addEventListener("click", () => triggerToolbarCreate("directory"));
  if (!host) {
    newFileBtn.hidden = true;
    newFolderBtn.hidden = true;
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
    if (selected?.path === pathKey || viewerPool.get(pathKey) || pendingPrefetch?.pathKey === pathKey) return;
    clearPendingPrefetch(true);
    const abort = new AbortController();
    const onLifetimeAbort = () => abort.abort();
    lifetime.signal.addEventListener("abort", onLifetimeAbort, { once: true });
    const name = file.dataset.fileName ?? file.textContent ?? "";
    const promise = fetchPreviewPayload(pathKey, name, abort.signal);
    promise.then(
      () => lifetime.signal.removeEventListener("abort", onLifetimeAbort),
      () => lifetime.signal.removeEventListener("abort", onLifetimeAbort),
    );
    const timer = setTimeout(() => {
      if (pendingPrefetch?.abort === abort) clearPendingPrefetch(true);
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
      clearPendingPrefetch(true);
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
      details.addEventListener("toggle", function expand() {
        if (!details.open) return;
        details.removeEventListener("toggle", expand);
        directory(details, path);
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

  function appendEntry(list: HTMLElement, name: string, path: string, kind: TreeEntry["kind"]) {
    list.append(createEntryRow(name, path, kind));
  }

  function directory(container: HTMLElement, path: string) {
    const list = doc.createElement("ul");
    list.className = "rsi-file-list";
    const status = doc.createElement("p");
    status.setAttribute("role", "status");
    const more = button(t("files.more"));
    more.hidden = true;
    container.append(list, status, more);
    const loadedEntries: TreeEntry[] = [];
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
        if (existing) {
          const btn = existing.querySelector<HTMLButtonElement>("button[value]");
          if (btn) {
            if (selected?.path === entry.path) btn.setAttribute("aria-current", "true");
            else btn.removeAttribute("aria-current");
          }
          return existing;
        }
        return createEntryRow(entry.name, entry.path, entry.kind);
      },
    });
    directoryLists.push(dirList);
    let offset = 0;
    async function load(reset = false) {
      if (more.hasAttribute("aria-disabled")) return;
      more.setAttribute("aria-disabled", "true");
      if (reset) {
        offset = 0;
        loadedEntries.length = 0;
      }
      status.textContent = t("files.loading");
      try {
        const { body } = await mux.call<{ body: TreePage }>(
          `/api/v2/${FILES_API}/files/tree/1/read`,
          { target, input: { path, offset, maximum: 200 } }, lifetime.signal,
        );
        if (lifetime.signal.aborted) return;
        const prevOffset = offset;
        for (const entry of body.entries) {
          loadedEntries.push(entry);
        }
        dirList.update(loadedEntries, "tree");
        if (doc.activeElement === more) {
          if (loadedEntries.length > 0) {
            const targetIdx = Math.min(prevOffset, loadedEntries.length - 1);
            dirList.scrollToIndex(targetIdx, true);
          } else {
            (container.querySelector<HTMLElement>("summary") ?? closeInspector).focus();
          }
        }
        offset += body.entries.length;
        more.hidden = offset >= body.total || !body.entries.length;
        more.textContent = t("files.more");
        status.textContent = body.truncated ? t("files.truncated") : body.total ? "" : t("files.empty");
      } catch (error) {
        if (lifetime.signal.aborted) return;
        status.textContent = error instanceof Error ? error.message : String(error);
        more.textContent = t("files.retry");
        more.hidden = false;
      } finally {
        more.removeAttribute("aria-disabled");
      }
    }
    reloaders.set(path, () => load(true));
    more.addEventListener("click", () => void load(false));
    void load(false);
  }

  async function refreshDirectories(paths: ReadonlySet<string>) {
    const tasks: Promise<void>[] = [];
    for (const dirPath of paths) {
      const reload = reloaders.get(workspacePathHex(dirPath));
      if (reload) tasks.push(reload());
    }
    await Promise.allSettled(tasks);
  }

  async function refreshAllDirectories() {
    await Promise.allSettled(Array.from(reloaders.values(), fn => fn()));
  }

  if (initialFile) {
    showNavigator(false);
    void open(initialFile);
  } else {
    directory(browse, "");
  }

  // Start bounded live workspace watch for local sessions.
  let stopWatch: (() => void) | undefined;
  if (host?.watchFiles) {
    let pendingFullRescan = false;
    let dirtyDirs = new Set<string>();
    let dirtyPaths = new Set<string>();
    const flushWatch = () => {
      watchRefreshTimer = undefined;
      if (lifetime.signal.aborted) return;
      const full = pendingFullRescan;
      pendingFullRescan = false;
      const dirs = dirtyDirs;
      const paths = dirtyPaths;
      dirtyDirs = new Set();
      dirtyPaths = new Set();
      if (full) {
        viewerPool.clear();
        void refreshAllDirectories();
        if (selected && !viewer.hidden) {
          void open(selected, true);
        }
        return;
      }
      for (const p of paths) viewerPool.delete(p);
      if (dirs.size > 0) void refreshDirectories(dirs);
      if (selected && !viewer.hidden && paths.has(selected.path)) {
        void open(selected, true);
      }
    };
    stopWatch = host.watchFiles("", (events, rescanRequired) => {
      if (lifetime.signal.aborted) return;
      if (rescanRequired) {
        pendingFullRescan = true;
      } else {
        for (const ev of events) {
          dirtyPaths.add(workspacePathHex(ev.path));
          dirtyDirs.add(parentDirOf(ev.path));
          dirtyDirs.add("");
        }
      }
      if (!watchRefreshTimer) {
        watchRefreshTimer = setTimeout(flushWatch, 120);
      }
    });
  }

  let pendingSearch: ReturnType<typeof setTimeout> | undefined;
  let lookup: AbortController | undefined;
  function queryFiles(event: Event) {
    clearTimeout(pendingSearch);
    lookup?.abort();
    const query = search.value.trim();
    browse.hidden = Boolean(query);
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
        for (const item of body.items) appendEntry(matches, item.display_path, item.path, item.kind);
        searchStatus.textContent = body.incomplete ? t("files.truncated") : body.items.length ? "" : t("files.noMatches");
      } catch (error) {
        if (!request.signal.aborted) searchStatus.textContent = error instanceof Error ? error.message : String(error);
      }
    }, 150);
  }
  search.addEventListener("input", queryFiles);
  search.addEventListener("compositionend", queryFiles);

  function offerFileManager(localWorkspace: string) {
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
    openFile: (file: WorkspaceFileSelection) => open(file, true),
    focusFiles() {
      showNavigator(true);
      search.focus();
    },
    getActivePreview: () => activePreview,
    dispose() {
      clearTimeout(pendingSearch);
      clearTimeout(watchRefreshTimer);
      stopWatch?.();
      stopWatch = undefined;
      lookup?.abort();
      contextMenu.dispose();
      transfers.cancel();
      ownedTransfers?.dispose();
      openInApp?.dispose();
      openInApp = undefined;
      lifetime.abort();
      clearPendingPrefetch(true);
      readTask?.abort();
      readTask = undefined;
      activePreview = undefined;
      teardownActiveFrame();
      viewerPool.clear();
      workerBlob = undefined;
      reloaders.clear();
      for (const dirList of directoryLists) dirList.dispose();
      directoryLists.length = 0;
    },
  };
}
