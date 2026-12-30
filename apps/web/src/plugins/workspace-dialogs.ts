import { showConfirmation } from "../features/composer/confirmation.ts";
import { icon } from "../primitives/icon.ts";
import { directoryLabel } from "../primitives/path-label.ts";
import { t } from "../kernel/i18n.ts";
import { MuxCallError } from "../kernel/mux-client.ts";
import { selectStore } from "../kernel/store.ts";
import type { WorkbenchController, WorkspaceItem } from "../models/session-store.ts";

function workspaceErrorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function invalidWorkspaceInput(error: unknown): error is MuxCallError {
  if (!(error instanceof MuxCallError) || (error.kind !== "domain" && error.kind !== "api")) return false;
  const code = (error.detail as { code?: string } | null)?.code;
  return code === "invalid_input" || code === "invalid";
}

function confirmInstallation(doc: Document, paths: string[]) {
  if (!Array.isArray(paths) || !paths.every(path => typeof path === "string" && path.length)) {
    throw Error(t("workspace.installationChanged"));
  }
  return new Promise<boolean>(resolve => showConfirmation(doc, {
    action:"accept-installation", title:t("workspace.installationTitle"),
    message:t("workspace.installationMessage"), items:paths, confirm:t("workspace.addAnyway"),
  },resolve));
}

/** A refused proposal is resubmitted only on an explicit decision for the Host's exact list. */
export async function saveWorkspace<T>(
  doc: Document, live: () => boolean, save: (paths?: string[]) => Promise<T>, accepted?: string[],
): Promise<T | false> {
  while (live()) {
    try {
      return await save(accepted);
    } catch (error) {
      if (!(error instanceof MuxCallError) || error.kind !== "domain") throw error;
      const failure = error.detail as {code?:string; paths?:string[]} | null;
      if (failure?.code !== "installation_directory") throw error;
      if (!failure.paths?.length) throw Error(t("workspace.installationChanged"));
      if (!live() || !await confirmInstallation(doc, failure.paths)) return false;
      accepted = failure.paths;
    }
  }
  return false;
}

function restoreDialogFocus(doc: Document, root: HTMLElement, opener: Element | null): void {
  if (doc.activeElement !== doc.body) return;
  if (opener instanceof HTMLElement && root.contains(opener) && opener.checkVisibility()) {
    opener.focus();
  } else {
    root.querySelector<HTMLElement>('[data-action="add-workspace"]')?.focus();
  }
}

export function openEditWorkspace(
  root: HTMLElement,
  controller: WorkbenchController,
  workspace: WorkspaceItem,
  isCompositionKey: (event: KeyboardEvent) => boolean,
  chooseFolder: (picked: (path: string) => void) => void,
): void {
  const doc = root.ownerDocument;
  const opener = doc.activeElement;
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-modal-form rsi-workspace-dialog rsi-edit-workspace";
  const heading = doc.createElement("h2");
  heading.id = "rsi-edit-workspace-heading";
  heading.textContent = t("workspace.editTitle");
  dialog.setAttribute("aria-labelledby", heading.id);
  const name = doc.createElement("label");
  name.textContent = t("workspace.renameField");
  const input = doc.createElement("input");
  input.value = workspace.name;
  name.append(input);
  const section = doc.createElement("section");
  const folderHeading = doc.createElement("h3");
  folderHeading.textContent = t("workspace.folders");
  const list = doc.createElement("ol");
  list.className = "rsi-edit-folders";
  const add = doc.createElement("button");
  add.type = "button";
  add.className = "rsi-btn rsi-add-folder";
  add.append(icon(doc, "plus"), t("workspace.addFolder"));
  const hint = doc.createElement("p");
  hint.textContent = t("workspace.folderHint");
  section.append(folderHeading, list, add, hint);
  const notice = doc.createElement("p");
  notice.setAttribute("role", "alert");
  const actions = doc.createElement("div");
  const cancel = doc.createElement("button");
  cancel.type = "button";
  cancel.className = "rsi-btn";
  cancel.textContent = t("common.cancel");
  cancel.onclick = () => dialog.close();
  const save = doc.createElement("button");
  save.type = "button";
  save.className = "rsi-btn rsi-btn-primary";
  save.textContent = t("workspace.save");
  actions.append(cancel, save);
  dialog.append(heading, name, section, notice, actions);
  root.append(dialog);

  let initial = [workspace.path, ...workspace.extraPaths];
  let folders = [...initial];
  const missing = new Set<string>();
  let pending: AbortController | undefined;
  let saving = false;
  let picking = false;
  let accepted: string[] | undefined;
  const changedFolders = () => folders.length !== initial.length || folders.some((path, i) => initial[i] !== path);

  function update() {
    save.disabled = saving || picking || !input.value.trim() || (!changedFolders() && input.value.trim() === workspace.name);
    cancel.disabled = saving;
    input.readOnly = saving;
    section.inert = saving || picking;
    add.disabled = folders.length >= 16;
  }

  function renderFolders() {
    const focus = list.contains(doc.activeElement) ? (doc.activeElement as HTMLElement).dataset.folderAction : undefined;
    list.replaceChildren(...folders.map((path, index) => {
      const row = doc.createElement("li");
      const info = doc.createElement("span");
      const {name, parent} = directoryLabel(path);
      const label = doc.createElement("strong");
      label.textContent = name;
      info.append(label);
      if (parent) {
        const detail = doc.createElement("small");
        detail.textContent = parent;
        info.append(detail);
      }
      info.title = path;
      row.append(info);
      if (missing.has(path)) {
        const unavailable = doc.createElement("small");
        unavailable.className = "is-unavailable";
        unavailable.textContent = t("workspace.folderUnavailable");
        row.append(unavailable);
      }
      if (folders.length > 1) {
        if (index === 0) {
          const main = doc.createElement("span");
          main.className = "rsi-main-folder";
          main.textContent = t("workspace.mainFolder");
          row.append(main);
        } else if (!missing.has(path)) {
          const makeMain = doc.createElement("button");
          makeMain.type = "button";
          makeMain.className = "rsi-btn-ghost";
          makeMain.textContent = t("workspace.setMain");
          makeMain.dataset.folderAction = "main-" + index;
          makeMain.setAttribute("aria-label", makeMain.textContent + " · " + path);
          makeMain.onclick = () => {
            folders.splice(index, 1);
            folders.unshift(path);
            change();
            list.querySelector<HTMLElement>('[data-folder-action="remove-0"]')?.focus();
          };
          row.append(makeMain);
        }
        const remove = doc.createElement("button");
        remove.type = "button";
        remove.className = "rsi-btn-ghost";
        remove.dataset.folderAction = "remove-" + index;
        remove.title = t("workspace.removeFolder");
        remove.setAttribute("aria-label", remove.title + " · " + path);
        remove.append(icon(doc, "close"));
        remove.onclick = () => {
          folders.splice(index, 1);
          change();
          (list.querySelector<HTMLElement>(`[data-folder-action="remove-${Math.min(index, folders.length - 1)}"]`) ?? add).focus();
        };
        row.append(remove);
      }
      return row;
    }));
    if (focus) list.querySelector<HTMLElement>(`[data-folder-action="${focus}"]`)?.focus();
  }

  async function check(paths: string[], picked = false) {
    pending?.abort();
    const request = new AbortController();
    pending = request;
    try {
      const {statuses, inside_installation_directory:inside} = await controller.checkWorkspaceFolders(workspace.id, paths, request.signal);
      if (request.signal.aborted) return;
      if (picked) {
        if (inside.length && !await confirmInstallation(doc, inside)) return;
        if (request.signal.aborted || !dialog.open) return;
        folders = paths;
        accepted = inside.length ? inside : undefined;
      } else if (!missing.size && !statuses.includes("missing_directory")) return;
      missing.clear();
      statuses.forEach((status, i) => { if (status === "missing_directory") missing.add(paths[i]!); });
      renderFolders();
      if (picked) list.lastElementChild?.scrollIntoView({block:"nearest"});
    } catch (error) {
      if (!request.signal.aborted && !notice.textContent) {
        notice.textContent = invalidWorkspaceInput(error) ? t("workspace.invalidFolders") : workspaceErrorMessage(error);
      }
    }
  }

  const checkSaved = () => { if (!saving && !picking) void check(initial); };
  const workspaces = selectStore(controller.store, s => s.workspaces);
  const unsubscribe = workspaces.subscribe(() => {
    const next = workspaces.getSnapshot().find(row => row.id === workspace.id);
    if (!next) { dialog.close(); return; }
    if (next === workspace) return;
    if (input.value === workspace.name && input.value !== next.name) input.value = next.name;
    if (next.environmentRevision !== workspace.environmentRevision) {
      accepted = undefined;
      pending?.abort();
      const untouched = !changedFolders();
      initial = [next.path, ...next.extraPaths];
      if (untouched) {
        folders = [...initial];
        renderFolders();
      }
      checkSaved();
    }
    workspace = next;
    update();
  });

  function change() {
    accepted = undefined;
    notice.textContent = "";
    update();
    renderFolders();
  }
  add.onclick = () => chooseFolder(async path => {
    if (!dialog.open) return;
    if (folders.includes(path)) {
      notice.textContent = t("workspace.duplicateFolder");
      return;
    }
    if (workspace.location.kind === "local") {
      picking = true;
      notice.textContent = "";
      update();
      await check([...folders,path],true);
      picking = false;
      update();
      if (dialog.open && (doc.activeElement === doc.body || doc.activeElement === dialog)) {
        (add.disabled ? save : add).focus({preventScroll:true});
      }
    } else {
      folders.push(path);
      missing.delete(path);
      change();
      list.lastElementChild?.scrollIntoView({block:"nearest"});
    }
  });
  save.onclick = async () => {
    if (save.disabled) return;
    const trimmed = input.value.trim();
    const change = {
      ...(trimmed !== workspace.name ? {name: trimmed} : {}),
      ...(changedFolders() ? {folders: [...folders]} : {}),
    };
    saving = true;
    notice.textContent = "";
    update();
    try {
      const saved = await saveWorkspace(doc, () => dialog.open, paths =>
        controller.updateWorkspace(workspace.id, paths ? {...change,accepted_installation_paths:paths} : change),
        change.folders ? accepted : undefined);
      if (saved === false) {
        saving = false;
        update();
        save.focus();
      } else dialog.close();
    } catch (error) {
      saving = false;
      const invalid = invalidWorkspaceInput(error);
      const rejected = invalid && error.kind === "domain" && change.folders;
      notice.textContent = invalid
        ? t(rejected ? "workspace.invalidFolders" : "workspace.renameInvalid")
        : workspaceErrorMessage(error);
      update();
      if (rejected) void check(rejected);
      input.focus();
    }
  };
  input.oninput = () => {
    notice.textContent = "";
    update();
  };
  input.onkeydown = event => {
    if (event.key === "Enter" && !isCompositionKey(event)) {
      event.preventDefault();
      if (!save.disabled) save.click();
    }
  };
  dialog.addEventListener("cancel", event => { if (saving) event.preventDefault(); });
  dialog.addEventListener("close", () => {
    unsubscribe();
    pending?.abort();
    doc.defaultView?.removeEventListener("focus", checkSaved);
    dialog.remove();
    restoreDialogFocus(doc, root, opener);
  }, { once: true });
  change();
  checkSaved();
  doc.defaultView?.addEventListener("focus", checkSaved);
  dialog.showModal();
  input.focus();
  input.select();
}

export function openDeleteWorkspace(
  root: HTMLElement,
  controller: WorkbenchController,
  workspace: WorkspaceItem,
  displayTitle: string,
): void {
  const doc = root.ownerDocument;
  const opener = doc.activeElement;
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-modal-form rsi-workspace-dialog rsi-delete-workspace";
  const heading = doc.createElement("h2");
  heading.id = "rsi-delete-workspace-heading";
  heading.textContent = t("workspace.delete");
  dialog.setAttribute("aria-labelledby", heading.id);

  const description = doc.createElement("p");
  description.textContent = t("workspace.deleteDesc", { name: displayTitle });

  const status = doc.createElement("p");
  status.setAttribute("role", "status");
  status.hidden = true;

  const notice = doc.createElement("p");
  notice.setAttribute("role", "alert");

  const actions = doc.createElement("div");
  const cancel = doc.createElement("button");
  cancel.type = "button";
  cancel.className = "rsi-btn";
  cancel.textContent = t("common.cancel");
  cancel.autofocus = true;
  cancel.onclick = () => dialog.close();

  const remove = doc.createElement("button");
  remove.type = "button";
  remove.className = "rsi-btn rsi-btn-danger";
  remove.textContent = t("workspace.delete");

  let deleting = false;
  remove.onclick = async () => {
    if (deleting) return;
    deleting = true;
    remove.disabled = cancel.disabled = true;
    notice.textContent = "";
    status.textContent = t("workspace.deletePending");
    status.hidden = false;
    try {
      await controller.deleteWorkspace(workspace.id);
      dialog.close();
    } catch (error) {
      deleting = false;
      remove.disabled = cancel.disabled = false;
      status.hidden = true;
      notice.textContent = error instanceof Error ? error.message : String(error);
      cancel.focus();
    }
  };

  dialog.addEventListener("cancel", event => {
    if (deleting) event.preventDefault();
  });
  dialog.addEventListener("close", () => {
    dialog.remove();
    restoreDialogFocus(doc, root, opener);
  }, { once: true });

  actions.append(cancel, remove);
  dialog.append(heading, description, status, notice, actions);
  root.append(dialog);
  dialog.showModal();
}
