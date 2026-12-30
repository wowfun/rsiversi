import type { WorkbenchController } from "../models/session-store.ts";
import { pluginControls } from "./plugin-controls.ts";
import { isTaskPage, mountAuxiliaryModels, type TaskPage } from "./auxiliary-models.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";
import { t } from "../kernel/i18n.ts";
import { LocalDiagnostics, MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { preferenceSwitch } from "../primitives/preference-switch.ts";
import { SETTINGS_API, changeSettings, type Configuration, type ModelRefWire } from "../models/setup-store.ts";
import { pluginArtwork } from "./plugin-artwork.ts";
import { subagentModels, type ModelPolicy } from "./subagent-models.ts";
import { icon, type Illustration, type WorkbenchIcon } from "../primitives/icon.ts";
import {
  credentialEditor,
  describeSettings,
  mountAccount,
  readRetrievalProviders,
  settingsError,
  type RetrievalProviderInfo,
} from "./plugin-configuration.ts";

const settings = {
  shell: { namespace: "rsi.shell", fields: [["timeout_ms", 1, 570000], ["output_bytes", 1, 262144]] },
  loop: { namespace: "rsi.agent-loop", fields: [["max_parallel_tool_calls", 1]] },
  subagent: { namespace: "rsi.subagent", fields: [["max_depth", 0, 8], ["max_live", 1, 4095]] },
  search: { namespace: "rsi.retrieval", fields: [] },
} satisfies Record<string, { namespace: string; fields: [string, number, number?][] }>;

export type PluginPage = keyof typeof settings | TaskPage | "mcp" | "diagnostics" | "session-search";

export const pageArtwork: Record<PluginPage, WorkbenchIcon | Illustration> = {
  subagent: pluginArtwork.subagent,
  search: pluginArtwork.search,
  loop: pluginArtwork.loop,
  shell: pluginArtwork.terminal,
  titles: pluginArtwork.default,
  "auto-review": pluginArtwork.autoReview,
  "session-search": "search",
  timeline: "activity",
  translation: "globe",
  mcp: pluginArtwork.mcp,
  diagnostics: pluginArtwork.diagnostics,
};

export function mountPluginSettings(
  panel: HTMLElement,
  page: Exclude<PluginPage, "mcp">,
  controller: Pick<WorkbenchController,"mux"|"setup"|"hostOwner">,
  slots: SlotRegistry,
  back?: () => void,
  handles?: InstalledWorkbenchComposition["handles"],
) {
  const {mux} = controller;
  const doc = panel.ownerDocument;
  const { element, button } = pluginControls(doc);
  const title = element("h2", t("pluginSettings." + page));
  title.tabIndex = -1;
  const body = element("div", "", "rsi-plugin-detail-body");
  panel.dataset.pluginSettings = page;
  const hero = element("div", "", "rsi-plugin-hero");
  const iconBox = element("span", "", "rsi-plugin-hero-icon");
  iconBox.setAttribute("aria-hidden", "true");
  iconBox.append(icon(doc, pageArtwork[page]));
  const heading = element("div", "", "rsi-plugin-heading");
  const actions = element("div");
  heading.append(title);
  heading.append(actions);
  const copy = page in settings ? ".summary" : ".hint";
  const description = element("p", t("pluginSettings." + page + copy), "rsi-muted-note rsi-plugin-hero-desc");
  hero.append(iconBox, heading, description);
  const preview = element("div");
  panel.replaceChildren(hero, preview, body);
  const placement = {entryKey:page, focusOnRemoval:() => title.focus()};
  const outlet = handles?.["plugins.item.control"]?.mountOutlet(actions, {...placement, props:{view:"detail"}});
  const sample = handles?.["plugins.item.preview"]?.mountOutlet(preview, placement);
  if (back) {
    const backBtn = button(t("pluginSettings.back"), back, "rsi-btn-ghost rsi-plugin-back");
    backBtn.prepend(icon(doc, "chevron-right"));
    panel.prepend(backBtn);
    title.focus();
  }
  const content: {dismiss?:()=>void; dispose():void} = page === "diagnostics"
    ? diagnostics(body, mux)
    : page === "auto-review" || page === "session-search" ? liveSwitches(body, controller, page)
    : isTaskPage(page) ? mountAuxiliaryModels(body, controller, page)
    : options(body, controller, slots, settings[page]);
  return {
    dismiss: content.dismiss,
    dispose() {
      outlet?.dispose();
      sample?.dispose();
      content.dispose();
    },
  };
}

type FieldValue = number | string | boolean | ModelRefWire | ModelRefWire[];
type Fields = Record<string, FieldValue | undefined> & ModelPolicy;

function options(
  panel: HTMLElement,
  {mux,setup,hostOwner}: Pick<WorkbenchController,"mux"|"setup"|"hostOwner">,
  slots: SlotRegistry,
  { namespace, fields }: { namespace: string; fields: [string, number, number?][] },
) {
  const doc = panel.ownerDocument;
  const { element, button } = pluginControls(doc);
  const lifetime = new AbortController();
  const { signal } = lifetime;
  const isSubagent = namespace === "rsi.subagent";
  const isRetrieval = namespace === "rsi.retrieval";
  const notice = element("p");
  notice.setAttribute("role", "status");
  notice.tabIndex = -1;
  const reload = button(t("browser.reload"), () => void load());
  const form = element("form");
  form.autocomplete = "off";
  const controls = element("fieldset", "", "rsi-plugin-form");
  if (isRetrieval) controls.dataset.section = "retrieval-providers";

  const fieldMeta = new Map<string, { badge: HTMLElement; resetBtn: HTMLButtonElement; field:string }>();
  function makeOverrideMeta(fieldName: string, labelText: string) {
    const meta = element("span", "", "rsi-plugin-field-meta");
    const badge = element("span", t("pluginSettings.overridden"), "rsi-pill rsi-overridden-badge");
    badge.dataset.overriddenField = fieldName;
    badge.hidden = true;
    const resetBtn = button(t("pluginSettings.resetField"), () => void editOneField(fieldName), "rsi-btn-ghost rsi-field-reset");
    resetBtn.dataset.action = `reset-field-${fieldName}`;
    resetBtn.hidden = true;
    meta.append(badge, resetBtn);
    fieldMeta.set(fieldName, { badge, resetBtn, field:labelText });
    return meta;
  }

  function readScalar(ctrl: HTMLInputElement | HTMLSelectElement): string | number {
    if (ctrl.tagName === "SELECT") return ctrl.value;
    return (ctrl as HTMLInputElement).valueAsNumber;
  }

  function writeScalar(ctrl: HTMLInputElement | HTMLSelectElement, value: FieldValue | undefined) {
    if (ctrl.tagName === "SELECT") {
      retrieval?.write(ctrl.name, String(value));
    } else {
      ctrl.value = String(value);
    }
  }

  let limitsGrid: HTMLElement | undefined;
  if (isSubagent) {
    const limitsSection = element("section", "", "rsi-plugin-section is-flush");
    limitsSection.append(element("h3", t("pluginSettings.subagent.limitsSection"), "rsi-plugin-section-title"));
    limitsGrid = element("div", "", "rsi-subagent-limits");
    limitsSection.append(limitsGrid);
    controls.append(limitsSection);
  }

  function retrievalControls() {
    function provider(kind: "search" | "fetch") {
      const id = "plugin-config-web-" + kind;
      const name = "web_" + kind;
      const label = t("pluginSettings.search." + kind + "Section");
      const section = element("section", "", "rsi-web-provider-section");
      const head = element("div", "", "rsi-plugin-field-head");
      const heading = element("h3", label, "rsi-plugin-section-title");
      heading.id = id + "-section";
      section.setAttribute("aria-labelledby", heading.id);
      head.append(heading, makeOverrideMeta(name, label));
      const box = element("div", "", "rsi-web-provider-field");
      const input = element("select", "", "rsi-select");
      input.name = name;
      input.id = id + "-provider";
      input.setAttribute("aria-labelledby", heading.id);
      const off = element("option", t("pluginSettings.search.disabled"));
      off.value = "disabled";
      input.append(off);
      const hint = element("p", "", "rsi-plugin-hint");
      hint.id = input.id + "-hint";
      input.setAttribute("aria-describedby", hint.id);
      const field = element("span", "", "rsi-plugin-control");
      field.append(input, icon(doc, "chevron-down"));
      head.hidden = field.hidden = true;
      section.hidden = kind === "fetch";
      box.append(field, hint);
      section.append(head, box);
      controls.append(section);
      let choices: RetrievalProviderInfo[] | undefined;
      let missing: HTMLOptionElement | undefined;
      function labelFor(id: string, fallback: string) {
        const key = "pluginSettings.search.provider." + id;
        const label = t(key);
        return key === label ? fallback : label;
      }
      function write(value: string) {
        section.hidden = head.hidden = field.hidden = false;
        const choice = choices?.find(item => item.id === value);
        missing?.remove();
        missing = undefined;
        if (value !== off.value && !choice) {
          const label = labelFor(value, value);
          missing = element("option", choices ? `${label} (${t("pluginSettings.unavailableBadge")})` : label);
          missing.value = value;
          missing.disabled = true;
          input.append(missing);
        }
        input.value = value;
        hint.dataset.retrievalProvider = value;
        if (choices?.length === 0) {
          hint.textContent = t("pluginSettings.search.noProviders");
          return;
        }
        if (missing && choices) {
          hint.textContent = t("pluginSettings.search.unavailableHint");
          return;
        }
        const key = "pluginSettings.search." + (value === off.value ? kind + "DefaultHint" : "hint." + value);
        const text = t(key);
        hint.textContent = text === key ? choice?.description ?? "" : text;
      }
      function show(list: RetrievalProviderInfo[]) {
        choices = list;
        const current = input.value;
        input.replaceChildren(off, ...list.map(info => {
          const item = element("option", labelFor(info.id, info.title));
          item.value = info.id;
          return item;
        }));
        if (!field.hidden) write(current);
      }
      input.addEventListener("change", () => write(input.value));
      return {box, input, show, write};
    }

    const search = provider("search");
    const fetch = provider("fetch");
    const status = element("div", "", "rsi-plugin-status-slot");
    const keys = element("div", "", "rsi-retrieval-keys");
    search.box.append(status, keys);
    const accounts = (["exa", "deepseek"] as const).map(key =>
      mountAccount(keys, slots, key, t("pluginSettings." + key), (host, signal) => credentialEditor(host, mux, signal, key)));
    async function discover() {
      const loading = element("p", t("pluginSettings.search.providersLoading"), "rsi-plugin-hint");
      loading.setAttribute("role", "status");
      status.replaceChildren(loading);
      try {
        const providers = await readRetrievalProviders(mux, signal);
        if (signal.aborted) return;
        search.show(providers.search);
        fetch.show(providers.fetch);
        status.replaceChildren();
      } catch {
        if (signal.aborted) return;
        const row = element("div", "", "rsi-inline-row rsi-plugin-provider-error");
        row.setAttribute("role", "alert");
        const retry = button(t("pluginSettings.subagent.catalogRetry"), () => {
          if (search.input.disabled) (reload.hidden ? notice : reload).focus();
          else search.input.focus();
          void discover();
        }, "rsi-btn-ghost");
        retry.dataset.action = "retry-retrieval-providers";
        row.append(element("span", t("pluginSettings.search.providersFailed")), retry);
        status.replaceChildren(row);
      }
    }
    void discover();
    return {
      inputs: [search.input, fetch.input],
      write(name: string, value: string) { (name === search.input.name ? search : fetch).write(value); },
      dismiss() { for (const dismiss of accounts) dismiss(); },
    };
  }

  const retrieval = isRetrieval ? retrievalControls() : undefined;
  const inputs: (HTMLInputElement | HTMLSelectElement)[] = retrieval?.inputs ?? fields.map(([name, min, max]) => {
    const labelText = t("pluginSettings." + name);
    const meta = makeOverrideMeta(name, labelText);
    const input = element("input");
    input.name = name;
    const id = `rsi-plugin-${namespace.replace(/\./g, "-")}-${name}`;
    input.id = id;
    input.type = "number";
    input.className = "rsi-input";
    input.required = true;
    input.min = String(min);
    if (max !== undefined) input.max = String(max);
    input.inputMode = "numeric";
    const wrap = element("div", "", isSubagent ? "rsi-plugin-field is-grid-cell" : "rsi-plugin-field");
    const head = element("div", "", "rsi-plugin-field-head");
    const lbl = element("label", labelText);
    lbl.htmlFor = id;
    const field = element("label", "", "rsi-plugin-control");
    field.append(input);
    if (isSubagent) {
      const labelGroup = element("div", "", "rsi-plugin-label-group");
      const helpBody = element("p", t("pluginSettings." + name + ".help"), "rsi-plugin-help-body");
      helpBody.id = id + "-hint";
      helpBody.hidden = true;
      input.setAttribute("aria-describedby", helpBody.id);
      const helpBtn = element("button", "", "rsi-plugin-help-btn");
      helpBtn.type = "button";
      helpBtn.setAttribute("aria-label", labelText);
      helpBtn.setAttribute("aria-controls", helpBody.id);
      helpBtn.setAttribute("aria-expanded", "false");
      helpBtn.append(icon(doc, "role-info"));
      helpBtn.addEventListener("click", () => {
        const nextOpen = helpBody.hidden;
        helpBody.hidden = !nextOpen;
        helpBtn.setAttribute("aria-expanded", String(nextOpen));
      });
      labelGroup.append(lbl, helpBtn);
      head.append(labelGroup, meta);
      wrap.append(head, field, helpBody);
      limitsGrid!.append(wrap);
    } else {
      head.append(lbl, meta);
      const hint = element("p", t("pluginSettings." + name + ".hint"), "rsi-plugin-hint");
      hint.id = id + "-hint";
      input.setAttribute("aria-describedby",hint.id);
      wrap.append(head, field, hint);
      controls.append(wrap);
    }
    return input;
  });

  const models = isSubagent ? subagentModels(controls, setup, signal, makeOverrideMeta, changed,
    fields => void editOneField("enabled", fields)) : undefined;

  const save = element("button", t("pluginSettings.save"), "rsi-btn rsi-btn-primary rsi-plugin-save");
  save.type = "submit";
  const actions = element("div", "", "rsi-inline-row rsi-plugin-actions");
  const discard = button(t("pluginSettings.discard"), () => {
    if (!accepted || busy) return;
    notice.textContent = "";
    show(accepted);
    syncSaveState();
    inputs[0]?.focus();
  }, "rsi-btn-ghost");
  discard.dataset.action = "discard-plugin-settings";
  discard.hidden = true;
  actions.append(save, discard, reload);
  if (isRetrieval) form.append(notice, actions, controls);
  else form.append(controls, actions, notice);
  panel.append(form);

  let accepted: Configuration<Fields> | undefined;
  let overridden = new Set<string>();
  let writable = true;
  let busy = false;

  let providerWritable = false;
  function syncAccess() {
    writable = providerWritable && (!isSubagent || hostOwner.getSnapshot() === true);
    if (accepted && !busy) {
      if (reload.hidden) notice.textContent = writable ? "" : t("pluginSettings.readOnly");
      setBusy(false);
    }
  }

  function syncSaveState() {
    const saved = accepted?.value;
    if (!saved) {
      save.disabled = true;
      return;
    }
    const modelState = models?.sync(!writable || !reload.hidden);
    const invalid = modelState?.invalid;
    const hasChanges = modelState?.dirty || inputs.some(input => readScalar(input) !== saved[input.name]);
    save.disabled = busy || !writable || !reload.hidden || invalid || !hasChanges;
    discard.hidden = !writable || !reload.hidden || !hasChanges;
  }

  function setBusy(pending: boolean) {
    if (signal.aborted) return;
    busy = pending;
    const disabled = busy || !accepted || !writable;
    reload.disabled = busy;
    discard.disabled = busy;
    controls.disabled = !isRetrieval && disabled;
    for (const input of inputs) input.disabled = disabled;
    for (const [name, { badge, resetBtn, field }] of fieldMeta) {
      resetBtn.disabled = disabled || !reload.hidden;
      if (busy) continue;
      badge.hidden = resetBtn.hidden = !overridden.has(name);
      if (!resetBtn.hidden) {
        const action = models?.requiredField === name ? "pluginSettings.subagent.stopReset" : "pluginSettings.resetField";
        resetBtn.textContent = t(action);
        resetBtn.setAttribute("aria-label", t(action + "Label",{field}));
      }
    }
    if (busy) save.disabled = true;
    else syncSaveState();
  }

  function beginRequest(fallback: HTMLElement = notice) {
    const active = doc.activeElement;
    const restore = active && form.contains(active) ? inputs.find(input => input === active) ?? fallback : undefined;
    setBusy(true);
    return () => {
      if (signal.aborted) return;
      setBusy(false);
      const current = doc.activeElement;
      if (!restore || (current !== active && current !== doc.body)) return;
      if (!reload.hidden) reload.focus();
      else (writable ? restore : notice).focus();
    };
  }

  function show(snapshot: Configuration<Fields>) {
    if (!accepted && isRetrieval) form.append(actions, notice);
    accepted = snapshot;
    for (const input of inputs) {
      writeScalar(input, snapshot.value[input.name]);
    }
    models?.restore(snapshot.value);
    controls.hidden = false;
    save.hidden = false;
    reload.hidden = true;
    if (!writable && !notice.textContent) {
      notice.textContent = t("pluginSettings.readOnly");
    }
  }

  function editRejected(error: unknown) {
    if (signal.aborted) return;
    notice.textContent = settingsError(error);
    reload.hidden = error instanceof MuxCallError && error.kind === "domain"
      && (error.detail as {code?: string})?.code === "invalid_input";
  }

  async function editOneField(fieldName: string, patch?:ModelPolicy) {
    if (!accepted || busy || !writable || !reload.hidden) return;
    const scalar = inputs.find(input => input.name === fieldName);
    const turnOff = fieldName === models?.requiredField;
    const fields = patch ?? (turnOff ? [fieldName,"enabled"] : [fieldName]);
    const finish = beginRequest(scalar ?? models?.target(turnOff ? "enabled" : fieldName));
    notice.textContent = t("pluginSettings.saving");
    try {
      const snapshot = await changeSettings<Fields>(mux, namespace, accepted, {fields}, signal);
      if (signal.aborted) return;
      accepted = snapshot;
      if (Array.isArray(fields)) for (const name of fields) overridden.delete(name);
      else for (const name of Object.keys(fields)) overridden.add(name);
      if (scalar) writeScalar(scalar, snapshot.value[fieldName]);
      else models?.restore(snapshot.value, fieldName);
      notice.textContent = t(patch ? "pluginSettings.saved" : "pluginSettings.resetDone");
    } catch (error) {
      if (signal.aborted) return;
      if (patch) models?.restore(accepted.value,fieldName);
      editRejected(error);
    } finally {
      finish();
    }
  }

  async function load() {
    const finish = beginRequest(inputs[0]);
    notice.textContent = t("plugin.state.loading");
    try {
      const response = await describeSettings<Fields>(mux, namespace, signal);
      if (signal.aborted) return;
      overridden = new Set(response.overridden);
      providerWritable = response.writable;
      syncAccess();
      const schema = response.metadata?.schema;
      if (typeof schema === "object") models?.setLimit(schema?.properties?.allowed_models?.maxItems);
      notice.textContent = "";
      show({...response.version, value:response.value});
    } catch (error) {
      if (signal.aborted) return;
      notice.textContent = settingsError(error);
      reload.hidden = false;
    } finally {
      finish();
    }
  }

  function changed() {
    syncSaveState();
    if (reload.hidden && writable) {
      const saved = accepted?.value;
      const revoked = retrieval && saved && inputs.some(input =>
        saved[input.name] !== "disabled" && input.value !== saved[input.name]);
      notice.textContent = revoked ? t("pluginSettings.search.switching") : "";
    }
  }
  for (const input of inputs) input.addEventListener(input.tagName === "SELECT" ? "change" : "input", changed);
  form.addEventListener("submit", async event => {
    event.preventDefault();
    if (!accepted || save.disabled || busy || !writable) return;
    const setFields: Fields = {};
    const resetFields: string[] = [];
    for (const input of inputs) {
      const value = readScalar(input);
      if (value !== accepted.value[input.name]) setFields[input.name] = value;
    }
    models?.edit(setFields,resetFields);
    const finish = beginRequest();
    notice.textContent = t("pluginSettings.saving");
    try {
      const setKeys = Object.keys(setFields);
      const mixed = setKeys.length > 0 && resetFields.length > 0;
      if (mixed) {
        // Subagent fields are complete overrides. Keep only the untouched explicit ones.
        for (const key of overridden) {
          if (!(key in setFields) && !resetFields.includes(key)) setFields[key] = accepted.value[key];
        }
      }
      const edit = mixed ? {value:setFields} : {fields:resetFields.length ? resetFields : setFields};
      const current = await changeSettings<Fields>(mux, namespace, accepted, edit, signal);
      if (signal.aborted) return;
      for (const key of setKeys) overridden.add(key);
      for (const key of resetFields) overridden.delete(key);
      show(current);
      notice.textContent = t("pluginSettings.saved");
    } catch (error) {
      editRejected(error);
    } finally {
      finish();
    }
  }, {signal});
  controls.hidden = !isRetrieval;
  reload.hidden = save.hidden = true;
  void load();
  const stopOwner = isSubagent ? hostOwner.subscribe(syncAccess) : undefined;
  void models?.loadCatalog();
  const dismiss = retrieval?.dismiss;
  return { dismiss, dispose() { stopOwner?.(); dismiss?.(); lifetime.abort(); } };
}

function liveSwitches(
  panel: HTMLElement,
  controller: Pick<WorkbenchController,"mux"|"setup"|"hostOwner">,
  page: "auto-review" | "session-search",
) {
  const {mux,setup,hostOwner} = controller;
  const {element} = pluginControls(panel.ownerDocument);
  const review = page === "auto-review";
  const namespace = review ? "rsi.auto-review" : "rsi.history";
  const card = element("section", "", "rsi-models-row-card rsi-plugin-switches");
  const inputs = review ? [
    preferenceSwitch(card, "pluginSettings.reviewEnabled", "enabled", "pluginSettings.reviewEnabled.hint"),
    preferenceSwitch(card, "pluginSettings.safeCalls", "safe_calls", "pluginSettings.safeCalls.hint"),
  ] : [preferenceSwitch(card, "pluginSettings.searchSessions", "agent_search_enabled")];
  const notice = element("p", "", "rsi-plugin-hint");
  notice.setAttribute("role", "status");
  card.append(notice);
  panel.append(card);
  const models = review ? mountAuxiliaryModels(panel, controller, page) : undefined;

  type Snapshot = Configuration<Record<string,boolean>>;
  let current: Snapshot | null = null;
  let busy = false;
  function sync() {
    const owner = hostOwner.getSnapshot();
    for (const input of inputs) {
      input.checked = current?.value[input.name] === true;
      input.disabled = busy || !owner || !current;
    }
    notice.textContent = owner === false ? t("pluginSettings.readOnly") : current ? "" : t("pluginSettings.unsupported");
  }
  function adopt(snapshot: Snapshot | null) {
    current = snapshot;
    sync();
  }

  const stopOwner = hostOwner.subscribe(sync);
  let stop: () => void;
  if (review) {
    setup.watchAutoReview();
    const show = () => adopt(setup.autoReview.getSnapshot());
    stop = setup.autoReview.subscribe(show);
    show();
  } else {
    sync();
    stop = mux.subscribe<Snapshot>(`/api/v2/${SETTINGS_API}/settings/observe/1/stream`, {namespace}, {
      onItem:adopt, onError:() => adopt(null), onEnd:() => adopt(null),
    });
  }
  for (const input of inputs) {
    input.onchange = async () => {
      const expected = current;
      if (!expected || input.disabled) return;
      const fields = {[input.name]:input.checked};
      busy = true;
      for (const field of inputs) field.disabled = true;
      try {
        const saved = await changeSettings(mux,namespace,expected,{fields});
        if (current === expected) adopt(saved);
        busy = false;
        sync();
      } catch (error) {
        busy = false;
        sync();
        notice.textContent = settingsError(error);
      }
    };
  }
  return {dispose() {
    for (const input of inputs) input.onchange = null;
    stop();
    stopOwner();
    models?.dispose();
  }};
}

function diagnostics(panel: HTMLElement, mux: MuxClient) {
  const { element, button, field } = pluginControls(panel.ownerDocument);
  const { row, input } = field("diagnostics", t("diagnostics.switch"), "checkbox");
  const list = element("ol", "", "rsi-diagnostics");
  const state = element("p");
  state.setAttribute("role", "status");
  const clear = button(t("diagnostics.clear"), () => {
    if (mux.diagnostics) mux.diagnostics.events.length = 0;
    render();
    input.focus();
  });
  let time: Intl.DateTimeFormat | undefined;
  function append({ at, kind }: LocalDiagnostics["events"][number]) {
    time ??= new Intl.DateTimeFormat(undefined, { timeStyle: "medium" });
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
