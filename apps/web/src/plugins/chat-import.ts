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
  const input = doc.createElement("input");
  input.type = "file";
  input.accept = ".zip,application/zip";
  input.hidden = true;
  const choose = doc.createElement("button");
  choose.type = "button";
  choose.className = "rsi-btn";
  choose.dataset.action = "choose-chat-archive";
  title.htmlFor = choose.id = "rsi-choose-chat-archive";
  row.append(text, input, choose);
  const details = doc.createElement("div");
  details.className = "rsi-import-selection";
  const filename = doc.createElement("bdi");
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
  details.append(filename, destination, workspace, path, help, actions);
  const status = doc.createElement("div");
  status.setAttribute("role", "status");
  host.className = "rsi-chat-import";
  host.append(row, details, status);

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
    title.textContent = t("chatImport.title");
    description.textContent = limits
      ? t("chatImport.limit", {limit: limits.max_sessions}) : t("chatImport.description");
    choose.textContent = t(file ? "chatImport.replace" : "chatImport.choose");
    choose.disabled = workspace.disabled = busy;
    details.hidden = !file;
    filename.textContent = file?.name ?? "";
    destination.textContent = t("chatImport.workspace");
    help.textContent = t(workspace.value ? "chatImport.help" : "chatImport.noWorkspace");
    cancel.textContent = t(busy ? "chatImport.stop" : "settings.cancel");
    cancel.disabled = busy && stopped;
    submit.hidden = busy;
    submit.disabled = !workspace.value || !!checking;
    submit.textContent = t(checking ? "chatImport.checking" : limits ? "chatImport.start" : "chatImport.retry");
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
      const { workspaces, activeWorkspaceId } = controller.store.getSnapshot();
      const selected = workspace.value || activeWorkspaceId;
      workspace.replaceChildren(...workspaces.map(item => {
        const option = new Option(item.name, item.id, false, item.id === selected);
        option.title = item.location.kind === "ssh" ? item.location.target + ":" + item.path : item.path;
        return option;
      }));
      showPath();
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
    if (saved || result === "unknown" || result === "stopped") file = undefined;
    notice = result;
    render();
    if (host.isConnected) choose.focus({ preventScroll: true });
  }

  function stop() {
    stopped = true;
    if (saving) {
      notice = "stopping";
      render();
    } else finish("stopped");
  }

  choose.onclick = () => input.click();
  input.onchange = () => {
    const next = input.files?.[0];
    input.value = "";
    if (next) select(next);
  };
  host.ondragover = event => {
    if (event.dataTransfer?.types.includes("Files")) event.preventDefault();
  };
  host.ondrop = event => {
    event.preventDefault();
    const next = event.dataTransfer?.files[0];
    if (next) select(next);
  };
  cancel.onclick = () => {
    if (worker) return stop();
    checking?.abort();
    checking = undefined;
    file = undefined;
    notice = "";
    render();
    choose.focus();
  };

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
      const reader = new Worker("/assets/chat-import.js");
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
  render();
  const unsubscribe = localeStore.subscribe(render);
  return () => {
    choose.onclick = cancel.onclick = submit.onclick = null;
    input.onchange = workspace.onchange = null;
    host.ondragover = host.ondrop = null;
    unsubscribe();
    checking?.abort();
    if (worker) stop();
  };
}
