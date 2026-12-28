import { localeStore, t } from "../kernel/i18n.ts";
import { MuxCallError } from "../kernel/mux-client.ts";
import { SESSION_API, type WorkbenchController } from "../models/session-store.ts";

interface ChatImportLimits {
  max_sessions: number;
  max_conversation_bytes: number;
  max_exchanges: number;
  max_title_bytes: number;
}

const api = "/api/v2/" + SESSION_API + "/session/";

export function chatImportRow(host: HTMLElement, controller: WorkbenchController) {
  const doc = host.ownerDocument;
  const row = doc.createElement("div");
  row.className = "rsi-field";
  const text = doc.createElement("div");
  text.className = "rsi-field-text";
  const title = doc.createElement("label");
  const description = doc.createElement("small");
  text.append(title, description);
  const open = doc.createElement("button");
  open.type = "button";
  open.className = "rsi-btn";
  open.dataset.action = "open-chat-import";
  open.setAttribute("aria-haspopup", "dialog");
  title.htmlFor = open.id = "rsi-open-chat-import";
  row.append(text, open);
  host.className = "rsi-chat-import";
  host.append(row);
  let modal: ReturnType<typeof chatImportDialog> | undefined;
  open.onclick = () => (modal ??= chatImportDialog(host, controller)).show();
  function label() {
    title.textContent = t("chatImport.title");
    description.textContent = t("chatImport.description");
    open.textContent = t("chatImport.open");
    modal?.render();
  }
  label();
  const unsubscribe = localeStore.subscribe(label);
  return () => {
    unsubscribe();
    modal?.dispose();
  };
}

function chatImportDialog(host: HTMLElement, controller: WorkbenchController) {
  const doc = host.ownerDocument;
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-modal-form rsi-import-dialog";
  const heading = doc.createElement("h2");
  heading.id = "rsi-import-title";
  dialog.setAttribute("aria-labelledby", heading.id);
  const input = doc.createElement("input");
  input.type = "file";
  input.accept = ".zip,application/zip";
  input.hidden = true;
  const choose = doc.createElement("button");
  choose.type = "button";
  choose.className = "rsi-import-drop";
  choose.autofocus = true;
  choose.dataset.action = "choose-chat-archive";
  const details = doc.createElement("section");
  details.className = "rsi-import-selection";
  const filename = doc.createElement("bdi");
  const change = doc.createElement("span");
  choose.append(filename, change);
  const limitsLabel = doc.createElement("small");
  const destination = doc.createElement("label");
  const workspace = doc.createElement("select");
  workspace.className = "rsi-select";
  destination.htmlFor = workspace.id = "rsi-import-workspace";
  const path = doc.createElement("bdi");
  path.id = "rsi-import-path";
  workspace.setAttribute("aria-describedby", path.id);
  function showPath() {
    path.textContent = workspace.selectedOptions[0]?.title ?? "";
  }
  workspace.onchange = showPath;
  const help = doc.createElement("small");
  help.id = "rsi-import-help";
  const actions = doc.createElement("div");
  const cancel = doc.createElement("button");
  cancel.className = "rsi-btn rsi-btn-ghost";
  const submit = doc.createElement("button");
  submit.className = "rsi-btn rsi-btn-primary";
  cancel.type = submit.type = "button";
  submit.dataset.action = "import-chat";
  submit.setAttribute("aria-describedby", help.id);
  actions.append(cancel, submit);
  details.append(input, choose, limitsLabel, destination, workspace, path, help);
  const status = doc.createElement("div");
  status.setAttribute("role", "status");
  dialog.append(heading, details, status, actions);
  host.append(dialog);

  let limits: ChatImportLimits | null = null;
  let checking: AbortController | undefined;
  let file: File | undefined;
  let worker: Worker | undefined;
  let saving = false;
  let stopped = false;
  let saved = 0;
  let skipped = 0;
  let total = 0;
  let notice = "";

  function render() {
    const busy = !!worker;
    heading.textContent = t("chatImport.title");
    limitsLabel.textContent = limits ? t("chatImport.limit", {limit: limits.max_sessions}) : "";
    change.textContent = t(file ? "chatImport.replace" : "chatImport.choose");
    choose.disabled = workspace.disabled = busy;
    filename.textContent = file?.name ?? t("chatImport.drop");
    destination.textContent = t("chatImport.workspace");
    help.textContent = t(workspace.value ? "chatImport.help" : "chatImport.noWorkspace");
    cancel.textContent = t(busy ? "chatImport.stop" : details.hidden ? "settings.close" : "settings.cancel");
    cancel.disabled = busy && stopped;
    submit.hidden = busy || details.hidden;
    submit.disabled = !file || !workspace.value || !!checking;
    submit.textContent = t(checking ? "chatImport.checking" : file && !limits ? "chatImport.retry" : "chatImport.start");
    announce(notice);
  }

  function announce(key: string) {
    notice = key;
    status.textContent = key ? t("chatImport." + key, { saved, skipped, total }) : "";
  }

  async function readLimits() {
    const request = checking = new AbortController();
    const result = await controller.mux.call<ChatImportLimits | null>(
      api + "chat-import-limits/1/read", null, request.signal,
    ).catch(() => null);
    if (request.signal.aborted) return;
    checking = undefined;
    limits = result;
    if (!limits) notice = "unavailable";
    render();
  }

  function select(next: File) {
    if (worker) return;
    if (!next.name.toLowerCase().endsWith(".zip") && next.type !== "application/zip" && next.type !== "application/x-zip-compressed") {
      notice = "invalid";
    } else if (next.size > 5 * 1024 ** 3) {
      notice = "tooLarge";
    } else {
      notice = "";
      file = next;
      if (!limits && !checking) void readLimits();
    }
    render();
    if (next === file) workspace.focus();
  }

  function finish(result: string) {
    worker?.terminate();
    worker = undefined;
    if (saved || result === "unknown") void controller.refreshRecentSessions();
    if (saved || result === "unknown" || result === "stopped") {
      file = undefined;
      details.hidden = true;
    }
    notice = result;
    render();
    if (dialog.open) (details.hidden ? cancel : choose).focus();
  }

  function stop() {
    stopped = true;
    if (saving) {
      notice = "stopping";
      render();
    } else finish("stopped");
  }

  function show() {
    const { workspaces, activeWorkspaceId } = controller.store.getSnapshot();
    workspace.replaceChildren(...workspaces.map(item => {
      const option = new Option(item.name, item.id, false, item.id === activeWorkspaceId);
      option.title = item.location.kind === "ssh" ? item.location.target + ":" + item.path : item.path;
      return option;
    }));
    showPath();
    details.hidden = false;
    notice = "";
    render();
    dialog.showModal();
  }
  choose.onclick = () => input.click();
  input.onchange = () => {
    const next = input.files?.[0];
    input.value = "";
    if (next) select(next);
  };
  dialog.ondragover = event => {
    if (!event.dataTransfer?.types.includes("Files")) return;
    event.stopPropagation();
    event.preventDefault();
    event.dataTransfer.dropEffect = worker || details.hidden ? "none" : "copy";
    choose.classList.toggle("is-dragging", !worker);
  };
  dialog.ondragleave = event => {
    if (!(event.relatedTarget instanceof Node && dialog.contains(event.relatedTarget))) choose.classList.remove("is-dragging");
  };
  dialog.ondrop = event => {
    if (!event.dataTransfer?.types.includes("Files")) return;
    event.stopPropagation();
    event.preventDefault();
    choose.classList.remove("is-dragging");
    const next = event.dataTransfer.files[0];
    if (next && !details.hidden) select(next);
  };
  function dismiss() {
    if (worker) return stop();
    checking?.abort();
    checking = undefined;
    file = undefined;
    filename.textContent = "";
    workspace.replaceChildren();
    path.textContent = "";
    choose.classList.remove("is-dragging");
    dialog.close();
  }
  dialog.oncancel = event => {
    event.preventDefault();
    dismiss();
  };
  cancel.onclick = dismiss;

  submit.onclick = () => {
    if (!file || !workspace.value || worker || checking) return;
    if (!limits) {
      notice = "";
      void readLimits();
      render();
      return;
    }
    stopped = false;
    saved = skipped = total = 0;
    notice = "reading";
    try {
      const reader = new Worker("/document/assets/chat-import.js");
      worker = reader;
      reader.onerror = () => finish("failed");
      reader.onmessage = async ({ data }) => {
        if (data.error) return finish(data.error);
        ({ total, skipped } = data);
        if (!data.body) return finish(saved ? "done" : "noChats");
        saving = true;
        announce("progress");
        try {
          const result = await controller.mux.httpCall<{ enrolled: boolean }>(
            api + "import-chat/1/mutation", data.body);
          saved++;
          if (!result.enrolled) return finish("notEnrolled");
        } catch (error) {
          return finish(error instanceof MuxCallError && error.kind === "outcome_unknown" ? "unknown" : "failed");
        } finally {
          saving = false;
        }
        if (stopped) return finish("stopped");
        reader.postMessage(saved);
      };
      worker.postMessage({ file, workspace_id: workspace.value, limits });
      render();
      cancel.focus();
    } catch {
      finish("failed");
    }
  };
  return {
    show,
    render,
    dispose() {
      if (dialog.open) dialog.close();
      checking?.abort();
      if (worker) stop();
    },
  };
}
