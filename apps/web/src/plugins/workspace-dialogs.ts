import { icon } from "../primitives/icon.ts";
import { directoryLabel } from "../primitives/path-label.ts";
import { t } from "../kernel/i18n.ts";
import { MuxCallError } from "../kernel/mux-client.ts";
import type { WorkbenchController, WorkspaceItem } from "../models/session-store.ts";

function workspaceErrorMessage(error: unknown): string {
  if (error instanceof MuxCallError && (error.kind === "domain" || error.kind === "api")) {
    const code = (error.detail as { code?: string } | null)?.code;
    if (code === "invalid_input" || code === "invalid") {
      return t("workspace.renameInvalid");
    }
  }
  return error instanceof Error ? error.message : String(error);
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

  const initial = [workspace.path, ...workspace.extraPaths];
  const folders = [...initial];
  const missing = new Set<string>();
  let pending: AbortController | undefined;
  let saving = false;
  const changedFolders = () => folders.length !== initial.length || folders.some((path, i) => initial[i] !== path);

  function update() {
    save.disabled = saving || !input.value.trim() || (!changedFolders() && input.value.trim() === workspace.name);
    cancel.disabled = saving;
    input.readOnly = saving;
    section.inert = saving;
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

  async function check() {
    pending?.abort();
    const request = new AbortController();
    pending = request;
    try {
      const statuses = await controller.checkWorkspaceFolders(workspace.id, [...folders], request.signal);
      if (request.signal.aborted) return;
      missing.clear();
      statuses.forEach((status, i) => { if (status === "missing_directory") missing.add(folders[i]!); });
      renderFolders();
    } catch (error) {
      if (!request.signal.aborted && !notice.textContent) notice.textContent = workspaceErrorMessage(error);
    }
  }

  function change() {
    notice.textContent = "";
    update();
    renderFolders();
    void check();
  }
  add.onclick = () => chooseFolder(path => {
    if (!dialog.open) return;
    if (folders.includes(path)) {
      notice.textContent = t("workspace.duplicateFolder");
      return;
    }
    folders.push(path);
    change();
    list.lastElementChild?.scrollIntoView({block:"nearest"});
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
      await controller.updateWorkspace(workspace.id, change);
      dialog.close();
    } catch (error) {
      saving = false;
      notice.textContent = change.folders && error instanceof MuxCallError
        ? t("workspace.invalidFolders") : workspaceErrorMessage(error);
      update();
      void check();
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
    pending?.abort();
    doc.defaultView?.removeEventListener("focus", check);
    dialog.remove();
    restoreDialogFocus(doc, root, opener);
  }, { once: true });
  change();
  doc.defaultView?.addEventListener("focus", check);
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
