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

import { completeWorkspacePaths, DIRECTORY_PICKER_API, FILES_API } from "../models/session-store.ts";
import { mountOpenInAppButton, type OpenInAppControl } from "../features/open-in-app/open-in-app.ts";

interface CachedPreview {
  name: string;
  mime: string;
  bytes: Uint8Array;
  sheet?: string;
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

export function mountWorkspaceFiles(
  content: HTMLElement, closeInspector: HTMLButtonElement, mux: MuxClient, target: string,
) {
  const doc = content.ownerDocument;
  const lifetime = new AbortController();
  const tree = doc.createElement("nav");
  tree.id = "rsi-file-navigator";
  tree.setAttribute("aria-label", t("files.navigator"));
  const search = doc.createElement("input");
  search.type = "search";
  search.className = "rsi-input";
  search.placeholder = t("files.find");
  search.setAttribute("aria-label", search.placeholder);
  search.autocomplete = "off";
  search.spellcheck = false;
  const browse = doc.createElement("div");
  const matches = doc.createElement("ul");
  matches.className = "rsi-file-list";
  const searchStatus = doc.createElement("p");
  searchStatus.setAttribute("role", "status");
  tree.append(search, browse, matches, searchStatus);
  const preview = doc.createElement("section");
  preview.className = "rsi-file-preview";
  content.append(preview);
  let readTask: BoundedPreviewTask<void> | undefined;
  let selected: HTMLButtonElement | undefined;
  let sheetParser: Blob | undefined;
  let openInApp: OpenInAppControl | undefined;
  let localWorkspaceRoot: string | null = null;
  const viewerPool = createViewerLruPool<string, CachedPreview>(2);
  const directoryLists: VirtualListController<TreeEntry, "tree">[] = [];

  function teardownActiveFrame() {
    for (const frame of viewer.querySelectorAll("iframe")) {
      frame.src = "about:blank";
      frame.remove();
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
  const back = button(t("files.close"));
  const toggle = button(t("files.navigator"));
  toggle.setAttribute("aria-controls", tree.id);
  toggle.setAttribute("aria-expanded", "false");
  toolbar.append(heading, toggle, back);
  toolbar.hidden = true;
  const layout = doc.createElement("div");
  layout.className = "rsi-file-layout";
  const viewer = doc.createElement("div");
  viewer.className = "rsi-file-viewer";
  viewer.hidden = true;
  layout.append(viewer, tree);
  preview.append(toolbar, layout);

  function showNavigator(show: boolean) {
    tree.hidden = !show;
    toggle.setAttribute("aria-expanded", String(show));
    layout.classList.toggle("is-browsing", show);
  }
  function focusSelection() {
    selected?.focus();
    if (doc.activeElement !== selected) search.focus();
  }
  toggle.addEventListener("click", () => {
    showNavigator(Boolean(tree.hidden));
    if (!tree.hidden) focusSelection();
  });
  tree.addEventListener("keydown", event => {
    if (event.key !== "Escape" || event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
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
  back.addEventListener("click", () => {
    readTask?.abort();
    readTask = undefined;
    if (selected) viewerPool.delete(selected.value);
    teardownActiveFrame();
    viewer.replaceChildren();
    viewer.hidden = true;
    toolbar.hidden = true;
    showNavigator(true);
    selected?.removeAttribute("aria-current");
    focusSelection();
    selected = undefined;
  });

  tree.addEventListener("click", event => {
    const file = event.target instanceof Element ? event.target.closest<HTMLButtonElement>("button[value]") : null;
    if (file) void open(file);
  });

  function mountPreviewFrame(previewEntry: CachedPreview, status: HTMLElement) {
    teardownActiveFrame();
    const frame = doc.createElement("iframe");
    frame.title = previewEntry.name;
    frame.setAttribute("sandbox", "allow-scripts");
    const transferCopy = previewEntry.bytes.slice();
    frame.addEventListener("load", () => {
      frame.contentWindow?.postMessage({
        name: previewEntry.name,
        mime: previewEntry.mime,
        bytes: transferCopy,
        theme: doc.documentElement.dataset.theme,
        locale: localeStore.getSnapshot(),
        sheet: previewEntry.sheet,
        parser: previewEntry.sheet ? sheetParser : undefined,
      }, "*", [transferCopy.buffer]);
    }, { once: true });
    frame.src = "/preview-local.html";
    status.replaceWith(frame);
  }

  async function open(opener: HTMLButtonElement) {
    const replacing = Boolean(selected);
    // Where the navigator covers the preview, selecting a row reveals the file.
    if (!replacing || !viewer.getClientRects().length) {
      showNavigator(false);
      toolbar.hidden = false;
      toggle.focus();
    }
    const sameFile = selected?.value === opener.value;
    selected?.removeAttribute("aria-current");
    selected = opener;
    selected.setAttribute("aria-current", "true");
    openInApp?.refresh();
    if (sameFile) return;
    readTask?.abort();
    teardownActiveFrame();
    viewer.hidden = false;
    const pathKey = opener.value;
    const name = opener.dataset.fileName ?? opener.textContent ?? "";
    heading.textContent = name;
    heading.title = name;
    const status = doc.createElement("p");
    status.setAttribute("role", "status");
    status.textContent = t("files.loading");
    viewer.replaceChildren(status);

    const cached = viewerPool.get(pathKey);
    if (cached && (!cached.sheet || sheetParser)) {
      mountPreviewFrame(cached, status);
      return;
    }

    const task = createBoundedPreviewTask(async signal => {
      const sheet = /\.(csv|tsv|xls|xlsx)$/i.exec(name)?.[1]?.toLowerCase();
      const isImage = !sheet && /\.(?:png|jpe?g|gif|webp|bmp|ico|svg)$/i.test(name);
      let endpoint = "document/2";
      if (sheet) endpoint = "workspace-body/1";
      else if (isImage) endpoint = "image/2";
      const file = mux.callRaw(`/api/v2/${FILES_API}/files/${endpoint}/read`, { target, input: pathKey }, signal);
      let reply;
      if (sheet && !sheetParser) {
        const sheetUrl =
          typeof location !== "undefined" && location.pathname.startsWith("/document/")
            ? "/document/assets/preview-sheet.js"
            : "/assets/preview-sheet.js";
        const parser = fetch(sheetUrl, { signal }).then(response => {
          if (!response.ok) throw new Error(t("files.parserUnavailable"));
          return response.blob();
        });
        [reply, sheetParser] = await Promise.all([file, parser]);
      } else {
        reply = await file;
      }
      if (signal.aborted) return;
      const { jsonText, jsonBytes, binaryBytes } = reply;
      const mime: string =
        jsonText !== undefined ? JSON.parse(jsonText) : JSON.parse(new TextDecoder().decode(jsonBytes));
      const maxBytes = sheet
        ? PREVIEW_DECODE_BOUNDS.maxSpreadsheetBytes
        : isImage || mime.startsWith("image/")
          ? PREVIEW_DECODE_BOUNDS.maxImageBytes
          : PREVIEW_DECODE_BOUNDS.maxTextBytes;
      const entry: CachedPreview = { name, mime, bytes: binaryBytes, sheet };
      if (binaryBytes.byteLength <= maxBytes) {
        viewerPool.set(pathKey, entry);
      }
      mountPreviewFrame(entry, status);
    }, PREVIEW_DECODE_BOUNDS.timeoutMs, lifetime.signal);
    readTask = task;
    try {
      await task.promise;
    } catch (error) {
      if (readTask === task && !lifetime.signal.aborted) {
        task.abort();
        status.textContent = `${t("files.previewFailed")} ${error instanceof Error ? error.message : error}`;
      }
    }
  }

  function createEntryRow(name: string, path: string, kind: TreeEntry["kind"]): HTMLLIElement {
    const row = doc.createElement("li");
    if (kind === "directory") {
      const details = doc.createElement("details");
      const summary = doc.createElement("summary");
      summary.append(createFileTypeIcon(doc, { kind: "folder", size: 16 }), doc.createTextNode(name));
      details.append(summary);
      details.addEventListener("toggle", function expand() {
        if (!details.open) return;
        details.removeEventListener("toggle", expand);
        directory(details, path);
      });
      row.append(details);
    } else {
      const file = doc.createElement("button");
      file.type = "button";
      file.className = "rsi-btn-ghost";
      file.value = path;
      file.dataset.fileName = name;
      if (selected?.value === path) file.setAttribute("aria-current", "true");
      file.append(createFileTypeIcon(doc, { path, size: 16 }), doc.createTextNode(name));
      row.append(file);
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
            if (selected?.value === entry.path) btn.setAttribute("aria-current", "true");
            else btn.removeAttribute("aria-current");
          }
          return existing;
        }
        return createEntryRow(entry.name, entry.path, entry.kind);
      },
    });
    directoryLists.push(dirList);
    let offset = 0;
    async function load() {
      if (more.hasAttribute("aria-disabled")) return;
      more.setAttribute("aria-disabled", "true");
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
    more.addEventListener("click", () => void load());
    void load();
  }
  directory(browse, "");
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
      if (selected && !browse.contains(selected)) {
        const row = browse.querySelector<HTMLButtonElement>(`button[value="${CSS.escape(selected.value)}"]`);
        if (row) {
          selected = row;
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
        const {body} = await completeWorkspacePaths(mux, target, query, request.signal);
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
      const rel = selected?.value;
      if (!rel) return localWorkspaceRoot;
      const base = localWorkspaceRoot.replace(/[/\\]+$/, "");
      return `${base}/${rel.replace(/^[/\\]+/, "")}`;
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
            (error.detail as {kind?: string} | null)?.kind === "reveal_unknown");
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
    focusFiles() {
      showNavigator(true);
      search.focus();
    },
    dispose() {
      clearTimeout(pendingSearch);
      lookup?.abort();
      openInApp?.dispose();
      openInApp = undefined;
      lifetime.abort();
      readTask?.abort();
      readTask = undefined;
      teardownActiveFrame();
      viewerPool.clear();
      sheetParser = undefined;
      for (const dirList of directoryLists) dirList.dispose();
      directoryLists.length = 0;
    },
  };
}
