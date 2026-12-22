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

export function openRenameWorkspace(
  root: HTMLElement,
  controller: WorkbenchController,
  workspace: WorkspaceItem,
  isCompositionKey: (event: KeyboardEvent) => boolean,
): void {
  const doc = root.ownerDocument;
  const opener = doc.activeElement;
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-modal-form rsi-rename-session rsi-workspace-dialog";
  const heading = doc.createElement("h2");
  heading.id = "rsi-rename-workspace-heading";
  heading.textContent = t("workspace.renameTitle");
  dialog.setAttribute("aria-labelledby", heading.id);

  const input = doc.createElement("input");
  input.value = workspace.name;
  input.setAttribute("aria-label", t("workspace.renameField"));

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
  save.textContent = t("workspace.rename");

  let saving = false;

  function update() {
    const trimmed = input.value.trim();
    save.disabled = saving || !trimmed || trimmed === workspace.name;
    cancel.disabled = saving;
    input.readOnly = saving;
  }

  save.onclick = async () => {
    if (saving) return;
    const trimmed = input.value.trim();
    if (!trimmed || trimmed === workspace.name) return;
    saving = true;
    notice.textContent = "";
    update();
    try {
      await controller.renameWorkspace(workspace.id, trimmed);
      dialog.close();
    } catch (error) {
      saving = false;
      notice.textContent = workspaceErrorMessage(error);
      update();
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
  dialog.addEventListener("cancel", event => {
    if (saving) event.preventDefault();
  });
  dialog.addEventListener("close", () => {
    dialog.remove();
    restoreDialogFocus(doc, root, opener);
  }, { once: true });

  actions.append(cancel, save);
  dialog.append(heading, input, notice, actions);
  root.append(dialog);
  update();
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
