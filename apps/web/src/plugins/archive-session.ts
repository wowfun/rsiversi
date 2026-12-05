import { t } from "../kernel/i18n.ts";
import { conversationTitle, type ArchiveActivity } from "../models/navigation.ts";
import type { ConversationLabel, WorkbenchController } from "../models/session-store.ts";

export function createArchiveAction(root: HTMLElement, controller: WorkbenchController) {
  const doc = root.ownerDocument;
  let pending = false;
  let notice: HTMLElement | undefined;
  const button = (label: string) => {
    const el = doc.createElement("button");
    el.type = "button";
    el.className = "rsi-btn";
    el.textContent = label;
    return el;
  };
  function archived(target: ConversationLabel) {
    notice?.remove();
    const bar = doc.createElement("div");
    bar.className = "rsi-archive-notice";
    const text = doc.createElement("span");
    text.setAttribute("role", "status");
    text.textContent = t("archive.done", {title: conversationTitle(target.title, target.draftKind)});
    const undo = button(t("archive.undo"));
    undo.dataset.action = "undo-archive";
    undo.onclick = async () => {
      undo.disabled = true;
      try {
        await controller.archiveSession(target.sessionId, "restore");
        bar.remove();
        if (doc.activeElement === doc.body) root.querySelector<HTMLElement>('textarea[name="prompt"]')?.focus();
      } catch (error) {
        text.textContent = error instanceof Error ? error.message : String(error);
        undo.disabled = false;
      }
    };
    const close = button(t("settings.close"));
    close.onclick = () => bar.remove();
    bar.append(text, undo, close);
    root.append(bar);
    notice = bar;
    if (doc.activeElement === doc.body) root.querySelector<HTMLElement>('textarea[name="prompt"]')?.focus();
  }
  function confirm(target: ConversationLabel, activity: ArchiveActivity[]) {
    const dialog = doc.createElement("dialog");
    dialog.className = "rsi-modal-form rsi-archive-confirm";
    const heading = doc.createElement("h2");
    heading.id = "rsi-archive-heading";
    heading.textContent = t("archive.confirm");
    dialog.setAttribute("aria-labelledby", heading.id);
    const description = doc.createElement("p");
    description.textContent = t("archive.running", {title: conversationTitle(target.title, target.draftKind)});
    const list = doc.createElement("ul");
    for (const entry of activity) {
      const row = doc.createElement("li");
      row.textContent = entry.kind === "turn" ? t("archive.turn") :
        t(entry.kind === "job" ? "archive.jobs" : "archive.agents", {names: entry.items.map(item => item.label || item.id).join(", ")});
      list.append(row);
    }
    const error = doc.createElement("p");
    error.setAttribute("role", "alert");
    const actions = doc.createElement("div");
    const cancel = button(t("settings.cancel"));
    cancel.autofocus = true;
    cancel.onclick = () => dialog.close();
    const apply = button(t("archive.stop"));
    apply.onclick = async () => {
      apply.disabled = cancel.disabled = true;
      try {
        await controller.archiveSession(target.sessionId, "stop_and_archive");
        dialog.close();
        archived(target);
      } catch (cause) {
        error.textContent = cause instanceof Error ? cause.message : String(cause);
        cancel.disabled = false;
        cancel.focus();
      }
    };
    dialog.oncancel = event => { if (cancel.disabled) event.preventDefault(); };
    dialog.onclose = () => { pending = false; dialog.remove(); };
    actions.append(cancel, apply);
    dialog.append(heading, description, list, error, actions);
    root.append(dialog);
    dialog.showModal();
  }
  return async (target: ConversationLabel) => {
    if (pending) return;
    pending = true;
    try {
      const activity = await controller.archiveSession(target.sessionId, target.archived ? "restore" : "archive");
      if (activity) { confirm(target, activity); return; }
      if (!target.archived) archived(target);
    } catch (cause) {
      controller.store.setState(s => ({...s, lastError: cause instanceof Error ? cause.message : String(cause)}));
    }
    pending = false;
  };
}
