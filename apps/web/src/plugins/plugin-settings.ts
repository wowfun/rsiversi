import type { SlotAuthorityHandle, SlotRegistry } from "../kernel/slots.ts";
import { t } from "../kernel/i18n.ts";
import { LocalDiagnostics, type MuxClient } from "../kernel/mux-client.ts";
import { changeSettings, credentialEditor, mountAccount, pluginControls, readSettings, settingsError, type Configuration } from "./plugin-configuration.ts";
import { mountMcpSettings } from "./plugin-mcp.ts";

export const pluginPages = ["subagent", "search", "loop", "shell", "mcp", "diagnostics"] as const;
export type PluginPage = typeof pluginPages[number];

const settings = {
  shell: { namespace: "rsi.shell", fields: [["timeout_ms", 1, 570000], ["output_bytes", 1, 262144]] },
  loop: { namespace: "rsi.agent-loop", fields: [["max_parallel_tool_calls", 1]] },
  subagent: { namespace: "rsi.subagent", fields: [["max_depth", 0, 8], ["max_live", 1, 4095]] },
  search: { namespace: "rsi.retrieval", fields: [["web_fetch"], ["web_search"]] },
} satisfies Record<string, { namespace:string; fields: [string, number?, number?][] }>;

export function mountPluginSettings(panel: HTMLElement, page: PluginPage, mux: MuxClient, slots: SlotRegistry,
    back?: () => void, control?: SlotAuthorityHandle) {
  const { element, button } = pluginControls(panel.ownerDocument);
  const title = element("h2", t("pluginSettings." + page));
  title.tabIndex = -1;
  const body = element("div");
  panel.dataset.pluginSettings = page;
  const heading = element("div", "", "rsi-plugin-heading");
  const actions = element("div");
  heading.append(title);
  if (control) heading.append(actions);
  panel.replaceChildren(heading, element("p", t("pluginSettings." + page + ".hint"), "rsi-muted-note"), body);
  const outlet = control?.mountOutlet(actions, {entryKey: page});
  if (back) {
    panel.prepend(button(t("pluginSettings.back"), back, "rsi-btn-ghost"));
    title.focus();
  }
  const content = page === "diagnostics" ? diagnostics(body, mux)
    : page === "mcp" ? mountMcpSettings(body, mux, slots) : options(body, mux, slots, settings[page]);
  return {
    dismiss: content.dismiss,
    dispose() {
      outlet?.dispose();
      content.dispose();
    },
  };
}

type Fields = Record<string, number | boolean>;

function options(panel: HTMLElement, mux: MuxClient, slots: SlotRegistry,
    {namespace, fields}: {namespace: string; fields: [string, number?, number?][]}) {
  const {element, button, field} = pluginControls(panel.ownerDocument);
  const lifetime = new AbortController();
  const {signal} = lifetime;
  const notice = element("p");
  notice.setAttribute("role", "status");
  const reload = button(t("browser.reload"), () => void load(true));
  const form = element("form");
  form.autocomplete = "off";
  const controls = element("fieldset", "", "rsi-plugin-form");
  const inputs = fields.map(([name, min, max]) => {
    const {row, input} = field(name, t("pluginSettings." + name), min === undefined ? "checkbox" : "number");
    if (min !== undefined) {
      input.required = true;
      input.min = String(min);
      if (max !== undefined) input.max = String(max);
      input.inputMode = "numeric";
      row.append(element("small", max === undefined
        ? t("pluginSettings.minimum", {min}) : t("pluginSettings.range", {min, max}), "rsi-muted-note"));
    }
    controls.append(row);
    return input;
  });
  const save = element("button", t("preset.save"), "rsi-btn rsi-btn-primary");
  save.type = "submit";
  const actions = element("div", "", "rsi-inline-row");
  actions.append(save, reload);
  form.append(controls, actions, notice);
  panel.append(form);
  const dismiss = namespace === "rsi.retrieval"
    ? mountAccount(panel, slots, "exa", t("pluginSettings.exa"), (section, signal) => credentialEditor(section, mux, signal))
    : undefined;
  let accepted: Configuration<Fields> | undefined;

  function changes() {
    const edits: Fields = {};
    for (const input of inputs) {
      const value = input.type === "checkbox" ? input.checked : input.valueAsNumber;
      if (value !== accepted?.value[input.name]) edits[input.name] = value;
    }
    return edits;
  }

  function show(snapshot: Configuration<Fields>) {
    accepted = snapshot;
    for (const input of inputs) {
      const value = snapshot.value[input.name];
      if (input.type === "checkbox") input.checked = value === true;
      else input.value = String(value);
    }
    controls.hidden = false;
    save.hidden = false;
    save.disabled = true;
    reload.hidden = true;
  }

  async function load(moveFocus = false) {
    reload.disabled = controls.disabled = save.disabled = true;
    notice.textContent = t("plugin.state.loading");
    try {
      const snapshot = await readSettings<Fields>(mux, namespace, signal);
      if (signal.aborted) return;
      show(snapshot);
      notice.textContent = "";
    } catch (error) {
      notice.textContent = settingsError(error);
      reload.hidden = false;
    } finally {
      controls.disabled = reload.disabled = false;
    }
    if (moveFocus && accepted) inputs[0]?.focus();
  }

  form.addEventListener("input", () => {
    save.disabled = !reload.hidden || Object.keys(changes()).length === 0;
    if (reload.hidden) notice.textContent = "";
  });
  form.addEventListener("submit", async event => {
    event.preventDefault();
    if (!accepted || save.disabled) return;
    const edits = changes();
    controls.disabled = save.disabled = true;
    notice.textContent = t("pluginSettings.saving");
    try {
      const snapshot = await changeSettings<Fields>(mux, namespace, accepted, edits, signal);
      if (signal.aborted) return;
      show(snapshot);
      notice.textContent = t("pluginSettings.saved");
    } catch (error) {
      notice.textContent = settingsError(error);
      reload.hidden = false;
    } finally {
      controls.disabled = false;
    }
  });
  controls.hidden = reload.hidden = save.hidden = true;
  void load();
  return {dismiss, dispose() { dismiss?.(); lifetime.abort(); }};
}

function diagnostics(panel: HTMLElement, mux: MuxClient) {
  const {element, button, field} = pluginControls(panel.ownerDocument);
  const {row, input} = field("diagnostics", t("diagnostics.switch"), "checkbox");
  const list = element("ol", "", "rsi-diagnostics");
  const state = element("p");
  state.setAttribute("role", "status");
  const clear = button(t("diagnostics.clear"), () => {
    if (mux.diagnostics) mux.diagnostics.events.length = 0;
    render();
    input.focus();
  });
  let time: Intl.DateTimeFormat | undefined;
  function append({at, kind}: LocalDiagnostics["events"][number]) {
    time ??= new Intl.DateTimeFormat(undefined, {timeStyle: "medium"});
    state.textContent = "";
    clear.hidden = false;
    const item = element("li");
    item.append(element("time", time.format(at)), t("diagnostics." + kind));
    list.prepend(item);
    if (list.childElementCount > mux.diagnostics!.events.length) list.lastChild!.remove();
  }
  function render() {
    const log = mux.diagnostics;
    input.checked = !!log;
    clear.hidden = !log?.events.length;
    state.textContent = !log ? t("diagnostics.off") : !log.events.length ? t("diagnostics.empty") : "";
    list.replaceChildren();
    if (log) {
      log.onEvent = append;
      log.events.forEach(append);
    }
  }
  input.onchange = () => {
    mux.diagnostics = input.checked ? new LocalDiagnostics() : undefined;
    render();
  };
  panel.append(row, clear, state, list);
  render();
  return {
    dismiss: undefined,
    dispose() {
      input.onchange = null;
      if (mux.diagnostics) mux.diagnostics.onEvent = undefined;
    },
  };
}
