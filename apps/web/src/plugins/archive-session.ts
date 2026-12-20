import type { FactoryRenderer, SlotRegistry } from "../kernel/slots.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";
import { t } from "../kernel/i18n.ts";
import {
  conversationTitle,
  type ArchiveActivity,
  type ArchiveWorkspaceConflict,
} from "../models/navigation.ts";
import type { ConversationLabel, WorkbenchController } from "../models/session-store.ts";

function button(doc: Document, label: string) {
  const el = doc.createElement("button");
  el.type = "button";
  el.className = "rsi-btn";
  el.textContent = label;
  return el;
}

export const workspaceToast: FactoryRenderer = (host, ctx) => {
  const doc = host.ownerDocument;
  const {message, undo, dismissToast} = ctx.props as {
    message: string; undo?: () => Promise<void>; dismissToast?: () => void;
  };
  const text = doc.createElement("span");
  text.setAttribute("role", "status");
  text.textContent = message;
  host.replaceChildren(text);
  if (undo) {
    const restore = button(doc, t("archive.undo"));
    restore.dataset.action = "undo-archive";
    restore.onclick = async () => {
      restore.disabled = true;
      try {
        await undo();
      } catch (error) {
        if (!ctx.isActionValid()) return;
        text.textContent = error instanceof Error ? error.message : String(error);
        restore.disabled = false;
        restore.focus();
      }
    };
    host.append(restore);
  }
  if (dismissToast) {
    const close = button(doc, t("settings.close"));
    close.onclick = dismissToast;
    host.append(close);
  }
};

export function createArchiveAction(root: HTMLElement, controller: WorkbenchController, slots: SlotRegistry,
    {handles, scope}: InstalledWorkbenchComposition) {
  const doc = root.ownerDocument;
  let pending = false;
  let notice: (() => void) | undefined;
  function dismissNotice() { notice?.(); }
  scope.onDispose(dismissNotice);
  function recoverFocus() {
    if (doc.activeElement === doc.body) root.querySelector<HTMLElement>('textarea[name="prompt"]')?.focus();
  }

  function archived(target: ConversationLabel, kind: "archived" | "stoppedAndArchived") {
    dismissNotice();
    if (scope.disposed) return;
    const bar = doc.createElement("div");
    bar.className = "rsi-archive-notice";
    const message = t("archive.done", {title: conversationTitle(target.title, target.draftKind)});
    let release: (() => void) | undefined;
    let restoring = false;
    function dismiss() {
      if (notice !== dismiss) return;
      notice = undefined;
      release?.();
      bar.remove();
      if (!scope.disposed) recoverFocus();
    }
    const props = (valid: () => boolean) => ({
      kind, sessionId:target.sessionId, message,
      dismissToast() { if (valid()) dismiss(); },
      async undo() {
        if (notice !== dismiss || restoring || !valid()) return;
        restoring = true;
        try {
          await controller.archiveSession(target.sessionId, "restore");
          dismiss();
        } finally { restoring = false; }
      },
    });
    const mountFallback = () => slots.mountFactory("workspace.toast.content", bar, props);
    notice = dismiss;
    root.append(bar);
    release = handles["workspace.toast"]?.mountOutlet(bar, {entryKey:kind, props, mountFallback}).dispose ?? mountFallback();
    // A renderer can dismiss the notice before mount returns.
    if (notice !== dismiss) release();
    else recoverFocus();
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
    const cancel = button(doc, t("settings.cancel"));
    cancel.autofocus = true;
    cancel.onclick = () => dialog.close();
    const apply = button(doc, t("archive.stop"));
    apply.onclick = async () => {
      apply.disabled = cancel.disabled = true;
      try {
        await controller.archiveSession(target.sessionId, "stop_and_archive");
        dialog.close();
        archived(target, "stoppedAndArchived");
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
  function confirmWorkspace(workspaceId: string, name: string, conflicts: ArchiveWorkspaceConflict[]) {
    const dialog = doc.createElement("dialog");
    dialog.className = "rsi-modal-form rsi-archive-confirm";
    const heading = doc.createElement("h2");
    heading.id = "rsi-archive-ws-heading";
    heading.textContent = t("archive.confirm");
    dialog.setAttribute("aria-labelledby", heading.id);
    const description = doc.createElement("p");
    description.textContent = t("archive.workspaceRunning", { name });
    const list = doc.createElement("ul");
    for (const conflict of conflicts) {
      for (const entry of conflict.activity) {
        const row = doc.createElement("li");
        row.textContent = entry.kind === "turn" ? t("archive.turn") :
          t(entry.kind === "job" ? "archive.jobs" : "archive.agents", {
            names: entry.items.map(item => item.label || item.id).join(", "),
          });
        list.append(row);
      }
    }
    const error = doc.createElement("p");
    error.setAttribute("role", "alert");
    const actions = doc.createElement("div");
    const cancel = button(doc, t("settings.cancel"));
    cancel.autofocus = true;
    cancel.onclick = () => dialog.close();
    const apply = button(doc, t("archive.stop"));
    apply.onclick = async () => {
      apply.disabled = cancel.disabled = true;
      try {
        await controller.archiveWorkspace(workspaceId, true);
        dialog.close();
        recoverFocus();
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
  async function runWorkspace(workspaceId: string, name: string) {
    if (pending) return;
    pending = true;
    try {
      const outcome = await controller.archiveWorkspace(workspaceId, false);
      if (scope.disposed) return;
      if ("conflicts" in outcome) {
        confirmWorkspace(workspaceId, name, outcome.conflicts);
        return;
      }
      if (!scope.disposed) recoverFocus();
    } catch (cause) {
      controller.store.setState(s => ({...s, lastError: cause instanceof Error ? cause.message : String(cause)}));
    }
    pending = false;
  }
  async function run(target: ConversationLabel) {
    if (pending) return;
    pending = true;
    try {
      const activity = await controller.archiveSession(target.sessionId, target.archived ? "restore" : "archive");
      if (scope.disposed) return;
      if (activity) { confirm(target, activity); return; }
      if (!target.archived) archived(target, "archived");
    } catch (cause) {
      controller.store.setState(s => ({...s, lastError: cause instanceof Error ? cause.message : String(cause)}));
    }
    pending = false;
  }
  return {run, runWorkspace, dismissNotice};
}
