import { t } from "../kernel/i18n.ts";
import { MuxCallError } from "../kernel/mux-client.ts";
import type { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import type { SlotAuthorityHandle, SlotRegistry } from "../kernel/slots.ts";
import type { CreatedDirectory, DirectoryListing, WorkbenchController, WorkspaceLocation } from "../models/session-store.ts";
import { icon } from "../primitives/icon.ts";
import { slotList } from "./slot-list.ts";

const SLOW_SCAN_DELAY_MS = 300;
const PARENT_LEG_WAIT_MS = 200;
const DRAFT_PREVIEW_DEBOUNCE_MS = 250;

interface CrumbEntry {
  readonly name: string;
  readonly path: string;
}

type ListingEntry = DirectoryListing["entries"][number];

function separatorOf(listing: DirectoryListing, homePath: string | null): "\\" | "/" {
  const anchor = homePath ?? listing.path;
  return anchor.includes("\\") ? "\\" : "/";
}

function levelDirectory(listing: DirectoryListing, homePath: string | null): string {
  const sep = separatorOf(listing, homePath);
  return listing.path.endsWith(sep) ? listing.path : `${listing.path}${sep}`;
}

function fullCrumbs(listing: DirectoryListing, homePath: string | null): CrumbEntry[] {
  const sep = separatorOf(listing, homePath);
  let at = listing.path.startsWith("/")
    ? "/"
    : listing.path.length >= 3 && listing.path[1] === ":"
      ? listing.path.slice(0, 3)
      : listing.path;
  const crumbs: CrumbEntry[] = [{ name: at, path: at }];
  for (const part of listing.breadcrumbs) {
    at += (at.endsWith("/") || at.endsWith("\\") ? "" : sep) + part;
    crumbs.push({ name: part, path: at });
  }
  return crumbs;
}

function displayCrumbs(listing: DirectoryListing, homePath: string | null, homeLabel: string): CrumbEntry[] {
  const all = fullCrumbs(listing, homePath);
  if (!homePath) return all;
  const sep = separatorOf(listing, homePath);
  const fold = (value: string) => (sep === "\\" ? value.toLowerCase() : value);
  const homeIndex = all.findIndex(crumb => fold(crumb.path) === fold(homePath));
  if (homeIndex === -1) return all;
  return [{ name: homeLabel, path: homePath }, ...all.slice(homeIndex + 1)];
}

function draftDirectory(listing: DirectoryListing, homePath: string | null, draft: string): string | null {
  const cut = separatorOf(listing, homePath) === "\\"
    ? Math.max(draft.lastIndexOf("\\"), draft.lastIndexOf("/"))
    : draft.lastIndexOf("/");
  return cut === -1 ? null : draft.slice(0, cut + 1);
}

interface ScannedDirectory {
  readonly directory: string;
  readonly landed: string;
}

function readDraft(
  listing: DirectoryListing,
  homePath: string | null,
  draft: string,
  scanned: ScannedDirectory | null,
): { directory: string | null; tail: string | null } {
  const directory = draftDirectory(listing, homePath, draft);
  if (directory === null) return { directory: null, tail: null };
  const answers = directory === levelDirectory(listing, homePath) ||
    (scanned !== null && scanned.directory === directory && scanned.landed === listing.path);
  return { directory, tail: answers ? draft.slice(directory.length) : null };
}

function visibleEntries(
  entries: readonly ListingEntry[],
  selectedPath: string | null,
  showHidden: boolean,
  filterPrefix: string | null,
): ListingEntry[] {
  const needle = filterPrefix === null ? "" : filterPrefix.toLowerCase();
  const displayable = (entry: ListingEntry) => showHidden || !entry.hidden || needle.startsWith(".");
  const matches = (entry: ListingEntry) => displayable(entry) && entry.name.toLowerCase().startsWith(needle);
  const narrowing = needle !== "" && entries.some(matches);
  return entries.filter(entry => {
    if (entry.path === selectedPath) return true;
    if (narrowing) return matches(entry);
    return showHidden || !entry.hidden;
  });
}

function failureText(error: unknown): string {
  if (error instanceof MuxCallError) {
    const detail = error.detail as { message?: string } | undefined;
    if (typeof detail?.message === "string" && detail.message) return detail.message;
  }
  return error instanceof Error ? error.message : String(error);
}

export function workspaceHeaderActions(root: HTMLElement, controller: WorkbenchController,
  slots: SlotRegistry, startSession: (workspace: string) => void, choose: () => HTMLDialogElement | undefined) {
  const doc = root.ownerDocument;
  const group = doc.createElement("fieldset");
  const add = doc.createElement("button");
  add.type = "button";
  add.className = "rsi-btn";
  add.dataset.action = "add-workspace";
  add.append(icon(doc, "folder-plus"));
  add.onclick = open;
  const extras = doc.createElement("div");
  group.append(add, extras);

  function open() {
    if (group.disabled) return;
    group.disabled = true;
    const dialog = choose();
    if (!dialog) {
      group.disabled = false;
      return;
    }
    // Enable the opener before the dialog restores focus.
    dialog.addEventListener("close", () => { group.disabled = false; }, {capture:true, once:true});
  }

  function showFailure(message: string) {
    const dialog = doc.createElement("dialog");
    dialog.setAttribute("role", "alertdialog");
    dialog.setAttribute("aria-label", t("workspace.add"));
    dialog.className = "rsi-workspace-picker rsi-workspace-failure-dialog";
    const body = doc.createElement("p");
    body.id = "rsi-workspace-failure";
    body.textContent = message;
    dialog.setAttribute("aria-describedby", body.id);
    const close = doc.createElement("button");
    close.type = "button";
    close.className = "rsi-btn";
    close.textContent = t("settings.close");
    close.onclick = () => dialog.close();
    dialog.append(body, close);
    dialog.onclose = () => {
      dialog.remove();
      if (doc.activeElement === doc.body) add.focus();
    };
    root.append(dialog);
    dialog.showModal();
  }

  const showActions = slotList<true>(extras, slots, "sidebar.workspaces.header.action", (item, host) =>
    slots.mountContribution(item, host, `workspace-action:${item.pluginId}:${item.id}`, isActionValid => ({
      get busy() { return group.disabled; },
      async addWorkspace(path: string) {
        if (!isActionValid() || group.disabled) return false;
        group.disabled = true;
        try {
          const workspace = await controller.registerWorkspace({kind:"local"}, path);
          if (!isActionValid()) return false;
          startSession(workspace);
          return true;
        } catch (error) {
          if (isActionValid()) showFailure(error instanceof Error ? error.message : String(error));
          return false;
        } finally {
          group.disabled = false;
        }
      },
    }), "root"), {focusOnRemoval:() => add.focus()});

  return {
    group, add, open,
    show(visible: boolean) {
      showActions(visible ? true : undefined);
    },
  };
}

export function openWorkspacePicker(
  root: HTMLElement,
  controller: WorkbenchController,
  conversation: "recent" | "blank" | "create" | ((id: string) => void) |
    { location: WorkspaceLocation; sshName?: string; pickFolder(path: string): void },
  bridge: DesktopBridgeClient,
  slots: SlotRegistry,
  owner: SlotAuthorityHandle | undefined,
  title = t("workspace.browserTitle"),
) {
  const doc = root.ownerDocument;
  const opener = doc.activeElement;
  const picking = typeof conversation === "object" ? conversation : undefined;
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-workspace-picker";
  dialog.setAttribute("aria-labelledby", "rsi-workspace-heading");

  // Dialog-level chrome kept visible whenever a plugin overrides `directory.browser`
  // (hidden while the built-in directory view owns its own header/footer/error region).
  const pluginHeader = doc.createElement("div");
  pluginHeader.className = "rsi-dir-header rsi-dir-plugin-header";
  const pluginHeading = doc.createElement("h2");
  pluginHeading.id = "rsi-workspace-heading";
  pluginHeading.className = "rsi-dir-title";
  pluginHeading.textContent = title;
  const pluginCancel = doc.createElement("button");
  pluginCancel.type = "button";
  pluginCancel.className = "rsi-btn";
  pluginCancel.textContent = t("common.cancel");
  pluginCancel.onclick = () => { if (!busy) dialog.close(); };
  const pluginTitleRow = doc.createElement("div");
  pluginTitleRow.className = "rsi-dir-title-row";
  pluginTitleRow.append(pluginHeading, pluginCancel);
  const pluginError = doc.createElement("p");
  pluginError.className = "rsi-dir-error";
  pluginError.setAttribute("role", "alert");
  pluginError.hidden = true;
  pluginHeader.append(pluginTitleRow, pluginError);

  const outlet = doc.createElement("fieldset");
  outlet.className = "rsi-dir-outlet";
  dialog.append(pluginHeader, outlet);
  root.append(dialog);

  let busy = false;
  let manual: ReturnType<typeof directoryBrowserView> | undefined;

  function syncPluginChrome(manualMounted: boolean) {
    if (manualMounted) {
      pluginHeading.removeAttribute("id");
      pluginError.hidden = true;
      pluginError.textContent = "";
      pluginHeader.remove();
    } else {
      pluginHeading.id = "rsi-workspace-heading";
      pluginHeader.hidden = false;
      if (!pluginHeader.isConnected) dialog.prepend(pluginHeader);
    }
  }

  function showDialogError(message: string) {
    if (manual) {
      manual.showError(message);
    } else {
      pluginError.textContent = message;
      pluginError.hidden = !message;
    }
  }

  async function register(location: WorkspaceLocation, path: string, live: () => boolean, sshName?: string) {
    if (busy || !live()) return;
    if (typeof conversation === "object") {
      conversation.pickFolder(path);
      dialog.close();
      return;
    }
    busy = true;
    outlet.disabled = true;
    pluginCancel.disabled = true;
    manual?.setBusy(true);
    manual?.abort();
    try {
      const id = await controller.registerWorkspace(location, path, sshName);
      if (!live()) return;
      if (typeof conversation === "function") conversation(id);
      else controller.selectWorkspace(id, conversation === "recent" ? "recent" : "blank");
      dialog.close();
      if (conversation === "create") await controller.startNewSession(id);
    } catch (error) {
      if (live()) showDialogError(failureText(error));
    } finally {
      busy = false;
      outlet.disabled = false;
      pluginCancel.disabled = false;
      manual?.setBusy(false);
    }
  }

  function directoryBrowserView(parentHost: HTMLElement) {
    const scope = doc.createElement("div");
    scope.className = "rsi-dir-scope";

    // Header: title + compact Local/SSH switcher on top, unified breadcrumb / path-edit bar below.
    const header = doc.createElement("div");
    header.className = "rsi-dir-header";
    const titleRow = doc.createElement("div");
    titleRow.className = "rsi-dir-title-row";
    const heading = doc.createElement("h2");
    heading.id = "rsi-workspace-heading";
    heading.className = "rsi-dir-title";
    heading.textContent = title;

    const locationBar = doc.createElement("div");
    locationBar.className = "rsi-dir-location-bar";
    const location = doc.createElement("select");
    location.className = "rsi-dir-location-select";
    location.setAttribute("aria-label", t("workspace.location"));
    for (const [value, label] of [["local", t("workspace.local")], ["ssh", "SSH"]] as const) {
      const option = doc.createElement("option");
      option.value = value;
      option.textContent = label;
      location.append(option);
    }
    const sshTarget = doc.createElement("select");
    sshTarget.name = "sshTarget";
    sshTarget.className = "rsi-dir-ssh-target";
    sshTarget.setAttribute("aria-label", t("workspace.target"));
    if (picking) {
      location.value = picking.location.kind;
      locationBar.textContent = picking.location.kind === "ssh" ? picking.sshName ?? picking.location.target : t("workspace.local");
    } else locationBar.append(location);
    titleRow.append(heading, locationBar);

    const crumbBar = doc.createElement("div");
    crumbBar.className = "rsi-dir-crumb-bar";
    header.append(titleRow, crumbBar);

    // Content host (slots mount inside here).
    const browserHost = doc.createElement("div");
    browserHost.className = "rsi-directory-browser";

    const footer = doc.createElement("div");
    footer.className = "rsi-dir-footer-bar";
    const newFolderBtn = doc.createElement("button");
    newFolderBtn.type = "button";
    newFolderBtn.className = "rsi-btn rsi-dir-new-folder";
    newFolderBtn.append(icon(doc, "plus"), doc.createTextNode(t("files.newFolder")));
    const showHiddenBtn = doc.createElement("button");
    showHiddenBtn.type = "button";
    showHiddenBtn.className = "rsi-dir-show-hidden";
    showHiddenBtn.setAttribute("aria-pressed", "false");
    const showHiddenLabel = doc.createElement("span");
    showHiddenLabel.textContent = t("workspace.showHidden");
    const showHiddenCheck = icon(doc, "check");
    showHiddenCheck.classList.add("rsi-dir-show-hidden-check");
    showHiddenCheck.style.display = "none";
    showHiddenBtn.append(showHiddenLabel, showHiddenCheck);
    const nativeSlotHost = doc.createElement("span");
    nativeSlotHost.className = "rsi-dir-native-slot";
    const actions = doc.createElement("div");
    actions.className = "rsi-dir-footer-actions";
    const cancelBtn = doc.createElement("button");
    cancelBtn.type = "button";
    cancelBtn.className = "rsi-btn rsi-dir-footer-action";
    cancelBtn.textContent = t("common.cancel");
    const openBtn = doc.createElement("button");
    openBtn.type = "button";
    openBtn.className = "rsi-btn rsi-btn-primary rsi-dir-footer-action";
    openBtn.textContent = t("workspace.open");
    actions.append(cancelBtn, openBtn);
    footer.append(newFolderBtn, showHiddenBtn, nativeSlotHost, actions);

    scope.append(header, browserHost, footer);
    parentHost.append(scope);

    // Miller browser state.
    let parentListing: DirectoryListing | null = null;
    let selectedEntry: ListingEntry | null = null;
    let childListing: DirectoryListing | null = null;
    let homePath: string | null = null;
    let listingUnsupported = false;
    let manualTypedPath: string | null = null;
    let loading = false;
    let slowScan = false;
    let slowScanTimer: ReturnType<typeof setTimeout> | undefined;
    let draftTimer: ReturnType<typeof setTimeout> | undefined;
    let parentWaitTimer: ReturnType<typeof setTimeout> | undefined;
    let errorMessage: string | null = null;
    let pathDraft: string | null = null;
    let showHidden = false;
    let nestedDialogOpen = false;
    let requestSeq = 0;
    let scanController: AbortController | null = null;
    let scanned: ScannedDirectory | null = null;
    let previewSuspended = false;
    let composing = false;
    let releaseNative: (() => void) | undefined;
    let millerRow: HTMLDivElement | undefined;
    let loadingFloat: HTMLDivElement | undefined;
    let truncatedEl: HTMLDivElement | undefined;
    let errorEl: HTMLDivElement | undefined;
    let pathInput: HTMLInputElement | undefined;

    const live = () => dialog.open && scope.isConnected;
    const needsTarget = () => !picking && location.value === "ssh" && !sshTarget.value;
    const selectedLocation = (): WorkspaceLocation => picking?.location ?? (location.value === "ssh"
      ? { kind: "ssh", target: sshTarget.value }
      : { kind: "local" });
    const currentTargetPath = () =>
      selectedEntry?.path ??
      parentListing?.path ??
      manualTypedPath ??
      (listingUnsupported && pathDraft?.trim() ? pathDraft.trim() : null);
    const currentTargetName = () => {
      if (selectedEntry) return selectedEntry.name;
      if (!parentListing) return "";
      const crumbs = displayCrumbs(parentListing, homePath, t("workspace.home"));
      return crumbs.at(-1)?.name ?? parentListing.path;
    };

    function clearTimers() {
      if (slowScanTimer !== undefined) { clearTimeout(slowScanTimer); slowScanTimer = undefined; }
      if (draftTimer !== undefined) { clearTimeout(draftTimer); draftTimer = undefined; }
      if (parentWaitTimer !== undefined) { clearTimeout(parentWaitTimer); parentWaitTimer = undefined; }
    }

    function supersede(): number {
      scanController?.abort();
      scanController = null;
      if (parentWaitTimer !== undefined) { clearTimeout(parentWaitTimer); parentWaitTimer = undefined; }
      return ++requestSeq;
    }

    function restartSlowScanWindow() {
      slowScan = false;
      if (slowScanTimer !== undefined) clearTimeout(slowScanTimer);
      slowScanTimer = setTimeout(() => {
        if (!loading || !live()) return;
        slowScan = true;
        renderChrome();
      }, SLOW_SCAN_DELAY_MS);
    }

    function finishLoading() {
      loading = false;
      slowScan = false;
      if (slowScanTimer !== undefined) { clearTimeout(slowScanTimer); slowScanTimer = undefined; }
    }

    function listLevel(path: string | null, signal: AbortSignal): Promise<DirectoryListing> {
      return controller.browseWorkspace(selectedLocation(), path, signal);
    }

    function launchListing(path: string | undefined): { seq: number; scan: Promise<DirectoryListing> } {
      const seq = supersede();
      const abort = new AbortController();
      scanController = abort;
      loading = true;
      restartSlowScanWindow();
      return { seq, scan: listLevel(path ?? null, abort.signal) };
    }

    function continueScan(path: string): Promise<DirectoryListing> {
      const abort = new AbortController();
      scanController = abort;
      restartSlowScanWindow();
      return listLevel(path, abort.signal);
    }

    function land(path: string | undefined, opts: { closeEditor: boolean; announce: boolean }) {
      if (!live() || busy) return;
      if (needsTarget()) return;
      const { seq, scan } = launchListing(path);
      if (opts.announce) errorMessage = null;
      renderChrome();
      const settle = (focusEditorOnDrop: boolean) => {
        finishLoading();
        if (opts.closeEditor) {
          pathDraft = null;
          render();
          if (doc.activeElement === doc.body) editZoneBtn.focus();
          return;
        }
        errorMessage = null;
        renderPanesAndStatus();
        renderFooter();
        if (focusEditorOnDrop && doc.activeElement === doc.body) pathInput?.focus();
      };
      void scan.then(target => {
        if (seq !== requestSeq || !live()) return;
        listingUnsupported = false;
        manualTypedPath = null;
        if (path === undefined && homePath === null) homePath = target.path;
        if (!opts.closeEditor && path !== undefined) scanned = { directory: path, landed: target.path };
        let committed = false;
        const landSingle = () => {
          if (committed || seq !== requestSeq || !live()) return;
          committed = true;
          if (parentWaitTimer !== undefined) { clearTimeout(parentWaitTimer); parentWaitTimer = undefined; }
          scanController?.abort();
          scanController = null;
          parentListing = target;
          selectedEntry = null;
          childListing = null;
          settle(!opts.closeEditor);
        };
        const collapsed = displayCrumbs(target, homePath, t("workspace.home"));
        if (collapsed.length < 2) { landSingle(); return; }
        const all = fullCrumbs(target, homePath);
        const parentCrumb = all.at(-2);
        if (!parentCrumb) { landSingle(); return; }
        void continueScan(parentCrumb.path).then(parentLevel => {
          if (committed || seq !== requestSeq || !live()) return;
          const sep = separatorOf(parentLevel, homePath);
          const fold = (value: string) => (sep === "\\" ? value.toLowerCase() : value);
          const match = parentLevel.entries.find(entry => fold(entry.path) === fold(target.path));
          if (!match) { landSingle(); return; }
          committed = true;
          if (parentWaitTimer !== undefined) { clearTimeout(parentWaitTimer); parentWaitTimer = undefined; }
          parentListing = parentLevel;
          selectedEntry = match;
          childListing = target;
          settle(!opts.closeEditor);
        }, () => { landSingle(); });
        if (opts.closeEditor) {
          parentWaitTimer = setTimeout(landSingle, PARENT_LEG_WAIT_MS);
        }
      }, reason => {
        if (seq !== requestSeq || !live()) return;
        finishLoading();
        const isUnsupported =
          reason instanceof MuxCallError &&
          reason.kind === "domain" &&
          (reason.message.includes("unsupported") ||
            (reason.detail as { code?: string; kind?: string } | null)?.code === "unsupported" ||
            (reason.detail as { code?: string; kind?: string } | null)?.kind === "unsupported");
        if (isUnsupported) {
          listingUnsupported = true;
          if (path !== undefined && path.trim()) {
            manualTypedPath = path.trim();
            if (opts.closeEditor) pathDraft = null;
          }
          errorMessage = null;
          render();
          return;
        }
        if (opts.announce) errorMessage = failureText(reason);
        renderChrome();
      });
    }

    function navigate(path?: string) {
      land(path, { closeEditor: true, announce: true });
    }

    function selectEntry(entry: ListingEntry) {
      if (!live() || busy || nestedDialogOpen) return;
      const shouldRestoreFocus = pathDraft !== null || Boolean(millerRow?.contains(doc.activeElement));
      const { seq, scan } = launchListing(entry.path);
      pathDraft = null;
      selectedEntry = entry;
      childListing = null;
      errorMessage = null;
      render();
      const focusSelectedRow = () => {
        millerRow?.querySelector<HTMLButtonElement>('button[aria-current="true"]')?.focus();
      };
      if (shouldRestoreFocus || doc.activeElement === doc.body) focusSelectedRow();
      void scan.then(next => {
        if (seq !== requestSeq || !live()) return;
        childListing = next;
        finishLoading();
        // Selecting the parent row already mounted its column and divider.
        // The still-current scan only adds children to their right.
        renderCrumbBar();
        millerRow?.append(buildColumn(next, null, null, advanceEntry));
        renderChrome();
        if (doc.activeElement === doc.body) focusSelectedRow();
        if (millerRow) millerRow.scrollLeft = millerRow.scrollWidth;
      }, reason => {
        if (seq !== requestSeq || !live()) return;
        finishLoading();
        errorMessage = failureText(reason);
        selectedEntry = null;
        render();
        if (doc.activeElement === doc.body) editZoneBtn.focus();
      });
    }

    function advanceEntry(entry: ListingEntry) {
      if (!childListing) return;
      parentListing = childListing;
      selectEntry(entry);
    }

    function cancelPathEdit(refocusZone = false) {
      supersede();
      finishLoading();
      pathDraft = null;
      errorMessage = null;
      if (childListing === null) selectedEntry = null;
      render();
      if (refocusZone) editZoneBtn.focus();
      if (parentListing === null && location.value === "local") navigate();
    }

    function scheduleDraftPreview() {
      if (draftTimer !== undefined) clearTimeout(draftTimer);
      if (pathDraft === null) return;
      const snapshot = pathDraft;
      draftTimer = setTimeout(() => {
        draftTimer = undefined;
        if (previewSuspended || pathDraft !== snapshot || !live()) return;
        const activeLevel = childListing ?? parentListing;
        if (!activeLevel) return;
        const { directory, tail } = readDraft(activeLevel, homePath, snapshot, scanned);
        if (directory === null || tail !== null) return;
        land(directory, { closeEditor: false, announce: false });
      }, DRAFT_PREVIEW_DEBOUNCE_MS);
    }

    function buildColumn(
      listing: DirectoryListing,
      selectedPath: string | null,
      filterPrefix: string | null,
      onPick: (entry: ListingEntry) => void,
    ): HTMLDivElement {
      const col = doc.createElement("div");
      col.className = "rsi-directory-list";
      col.setAttribute("role", "list");
      col.setAttribute("aria-label", listing.path);
      const visible = visibleEntries(listing.entries, selectedPath, showHidden, filterPrefix);
      const inert = busy || nestedDialogOpen;
      if (visible.length === 0) {
        const empty = doc.createElement("p");
        empty.className = "rsi-dir-empty";
        empty.setAttribute("role", "status");
        empty.textContent = t("workspace.noFolders");
        col.append(empty);
        return col;
      }
      for (const entry of visible) {
        const seat = doc.createElement("span");
        seat.className = "rsi-dir-row-seat";
        seat.setAttribute("role", "listitem");
        const row = doc.createElement("button");
        row.type = "button";
        const isSelected = entry.path === selectedPath;
        row.className = isSelected ? "rsi-dir-row is-selected" : "rsi-dir-row";
        row.value = entry.path;
        row.disabled = inert;
        row.title = entry.symlink ? `${entry.name} → ${entry.path}` : entry.name;
        if (isSelected) row.setAttribute("aria-current", "true");
        const folderIcon = icon(doc, isSelected ? "folder-open" : "folder");
        folderIcon.classList.add(isSelected ? "rsi-dir-row-icon-selected" : "rsi-dir-row-icon");
        const name = doc.createElement("bdi");
        name.className = "rsi-dir-row-name";
        name.textContent = entry.name;
        const chevron = icon(doc, "chevron-right");
        chevron.classList.add("rsi-dir-row-chevron");
        row.append(folderIcon, name, chevron);
        row.onmousedown = event => {
          if (pathDraft !== null) event.preventDefault();
        };
        row.onkeydown = event => {
          if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
          event.preventDefault();
          const rows = [...col.querySelectorAll<HTMLButtonElement>(".rsi-dir-row:not(:disabled)")];
          const index = rows.indexOf(row);
          if (index < 0 || !rows.length) return;
          const next = rows[(index + (event.key === "ArrowDown" ? 1 : rows.length - 1)) % rows.length];
          next?.focus();
        };
        row.onclick = () => onPick(entry);
        seat.append(row);
        col.append(seat);
      }
      return col;
    }

    const trail = doc.createElement("span");
    trail.className = "rsi-directory-trail";
    trail.setAttribute("role", "navigation");
    trail.setAttribute("aria-label", t("workspace.path"));
    const links = doc.createElement("span");
    links.className = "rsi-dir-crumbs";
    trail.append(links);
    const editZoneBtn = doc.createElement("button");
    editZoneBtn.type = "button";
    editZoneBtn.className = "rsi-dir-edit-zone";
    editZoneBtn.setAttribute("aria-label", t("workspace.editPath"));
    editZoneBtn.title = t("workspace.editPath");
    const pencil = icon(doc, "edit-outline");
    pencil.classList.add("rsi-dir-edit-glyph");
    editZoneBtn.append(pencil);
    editZoneBtn.onclick = () => {
      supersede();
      finishLoading();
      previewSuspended = false;
      if (!parentListing) {
        pathDraft = manualTypedPath ?? "";
      } else {
        const base = selectedEntry?.path ?? parentListing.path;
        const sep = separatorOf(parentListing, homePath);
        pathDraft = base.endsWith(sep) ? base : `${base}${sep}`;
      }
      render();
      pathInput?.focus();
      pathInput?.setSelectionRange(pathInput.value.length, pathInput.value.length);
    };

    function addCrumb(crumb: CrumbEntry, index: number) {
      const seat = doc.createElement("span");
      seat.className = "rsi-dir-crumb-seat";
      if (index > 0) {
        const sep = icon(doc, "chevron-right");
        sep.classList.add("rsi-dir-crumb-chevron");
        seat.append(sep);
      }
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.className = "rsi-dir-crumb";
      btn.textContent = crumb.name;
      btn.title = crumb.path;
      btn.onclick = () => {
        if (crumb.path === currentTargetPath()) return;
        if (parentListing && parentListing.path === crumb.path) {
          supersede();
          finishLoading();
          selectedEntry = null;
          childListing = null;
          errorMessage = null;
          render();
          return;
        }
        navigate(crumb.path);
      };
      seat.append(btn);
      links.append(seat);
      return btn;
    }

    function renderCrumbBar() {
      const inert = busy || nestedDialogOpen;
      const crumbSource = childListing ?? parentListing;
      if (pathDraft === null) {
        pathInput = undefined;
        if (editZoneBtn.parentNode !== crumbBar) crumbBar.replaceChildren(trail, editZoneBtn);
        editZoneBtn.disabled = inert || needsTarget();
        const crumbs = crumbSource
          ? displayCrumbs(crumbSource, homePath, t("workspace.home"))
          : manualTypedPath
            ? [{ name: manualTypedPath, path: manualTypedPath }]
            : [];
        crumbs.forEach((crumb, index) => {
          let button = links.children[index]?.lastElementChild as HTMLButtonElement | undefined;
          if (button?.title !== crumb.path) {
            while (links.childElementCount > index) links.lastElementChild!.remove();
            button = addCrumb(crumb, index);
          }
          button.disabled = inert;
          button.ariaCurrent = index === crumbs.length - 1 ? "location" : null;
        });
        while (links.childElementCount > crumbs.length) links.lastElementChild!.remove();
      } else {
        if (!pathInput || pathInput.parentElement !== crumbBar) {
          const input = doc.createElement("input");
          input.name = "directory";
          input.className = "rsi-dir-path-input";
          input.setAttribute("aria-label", t("workspace.editPath"));
          input.value = pathDraft;
          input.disabled = inert;
          input.addEventListener("compositionstart", () => { composing = true; });
          input.addEventListener("compositionend", () => { composing = false; });
          input.oninput = () => {
            supersede();
            finishLoading();
            previewSuspended = false;
            pathDraft = input.value;
            renderPanesAndStatus();
            renderFooter();
            scheduleDraftPreview();
          };
          input.onkeydown = event => {
            if (event.key === "Enter" && !composing) {
              event.preventDefault();
              if (pathDraft !== null && pathDraft.trim() !== "") {
                previewSuspended = true;
                if (draftTimer !== undefined) { clearTimeout(draftTimer); draftTimer = undefined; }
                navigate(pathDraft);
              }
            }
          };
          pathInput = input;
          crumbBar.replaceChildren(input);
        } else {
          pathInput.disabled = inert;
        }
      }
    }

    function renderPanesAndStatus() {
      if (!millerRow) return;
      const crumbSource = childListing ?? parentListing;
      const typedPrefix = crumbSource && pathDraft !== null
        ? readDraft(crumbSource, homePath, pathDraft, scanned).tail
        : null;
      const nodes: HTMLElement[] = [];
      if (parentListing) {
        nodes.push(buildColumn(
          parentListing,
          selectedEntry?.path ?? null,
          childListing === null ? typedPrefix : null,
          selectEntry,
        ));
      }
      if (selectedEntry) {
        const divider = doc.createElement("span");
        divider.className = "rsi-dir-divider";
        nodes.push(divider);
        if (childListing) {
          nodes.push(buildColumn(childListing, null, typedPrefix, advanceEntry));
        }
      }
      millerRow.replaceChildren(...nodes);
      renderStatus();
    }

    function renderStatus() {
      if (!loadingFloat || !truncatedEl || !errorEl) return;
      loadingFloat.hidden = !(loading && slowScan);
      const truncated = Boolean(
        parentListing?.truncated || childListing?.truncated ||
        parentListing?.unrepresentable || childListing?.unrepresentable,
      );
      truncatedEl.hidden = !truncated;
      errorEl.hidden = !errorMessage;
      errorEl.textContent = errorMessage ?? "";
    }

    function renderFooter() {
      const inert = busy || nestedDialogOpen;
      const draftPending = pathDraft !== null;
      newFolderBtn.disabled = !parentListing || loading || inert || draftPending;
      showHiddenBtn.disabled = inert;
      showHiddenBtn.setAttribute("aria-pressed", String(showHidden));
      showHiddenBtn.classList.toggle("is-active", showHidden);
      showHiddenCheck.style.display = showHidden ? "" : "none";
      const canOpenDraft = listingUnsupported && Boolean(pathDraft?.trim());
      cancelBtn.disabled = inert;
      openBtn.disabled = !currentTargetPath() || loading || inert || (draftPending && !canOpenDraft);
      location.disabled = inert;
      sshTarget.disabled = inert || sshTarget.options.length < 2;
    }

    function renderChrome() {
      renderStatus();
      renderFooter();
    }

    function render() {
      renderCrumbBar();
      renderPanesAndStatus();
      renderFooter();
    }

    // Card-scope Escape & blur-outside cancel for path editing.
    let consumedPathEscape = false;
    scope.addEventListener("keydown", event => {
      if (event.key !== "Escape" || pathDraft === null || nestedDialogOpen) return;
      consumedPathEscape = true;
      queueMicrotask(() => { consumedPathEscape = false; });
      event.stopPropagation();
      event.preventDefault();
      cancelPathEdit(doc.activeElement === pathInput);
    });
    scope.addEventListener("focusout", event => {
      if (pathDraft === null || nestedDialogOpen || !pathInput?.isConnected) return;
      if (typeof doc.hasFocus === "function" && !doc.hasFocus()) return;
      const next = event.relatedTarget as Node | null;
      if (next && dialog.contains(next)) return;
      cancelPathEdit(false);
    });

    showHiddenBtn.onmousedown = event => {
      if (pathDraft !== null) event.preventDefault();
    };
    showHiddenBtn.onclick = () => {
      showHidden = !showHidden;
      renderPanesAndStatus();
      renderFooter();
    };
    cancelBtn.onclick = () => {
      if (!busy && !nestedDialogOpen) dialog.close();
    };
    openBtn.onclick = () => {
      const targetPath = currentTargetPath();
      const canOpenDraft = listingUnsupported && Boolean(pathDraft?.trim());
      if (!targetPath || loading || busy || (pathDraft !== null && !canOpenDraft)) return;
      void register(selectedLocation(), targetPath, live, sshTarget.selectedOptions[0]?.label);
    };

    function openCreateFolderDialog() {
      const parentPath = currentTargetPath();
      if (!parentPath || !live() || busy || nestedDialogOpen) return;
      const targetParent: string = parentPath;
      nestedDialogOpen = true;
      render();
      const createDialog = doc.createElement("dialog");
      createDialog.className = "rsi-create-directory";
      createDialog.setAttribute("aria-label", t("files.newFolder"));

      const body = doc.createElement("div");
      body.className = "rsi-dir-create-body";
      const createTitle = doc.createElement("h3");
      createTitle.className = "rsi-dir-create-title";
      createTitle.textContent = t("files.newFolder");
      const createIn = doc.createElement("p");
      createIn.className = "rsi-dir-create-in";
      createIn.textContent = t("workspace.createIn", { name: currentTargetName() });
      const input = doc.createElement("input");
      input.className = "rsi-dir-create-input";
      input.setAttribute("aria-label", t("workspace.folderName"));
      input.placeholder = t("workspace.untitledFolder");
      input.autofocus = true;
      const err = doc.createElement("div");
      err.className = "rsi-dir-error";
      err.setAttribute("role", "alert");
      err.hidden = true;
      const createActions = doc.createElement("div");
      createActions.className = "rsi-dir-create-actions";
      const cancelCreate = doc.createElement("button");
      cancelCreate.type = "button";
      cancelCreate.className = "rsi-btn";
      cancelCreate.textContent = t("common.cancel");
      const confirmBtn = doc.createElement("button");
      confirmBtn.type = "button";
      confirmBtn.className = "rsi-btn rsi-btn-primary";
      confirmBtn.textContent = t("workspace.create");
      confirmBtn.disabled = true;
      createActions.append(cancelCreate, confirmBtn);
      body.append(createTitle, createIn, input, err, createActions);
      createDialog.append(body);
      dialog.append(createDialog);

      let creating = false;
      let createComposing = false;
      const syncCreateBtn = () => { confirmBtn.disabled = creating || input.value.trim() === ""; };
      input.addEventListener("compositionstart", () => { createComposing = true; });
      input.addEventListener("compositionend", () => { createComposing = false; });
      input.oninput = () => {
        err.textContent = "";
        err.hidden = true;
        syncCreateBtn();
      };
      async function submitCreate() {
        if (creating || input.value.trim() === "") return;
        const raw = input.value;
        if (raw === "." || raw === ".." || /[\\/]/.test(raw)) {
          err.textContent = t("workspace.invalidFolder");
          err.hidden = false;
          return;
        }
        creating = true;
        input.disabled = cancelCreate.disabled = true;
        syncCreateBtn();
        err.textContent = "";
        err.hidden = true;
        try {
          const made: CreatedDirectory = await controller.createDirectory(selectedLocation(), targetParent, raw);
          if (!live() || !createDialog.open) return;
          creating = false;
          createDialog.close();
          // Reload parent and select newly created folder.
          const { seq, scan } = launchListing(targetParent);
          errorMessage = null;
          render();
          void scan.then(level => {
            if (seq !== requestSeq || !live()) return;
            parentListing = level;
            finishLoading();
            selectEntry({
              name: made.name,
              path: made.path,
              hidden: made.name.startsWith("."),
              symlink: false,
            });
          }, reason => {
            if (seq !== requestSeq || !live()) return;
            finishLoading();
            errorMessage = failureText(reason);
            render();
          });
        } catch (error) {
          creating = false;
          if (!createDialog.open) return;
          const detail = error instanceof MuxCallError ? error.detail as { kind?: string; message?: string } : undefined;
          err.textContent = detail?.kind === "outcome_unknown" || (error instanceof MuxCallError && error.kind === "outcome_unknown")
            ? t("workspace.creationUnknown")
            : detail?.kind === "invalid"
              ? t("workspace.invalidFolder")
              : detail?.message ?? failureText(error);
          err.hidden = false;
          input.disabled = cancelCreate.disabled = false;
          syncCreateBtn();
        }
      }
      input.onkeydown = event => {
        if (event.key === "Enter" && !createComposing) {
          event.preventDefault();
          void submitCreate();
        } else if (event.key === "Escape") {
          event.stopPropagation();
          event.preventDefault();
          if (!creating) createDialog.close();
        }
      };
      cancelCreate.onclick = () => { if (!creating) createDialog.close(); };
      confirmBtn.onclick = () => { void submitCreate(); };
      createDialog.addEventListener("cancel", event => {
        if (creating) event.preventDefault();
      });
      createDialog.onclose = () => {
        createDialog.remove();
        nestedDialogOpen = false;
        render();
      };
      createDialog.showModal();
    }

    newFolderBtn.onclick = openCreateFolderDialog;

    function mountNative(
      onPicked: (picked: string) => void,
      pick: (signal: AbortSignal) => Promise<string | null>,
    ) {
      const label = t("workspace.pickNative");
      const nativePick = doc.createElement("button");
      nativePick.type = "button";
      nativePick.className = "rsi-btn";
      nativePick.setAttribute("aria-label", label);
      nativePick.dataset.action = "pick-native-directory";
      nativeSlotHost.append(nativePick);
      return slots.mountFactory("directory.browser.native", nativePick, valid => ({
        label,
        async choose() {
          if (!valid() || !live() || busy || nestedDialogOpen || nativePick.disabled) return;
          const seq = supersede();
          finishLoading();
          const abort = new AbortController();
          scanController = abort;
          nativePick.disabled = true;
          errorMessage = null;
          renderChrome();
          try {
            const picked = await pick(abort.signal);
            if (valid() && seq === requestSeq && !abort.signal.aborted && picked !== null) onPicked(picked);
          } catch (error) {
            if (valid() && seq === requestSeq && !abort.signal.aborted && live()) {
              errorMessage = failureText(error);
              renderChrome();
            }
          } finally {
            nativePick.disabled = false;
            if (seq === requestSeq && live()) renderFooter();
          }
        },
      }));
    }

    async function loadTargets() {
      const pending = new AbortController();
      scanController = pending;
      const placeholder = doc.createElement("option");
      placeholder.value = "";
      placeholder.textContent = t("workspace.loading");
      placeholder.disabled = true;
      sshTarget.replaceChildren(placeholder);
      try {
        const choices = await controller.sshDirectoryTargets(pending.signal);
        if (pending.signal.aborted) return;
        for (const [target, { name, connected, endpoint }] of choices) {
          if (!connected) continue;
          const option = doc.createElement("option");
          option.value = target;
          option.title = endpoint;
          option.textContent = name;
          sshTarget.append(option);
        }
        if (sshTarget.options.length === 1) errorMessage = t("workspace.noSshTargets");
      } catch (reason) {
        if (pending.signal.aborted) return;
        errorMessage = failureText(reason);
      }
      placeholder.textContent = t("workspace.target");
      placeholder.selected = true;
      render();
      if (!sshTarget.disabled && doc.activeElement === location) sshTarget.focus();
    }

    function source(valid: () => boolean) {
      if (needsTarget()) void loadTargets();
      const active = () => valid() && live() && !busy;
      function onPicked(value: string) {
        if (!active()) return;
        navigate(value);
      }
      async function listDirectory(directory: string | null) {
        if (!active() || needsTarget()) return undefined;
        const seq = supersede();
        const abort = new AbortController();
        scanController = abort;
        try {
          const listing = await controller.browseWorkspace(selectedLocation(), directory, abort.signal);
          if (seq !== requestSeq || abort.signal.aborted || !active()) return undefined;
          return listing;
        } catch (error) {
          if (seq !== requestSeq || abort.signal.aborted) return undefined;
          throw error;
        }
      }
      function placeContent(host: HTMLElement) {
        if (!valid() || millerRow) return;
        const content = doc.createElement("div");
        content.className = "rsi-dir-content";
        const row = doc.createElement("div");
        row.className = "rsi-dir-miller-row";
        const loadEl = doc.createElement("div");
        loadEl.className = "rsi-dir-status rsi-dir-loading-float";
        loadEl.setAttribute("role", "status");
        loadEl.textContent = t("workspace.loading");
        loadEl.hidden = true;
        const trunc = doc.createElement("div");
        trunc.className = "rsi-dir-status";
        trunc.setAttribute("role", "status");
        trunc.textContent = t("workspace.partial");
        trunc.hidden = true;
        const err = doc.createElement("div");
        err.className = "rsi-dir-error";
        err.setAttribute("role", "alert");
        err.hidden = true;
        content.append(row, loadEl, trunc, err);
        host.append(content);
        millerRow = row;
        loadingFloat = loadEl;
        truncatedEl = trunc;
        errorEl = err;

        if (location.value === "local") {
          if (bridge.isDesktop) {
            releaseNative = mountNative(onPicked, () => bridge.pickDirectory());
          } else {
            const probe = new AbortController();
            releaseNative = () => probe.abort();
            void controller.directoryPickerStatus({ kind: "local" }, probe.signal).then(
              info => {
                if (probe.signal.aborted || !valid() || !live() || location.value !== "local") return;
                if (info?.native_pick === true) {
                  releaseNative = mountNative(onPicked, sig => controller.pickNativeDirectory(sig));
                }
              },
              () => {},
            );
          }
          render();
          // Open immediately at Host home directory.
          navigate();
        } else {
          render();
          if (!needsTarget()) navigate();
        }
      }
      return {
        title: heading.textContent,
        get path() { return currentTargetPath() ?? ""; },
        get busy() { return busy; },
        listDirectory,
        onPicked,
        placeContent,
      };
    }

    function resetSourceState() {
      supersede();
      clearTimers();
      finishLoading();
      parentListing = null;
      selectedEntry = null;
      childListing = null;
      homePath = null;
      listingUnsupported = false;
      manualTypedPath = null;
      scanned = null;
      pathDraft = null;
      errorMessage = null;
      millerRow = undefined;
      loadingFloat = undefined;
      links.replaceChildren();
      truncatedEl = undefined;
      errorEl = undefined;
      nativeSlotHost.replaceChildren();
    }

    function mountBrowser() {
      return slots.mountFactory(
        location.value === "local" ? "directory.browser.web" : "directory.browser.dialog",
        browserHost,
        source,
        {
          focusOnRemoval: () => editZoneBtn.focus(),
          releaseContent() {
            releaseNative?.();
            releaseNative = undefined;
            resetSourceState();
          },
        },
      );
    }

    let releaseBrowser = mountBrowser();

    function changeSource() {
      sshTarget.title = sshTarget.selectedOptions[0]?.title ?? "";
      releaseBrowser();
      releaseBrowser = mountBrowser();
    }

    location.onchange = () => {
      const isSsh = location.value === "ssh";
      sshTarget.replaceChildren();
      if (isSsh) locationBar.prepend(sshTarget);
      else sshTarget.remove();
      heading.textContent = isSsh ? t("workspace.sshDirectory") : title;
      changeSource();
    };
    sshTarget.onchange = changeSource;

    return {
      abort() { supersede(); },
      handleCancel(): boolean {
        if (nestedDialogOpen) return true;
        if (pathDraft !== null) {
          cancelPathEdit(doc.activeElement === pathInput);
          return true;
        }
        // Chromium CloseWatcher fires `cancel` synchronously after our keydown handler cleared pathDraft.
        if (consumedPathEscape) {
          consumedPathEscape = false;
          return true;
        }
        return false;
      },
      setBusy(next: boolean) {
        busy = next;
        render();
      },
      showError(message: string) {
        errorMessage = message;
        renderChrome();
      },
      dispose() {
        clearTimers();
        location.onchange = null;
        sshTarget.onchange = null;
        releaseBrowser();
      },
    };
  }

  function flow(valid: () => boolean, placeContent?: (host: HTMLElement) => void) {
    const live = () => dialog.open && valid();
    return {
      open: true,
      title,
      placeContent,
      get busy() { return busy; },
      onPicked(path: string) { return register({ kind: "local" }, path, live); },
      onCancel() { if (live() && !busy) dialog.close(); },
      onError(message: string) { if (live() && !busy) showDialogError(message); },
    };
  }
  const focusOnRemoval = () => dialog.focus();
  function mountFallback(host: HTMLElement) {
    return slots.mountFactory("directory.browser", host, valid => flow(valid, parent => {
      if (valid()) {
        syncPluginChrome(true);
        manual ??= directoryBrowserView(parent);
      }
    }), {
      focusOnRemoval,
      releaseContent() {
        manual?.dispose();
        manual = undefined;
        syncPluginChrome(false);
      },
    });
  }
  dialog.showModal();
  const release = owner?.mountOutlet(outlet, { mountFallback, focusOnRemoval, props: flow }).dispose ?? mountFallback(outlet);
  dialog.addEventListener("cancel", event => {
    if (busy || manual?.handleCancel()) event.preventDefault();
  });
  dialog.addEventListener("close", () => {
    release();
    dialog.remove();
    if (doc.activeElement !== doc.body) return;
    if (opener instanceof HTMLElement && root.contains(opener) && opener.checkVisibility()) {
      opener.focus();
    } else {
      if (typeof conversation !== "string") return;
      const fallback = { create: "new-session", blank: "select-blank-workspace", recent: "add-workspace" };
      root.querySelector<HTMLElement>(`[data-action="${fallback[conversation]}"]`)?.focus();
    }
  }, { once: true });
  return dialog;
}
