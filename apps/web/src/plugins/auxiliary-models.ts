import { t } from "../kernel/i18n.ts";
import { pluginControls } from "./plugin-controls.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import { changeSettings, modelDisplayName, modelRouteKey, type ModelRefWire, type SettingsVersionWire } from "../models/setup-store.ts";
import { modelOption, preserveModelFocus, selectedModel, selectSavedValue } from "./model-option.ts";
import { describeSettings, settingsError } from "./plugin-configuration.ts";

const namespace = "rsi.auxiliary-models";
const tasks = {
  titles:"session_title", "auto-review":"auto_review", timeline:"timeline_report", translation:"translation",
} as const;
export type TaskPage = keyof typeof tasks;
export function isTaskPage(page:string):page is TaskPage { return Object.hasOwn(tasks,page); }
type Task = typeof tasks[TaskPage];
type Route = ModelRefWire | "auxiliary" | "primary";
type Choice = {model?: Route; reasoning_effort?: string};
type Preferences = Partial<Record<Task, Choice>> & {
  model?: ModelRefWire;
  reasoning_effort?: string;
  generate_titles?: boolean;
};

export function mountAuxiliaryModels(panel: HTMLElement, {mux, setup}: Pick<WorkbenchController,"mux"|"setup">, page?: TaskPage) {
  const task = page && tasks[page];
  const fallback = !task || page === "auto-review" ? "primary" : "auxiliary";
  const doc = panel.ownerDocument;
  const {element, button} = pluginControls(doc);
  const lifetime = new AbortController();
  const {signal} = lifetime;
  const card = element("section", "", "rsi-models-row-card rsi-models-default-card rsi-auxiliary");
  card.dataset.auxiliaryModels = task ?? "shared";
  const heading = t(task ? "settings.tab.models" : "auxiliary.title");
  card.setAttribute("aria-label",heading);
  const head = element("div");
  head.append(element("h3", heading, "rsi-models-row-name"),
    element("p", t(task ? "auxiliary.taskHint" : "auxiliary.hint"), "rsi-models-intro"));
  const pair = element("div", "", "rsi-models-field-pair");
  function field(name:string, label:string) {
    const row = element("label", "", "rsi-models-field");
    const select = element("select", "", "rsi-models-input rsi-models-select");
    select.name = name;
    row.append(element("span",label,"rsi-models-field-label"),select);
    pair.append(row);
    return select;
  }
  const model = field("model", t(task ? "auxiliary.task" : "auxiliary.default"));
  const effort = field("reasoning_effort", t("composer.effort.label"));
  const notice = element("p","","rsi-plugin-hint");
  notice.setAttribute("role","status");
  notice.tabIndex = -1;
  const reload = button(t("browser.reload"), () => request(reload, load));
  reload.dataset.action = "reload-auxiliary";
  reload.hidden = true;
  card.append(head, pair);
  const titles = page === "titles" ? element("input") : undefined;
  if (titles) {
    const row = element("label","","rsi-plugin-toggle");
    titles.type = "checkbox";
    titles.name = "generate_titles";
    row.append(titles,t("pluginSettings.generate_titles"));
    card.append(row);
    titles.addEventListener("change",() => save(titles, {generate_titles:titles.checked ? undefined : false}), {signal});
  }
  if (!task) card.append(element("p",t("auxiliary.routeHint"),"rsi-models-intro"));
  card.append(notice,reload);
  panel.append(card);

  let version:SettingsVersionWire;
  let saved:Preferences = {};
  let writable = false;
  let busy = false;
  let catalog = setup.store.getSnapshot();
  let previewKey: string | undefined;

  function enabled() {
    return writable && catalog.allowed && !busy && reload.hidden;
  }

  function syncControls() {
    card.setAttribute("aria-busy", String(busy));
    model.disabled = !enabled();
    effort.disabled = !enabled() || effort.options.length < 2;
    if (titles) titles.disabled = !enabled();
    reload.disabled = busy;
  }

  function option(select:HTMLSelectElement, key:string, label:string) {
    const item = element("option",label);
    item.value = key;
    select.append(item);
  }

  function show(status?: string) {
    const previous = catalog;
    catalog = setup.store.getSnapshot();
    if (status !== undefined || previous.allowed !== catalog.allowed) {
      const readOnly = writable && catalog.allowed ? "" : t("settings.models.readOnly");
      notice.textContent = [status, readOnly].filter(Boolean).join(" ");
    }
    if (!model.options.length || previous.configuredModels !== catalog.configuredModels ||
        previous.modelDisplayNames !== catalog.modelDisplayNames) {
      model.replaceChildren();
      if (task) option(model,"auxiliary",t("auxiliary.shared"));
      option(model,"primary",t(task ? "auxiliary.primary" : "auxiliary.automatic"));
      for (const item of catalog.configuredModels) {
        model.append(modelOption(doc,item,modelDisplayName(catalog.modelDisplayNames,item)));
      }
    }
    const choice = task ? saved[task] : saved;
    const route = choice?.model ?? fallback;
    const key = typeof route === "string" ? route : modelRouteKey(route);
    selectSavedValue(model,key);
    if (titles) titles.checked = saved.generate_titles ?? true;
    const target = route === "auxiliary" ? saved.model : route;
    const preview = !target || target === "primary" ? catalog.defaultModel : target;
    previewKey = preview ? modelRouteKey(preview) : undefined;
    const description = previewKey && setup.cachedDescription(previewKey);
    const levels = description ? description.profile.reasoning_efforts.supported : [];
    const inherited = page === "titles" || page === "translation" ? levels[0]
      : route === "auxiliary" ? saved.reasoning_effort : undefined;
    const current = choice?.reasoning_effort ?? "";
    effort.replaceChildren();
    option(effort,"",inherited && levels.includes(inherited)
      ? t("auxiliary.inherited",{value:inherited}) : t("composer.effort.default"));
    for (const level of levels) option(effort,level,level);
    selectSavedValue(effort,current);
    syncControls();
    if (preview && !description && catalog.configuredModels.some(item => modelRouteKey(item) === previewKey)) {
      void setup.describeModel(preview);
    }
  }

  function failed(error:unknown) {
    notice.className = "rsi-models-notice";
    notice.textContent = settingsError(error);
    reload.hidden = false;
    busy = false;
    syncControls();
  }

  async function load() {
    busy = true;
    syncControls();
    try {
      const description = await describeSettings<Preferences>(mux,namespace,signal);
      if (signal.aborted) return;
      version = description.version;
      writable = description.writable;
      saved = {...description.value};
      if (!description.overridden?.includes("generate_titles")) delete saved.generate_titles;
      busy = false;
      reload.hidden = true;
      notice.className = "rsi-plugin-hint";
      show("");
    } catch (error) {
      if (!signal.aborted) failed(error);
    }
  }

  function request(control: HTMLElement, change: () => Promise<void>) {
    void preserveModelFocus(control, change, () => {
      if (signal.aborted) return;
      if (!reload.hidden) return reload;
      if (!enabled()) return notice;
      return control === reload ? model : control;
    });
  }

  function save(control: HTMLElement, patch: Preferences) {
    if (enabled()) request(control, () => write(patch));
  }

  async function write(patch: Preferences) {
    const next = {...saved,...patch};
    for (const key of Object.keys(patch) as (keyof Preferences)[]) {
      if (patch[key] === undefined) delete next[key];
    }
    const edit = Object.keys(next).length ? {value:next} : "clear";
    busy = true;
    syncControls();
    notice.textContent = t("pluginSettings.saving");
    try {
      const {scope_id,revision} = await changeSettings<Preferences>(mux, namespace, version, edit, signal);
      if (signal.aborted) return;
      version = {scope_id,revision};
      saved = next;
      busy = false;
      show(t("pluginSettings.saved"));
    } catch (error) {
      if (!signal.aborted) failed(error);
    }
  }

  model.addEventListener("change", () => {
    const fixed = selectedModel(model);
    if (!task) return save(model, {model:fixed ?? undefined, reasoning_effort:undefined});
    const next = fixed ?? (model.value === "primary" ? "primary" : "auxiliary");
    save(model, {[task]:next === fallback ? undefined : {model:next}});
  }, {signal});
  effort.addEventListener("change", () => {
    const reasoning_effort = effort.value || undefined;
    if (!task) return save(effort, {reasoning_effort});
    const choice = {...saved[task]};
    if (reasoning_effort) choice.reasoning_effort = reasoning_effort;
    else delete choice.reasoning_effort;
    save(effort, {[task]:choice.model || reasoning_effort ? choice : undefined});
  }, {signal});

  const stop = setup.store.subscribe(() => {
    if (busy || !reload.hidden) return;
    const next = setup.store.getSnapshot();
    if (next.configuredModels !== catalog.configuredModels || next.modelDisplayNames !== catalog.modelDisplayNames ||
        next.defaultModel !== catalog.defaultModel || next.allowed !== catalog.allowed ||
        (next.latestDescription !== catalog.latestDescription && next.latestDescription &&
          modelRouteKey(next.latestDescription.model) === previewKey)) show();
    else catalog = next;
  });
  void load();
  return {dispose() {lifetime.abort(); stop();}};
}
