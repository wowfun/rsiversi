import type { FactoryRenderer, SlotRegistry } from "../kernel/slots.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";
import { t } from "../kernel/i18n.ts";
import {
  conversationTitle,
  type ArchiveActivity,
} from "../models/navigation.ts";
import type { ConversationLabel, WorkbenchController } from "../models/session-store.ts";

type Target = ConversationLabel | {workspaceId: string; name: string};

function archiveActivityLabel(entry: ArchiveActivity) {
  if (entry.kind === "turn") return t("archive.turn");
  const key = {job:"archive.jobs", subagent:"archive.agents", schedule:"archive.schedules"} as const;
  return t(key[entry.kind], {names: entry.items.map(item => conversationTitle(item.label || item.id)).join(", ")});
}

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
  let notice: ((session?: string) => void) | undefined;
  function dismissNotice(session?: string) { notice?.(session); }
  scope.onDispose(dismissNotice);
  function recoverFocus() {
    if (doc.activeElement === doc.body) root.querySelector<HTMLElement>('[data-composer-input]')?.focus();
  }

  function archived(result:
      | {kind: "archived" | "stoppedAndArchived"; sessionId: string; message: string}
      | {kind: "workspaceSessionsArchived"; count: number; message: string}) {
    dismissNotice();
    if (scope.disposed) return;
    const bar = doc.createElement("div");
    bar.className = "rsi-archive-notice";
    let release: (() => void) | undefined;
    let restoring = false;
    function dismiss(session?: string) {
      if (notice !== dismiss || (session && (!("sessionId" in result) || session !== result.sessionId))) return;
      notice = undefined;
      release?.();
      bar.remove();
      if (!scope.disposed) recoverFocus();
    }
    const props = (valid: () => boolean) => ({
      ...result,
      dismissToast() { if (valid()) dismiss(); },
      undo: "sessionId" in result ? async () => {
        if (notice !== dismiss || restoring || !valid()) return;
        restoring = true;
        try {
          await controller.archiveSession(result.sessionId, "restore");
          dismiss();
        } finally { restoring = false; }
      } : undefined,
    });
    const mountFallback = () => slots.mountFactory("workspace.toast.content", bar, props);
    notice = dismiss;
    root.append(bar);
    release = handles["workspace.toast"]?.mountOutlet(bar, {entryKey:result.kind, props, mountFallback}).dispose ?? mountFallback();
    // A renderer can dismiss the notice before mount returns.
    if (notice !== dismiss) release();
    else recoverFocus();
  }
  async function change(target: Target, confirmed?: "stop" | "pause") {
    if ("sessionId" in target) {
      const action = target.archived ? "restore" : confirmed ? "stop_and_archive" : "archive";
      const activity = await controller.archiveSession(target.sessionId, action);
      if (activity || target.archived) return activity;
      archived({
        kind:confirmed === "stop" ? "stoppedAndArchived" : "archived",
        sessionId:target.sessionId,
        message:t("archive.done", {title:conversationTitle(target.title, target.draftKind)}),
      });
    } else {
      const result = await controller.archiveWorkspace(target.workspaceId, !!confirmed);
      if ("conflicts" in result) return result.conflicts.flatMap(item => item.activity);
      const count = result.archivedCount;
      archived({kind:"workspaceSessionsArchived", count, message:t("archive.workspaceDone", {name:target.name, count})});
    }
    return null;
  }
  function confirm(target: Target, activity: ArchiveActivity[]) {
    const stop = activity.some(entry => entry.kind !== "schedule");
    const dialog = doc.createElement("dialog");
    dialog.className = "rsi-modal-form rsi-archive-confirm";
    const heading = doc.createElement("h2");
    heading.id = "rsi-archive-heading";
    heading.textContent = t(stop ? "archive.confirm" : "archive.pause");
    dialog.setAttribute("aria-labelledby", heading.id);
    const description = doc.createElement("p");
    description.id = "rsi-archive-target";
    description.textContent = "sessionId" in target
      ? conversationTitle(target.title, target.draftKind) : t("archive.workspaceRunning", {name:target.name});
    const list = doc.createElement("ul");
    for (const entry of activity) {
      const row = doc.createElement("li");
      row.textContent = archiveActivityLabel(entry);
      list.append(row);
    }
    const error = doc.createElement("p");
    error.setAttribute("role", "alert");
    const actions = doc.createElement("div");
    const cancel = button(doc, t("settings.cancel"));
    cancel.autofocus = true;
    cancel.onclick = () => dialog.close();
    const apply = button(doc, t(stop ? "archive.stop" : "sessionId" in target ? "archive.title" : "archive.workspace"));
    apply.onclick = async () => {
      apply.disabled = cancel.disabled = true;
      try {
        await change(target, stop ? "stop" : "pause");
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
    const content = doc.createElement("section");
    content.className = "rsi-archive-content";
    content.append(description,list);
    dialog.append(heading, content);
    if (!stop) {
      const warning = doc.createElement("p");
      warning.id = "rsi-archive-warning";
      warning.textContent = t("archive.onConfirm");
      content.append(warning);
    }
    dialog.setAttribute("aria-describedby", stop ? description.id : description.id + " rsi-archive-warning");
    dialog.append(error, actions);
    root.append(dialog);
    dialog.showModal();
  }
  function runWorkspace(workspaceId: string, name: string) {
    return run({workspaceId, name});
  }
  async function run(target: Target) {
    if (pending) return;
    pending = true;
    try {
      const activity = await change(target);
      if (activity && !scope.disposed) { confirm(target, activity); return; }
    } catch (cause) {
      controller.store.setState(s => ({...s, lastError: cause instanceof Error ? cause.message : String(cause)}));
    }
    pending = false;
  }
  function bindArchiveComposer(card: HTMLElement, input: HTMLElement) {
    let notice: HTMLDivElement | undefined;
    return (target: ConversationLabel | undefined, canArchive: boolean) => {
      if (notice?.contains(doc.activeElement)) input.focus({preventScroll:true});
      notice?.remove();
      notice = undefined;
      if (!target?.archived) return;
      dismissNotice(target.sessionId);
      const row = notice = doc.createElement("div");
      row.className = "rsi-composer-archive";
      const label = doc.createElement("span");
      label.setAttribute("role", "status");
      label.textContent = t(canArchive ? "archive.send" : "archive.askOwner");
      row.append(label);
      if (canArchive) {
        const restore = button(doc, t("nav.unarchive"));
        restore.dataset.action = "unarchive-active";
        restore.onclick = () => { if (row.isConnected) void run(target); };
        row.append(restore);
      }
      card.prepend(row);
    };
  }
  return {run, runWorkspace, dismissNotice, bindArchiveComposer};
}

export function confirmDelete(root:HTMLElement, controller:WorkbenchController, item:ConversationLabel) {
  const doc = root.ownerDocument;
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-modal-form rsi-archive-confirm";
  dialog.dataset.deleteSession = item.sessionId;
  const heading = doc.createElement("h2");
  heading.textContent = t("delete.title");
  heading.id = "rsi-delete-heading";
  const content = doc.createElement("section");
  content.className = "rsi-archive-content";
  content.id = "rsi-delete-description";
  const warning = doc.createElement("p");
  warning.textContent = t("delete.warning");
  content.append(conversationTitle(item.title), warning);
  dialog.setAttribute("aria-labelledby", heading.id);
  dialog.setAttribute("aria-describedby", content.id);
  const actions = doc.createElement("div");
  const cancel = button(doc,t("settings.cancel"));
  cancel.autofocus = true;
  cancel.onclick = () => dialog.close();
  const apply = button(doc,t("delete.action"));
  apply.onclick = () => {
    dialog.close();
    void controller.deleteSession(item.sessionId);
  };
  actions.append(cancel,apply);
  dialog.onclose = () => dialog.remove();
  dialog.append(heading,content,actions);
  root.append(dialog);
  dialog.showModal();
}
