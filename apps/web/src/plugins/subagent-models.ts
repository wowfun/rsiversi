import {t} from "../kernel/i18n.ts";
import {modelRouteKey, type ModelRefWire, type SetupController} from "../models/setup-store.ts";
import {icon} from "../primitives/icon.ts";
import {preferenceSwitch} from "../primitives/preference-switch.ts";
import {modelOption, selectedModel} from "./model-option.ts";
import {pluginControls} from "./plugin-controls.ts";

export type ModelPolicy = {
  enabled?: boolean;
  allow_parent_model?: boolean;
  default_model?: ModelRefWire;
  allowed_models?: ModelRefWire[];
};

export function subagentModels(
  controls:HTMLElement, setup:SetupController, signal:AbortSignal,
  makeOverrideMeta:(field:string, label:string) => HTMLElement, changed:() => void,
  toggle:(fields:ModelPolicy) => void,
) {
  const doc = controls.ownerDocument;
  const {element, button} = pluginControls(doc);
  let saved:ModelPolicy;
  const section = element("section", "", "rsi-plugin-section");
  section.dataset.section = "subagent-models";
  section.append(element("h3", t("pluginSettings.subagent.modelsSection"), "rsi-plugin-section-title"));
  controls.append(section);

  const permission = element("div", "", "rsi-subagent-permission");
  const policy = "pluginSettings.subagent.modelPolicy";
  const hint = element("small", "", "rsi-plugin-hint");
  const enabled = preferenceSwitch(permission, policy, "enabled", hint);
  permission.append(makeOverrideMeta("enabled", t(policy)));
  enabled.addEventListener("change", () => {
    const fields: ModelPolicy = {enabled:enabled.checked};
    if (enabled.checked && saved.allow_parent_model === undefined && !saved.allowed_models?.length) {
      fields.allow_parent_model = false;
    }
    toggle(fields);
  }, {signal});

  const defWrap = element("div", "", "rsi-subagent-row");
  const defCopy = element("div", "", "rsi-subagent-row-copy");
  const defHead = element("div", "", "rsi-plugin-field-head");
  const defLabelText = t("pluginSettings.subagent.defaultModel");
  const defLbl = element("label", defLabelText);
  defLbl.htmlFor = "rsi-subagent-default-model";
  defHead.append(defLbl, makeOverrideMeta("default_model", defLabelText));
  const modelHint = element("p", t("pluginSettings.subagent.defaultModelHint"), "rsi-plugin-hint");
  modelHint.id = "rsi-subagent-default-hint";
  defCopy.append(defHead, modelHint);
  const select = element("select", "", "rsi-select rsi-subagent-select");
  select.id = defLbl.htmlFor;
  select.name = "default_model";
  select.setAttribute("aria-describedby",modelHint.id);
  const inherit = element("option", t("pluginSettings.subagent.defaultModelInherit"));
  inherit.value = "";
  select.append(inherit);
  defWrap.append(defCopy, select);

  const feedback = element("div", "", "rsi-plugin-status-slot");
  const choices = element("fieldset", "", "rsi-subagent-allowlist");
  const allowed = t("pluginSettings.subagent.allowedModels");
  const legend = element("legend", allowed);
  legend.append(makeOverrideMeta("allowed_models", allowed));
  const parentLabel = t("pluginSettings.subagent.parent");
  const parentRow = element("div", "", "rsi-subagent-parent");
  const parentChoice = element("label", "", "rsi-subagent-choice");
  const parent = element("input");
  parent.type = "checkbox";
  parent.name = "allow_parent_model";
  parentChoice.append(parent,element("span",parentLabel));
  parentRow.append(parentChoice, makeOverrideMeta("allow_parent_model", parentLabel));
  const groups = element("div");
  const problem = element("p", "", "rsi-plugin-hint is-error");
  problem.setAttribute("role","alert");
  const lock = element("span", t("pluginSettings.subagent.locked"), "rsi-pill");
  choices.append(legend, parentRow, groups);
  section.append(permission, defWrap, feedback, choices, problem);

  // A default contributes a visible check, never a manual grant.
  let allowParent = false;
  const manual = new Map<string,ModelRefWire>();
  type ModelCheckbox = HTMLInputElement & {route: ModelRefWire};
  const rows = new Map<string,ModelCheckbox>();
  let displayNames:Record<string,string>;
  const providers = new Map<string,ModelRefWire[]>();
  const listed = new Set<string>();
  let catalogReady = false;
  let savedGroup: HTMLOptGroupElement | undefined;
  let savedRows: HTMLElement | undefined;
  let unlisted: ModelRefWire[] = [];
  let limit = Infinity;

  select.addEventListener("change", () => {
    syncChecks();
    changed();
  }, {signal});
  parent.addEventListener("change", () => {
    allowParent = parent.checked;
    changed();
  }, {signal});

  function syncChecks() {
    parent.disabled = !select.value;
    parent.checked = parent.disabled || allowParent;
    if (parent.disabled) parentChoice.append(lock);
    for (const [key, box] of rows) {
      box.disabled = key === select.value;
      box.checked = box.disabled || manual.has(key);
      if (box.disabled) (box.parentNode as HTMLLabelElement).append(lock);
    }
  }

  function choose(route:ModelRefWire, checked:boolean) {
    const key = modelRouteKey(route);
    if (checked) manual.set(key,route);
    else manual.delete(key);
  }

  groups.addEventListener("change", event => {
    const box = event.target as ModelCheckbox;
    choose(box.route,box.checked);
    changed();
  }, {signal});

  function addGroup(title:string, routes:ModelRefWire[], retained=false) {
    const group = element("div", "", "rsi-subagent-group");
    group.setAttribute("role","group");
    group.setAttribute("aria-label",title);
    const body = element("div");
    body.id = "rsi-subagent-group-" + groups.childElementCount;
    const head = element("div", "", "rsi-subagent-group-head");
    const expand = button(title, () => {
      body.hidden = !body.hidden;
      expand.setAttribute("aria-expanded",String(!body.hidden));
    }, "rsi-btn-ghost rsi-subagent-provider");
    expand.setAttribute("aria-expanded","true");
    expand.setAttribute("aria-controls",body.id);
    expand.prepend(icon(doc, "chevron-right"));
    head.append(expand);
    if (!retained) {
      const bulk = (key:string, checked:boolean) => button(t(key), () => {
        for (const route of routes) {
          const box = rows.get(modelRouteKey(route))!;
          if (box.disabled || box.checked === checked) continue;
          box.checked = checked;
          choose(route, checked);
        }
        changed();
      }, "rsi-btn-ghost");
      head.append(bulk("pluginSettings.subagent.selectAll",true),bulk("pluginSettings.subagent.clear",false));
    }
    for (const route of routes) {
      const key = modelRouteKey(route);
      const label = element("label", "", "rsi-subagent-choice");
      const box = element("input") as ModelCheckbox;
      box.type = "checkbox";
      box.route = route;
      box.dataset.subagentModel = key;
      rows.set(key,box);
      const summary = element("span",retained ? key : route.model);
      const display = !retained && displayNames[key];
      if (display && display !== route.model) summary.append(" ",element("span",display,"rsi-muted-note"));
      label.append(box,summary);
      if (retained && catalogReady) label.append(element("span",t("pluginSettings.unavailableBadge"),"rsi-pill"));
      body.append(label);
    }
    group.append(head,body);
    groups.append(group);
    return group;
  }

  function renderChoices(selected:string) {
    savedGroup?.remove();
    const fixed = saved.default_model;
    if (fixed && !listed.has(modelRouteKey(fixed))) {
      savedGroup = doc.createElement("optgroup");
      savedGroup.label = t("pluginSettings.subagent.savedGroup");
      const option = modelOption(doc, fixed);
      if (catalogReady) option.textContent = option.value + " (" + t("pluginSettings.unavailableBadge") + ")";
      savedGroup.append(option);
      select.append(savedGroup);
    }
    select.value = selected;
    if (!enabled.checked) return;
    const focus = (doc.activeElement as HTMLElement | null)?.dataset.subagentModel;
    // Keep discovered controls and expanded groups in place across unrelated edits.
    savedRows?.remove();
    for (const route of unlisted) rows.delete(modelRouteKey(route));
    if (!rows.size) {
      for (const [provider,routes] of providers) addGroup(provider,routes);
    }
    unlisted = saved.allowed_models?.filter(route => !listed.has(modelRouteKey(route))) ?? [];
    if (fixed && !listed.has(modelRouteKey(fixed)) &&
        !unlisted.some(route => modelRouteKey(route) === modelRouteKey(fixed))) unlisted.push(fixed);
    if (unlisted.length) savedRows = addGroup(t("pluginSettings.subagent.savedGroup"),unlisted,true);
    else if (catalogReady && !rows.size) {
      savedRows = element("p", t("pluginSettings.subagent.catalogEmpty"), "rsi-muted-note");
      groups.append(savedRows);
    }
    syncChecks();
    if (focus) rows.get(focus)?.focus();
  }

  async function loadCatalog() {
    const loading = element("p", t("pluginSettings.subagent.catalogLoading"), "rsi-muted-note");
    loading.setAttribute("role","status");
    feedback.replaceChildren(loading);
    try {
      await setup.ensureConfiguredModels(signal);
    } catch {
      if (signal.aborted) return;
      const row = element("div", "", "rsi-inline-row");
      row.setAttribute("role","alert");
      const retry = button(t("pluginSettings.subagent.catalogRetry"), () => {
        select.focus();
        void loadCatalog();
      }, "rsi-btn-ghost");
      retry.dataset.action = "retry-subagent-models";
      row.append(element("span", t("pluginSettings.subagent.catalogFailed"), "rsi-muted-note"), retry);
      feedback.replaceChildren(row);
      return;
    }
    if (signal.aborted) return;
    feedback.replaceChildren();
    const {configuredModels,modelDisplayNames} = setup.store.getSnapshot();
    displayNames = modelDisplayNames;
    for (const route of configuredModels) {
      const group = providers.get(route.deployment);
      if (group) group.push(route);
      else providers.set(route.deployment,[route]);
    }
    for (const [deployment,routes] of providers) {
      const group = doc.createElement("optgroup");
      group.label = deployment;
      for (const route of routes) {
        const option = modelOption(doc, route);
        listed.add(option.value);
        group.append(option);
      }
      select.append(group);
    }
    catalogReady = true;
    if (saved) renderChoices(select.value);
  }

  function restore(value:ModelPolicy, field?:string) {
    saved = value;
    enabled.checked = !!saved.enabled;
    choices.hidden = !enabled.checked;
    if (!field || field === "allow_parent_model") allowParent = !!saved.allow_parent_model;
    if (!field || field === "allowed_models") {
      manual.clear();
      for (const route of saved.allowed_models ?? []) choose(route,true);
    }
    renderChoices(field && field !== "default_model" ? select.value : savedKey());
  }

  function selectionChanged() {
    const list = saved.allowed_models;
    return allowParent !== !!saved.allow_parent_model || manual.size !== (list?.length ?? 0) ||
      list?.some(route => !manual.has(modelRouteKey(route)));
  }
  function savedKey() {
    return saved.default_model ? modelRouteKey(saved.default_model) : "";
  }

  return {
    loadCatalog, restore,
    get requiredField() {
      if (!saved?.enabled) return;
      if (saved.allow_parent_model === undefined) return "allowed_models";
      if (!saved.allowed_models?.length) return "allow_parent_model";
    },
    setLimit(max:unknown) { limit = typeof max === "number" ? max : Infinity; },
    target(field:string) {
      if (field === "enabled") return enabled;
      if (field === "allow_parent_model" && !parent.disabled) return parent;
      return select;
    },
    sync(locked:boolean) {
      const dirty = !!selectionChanged() || select.value !== savedKey();
      const exact = !dirty && saved.allow_parent_model === undefined && saved.allowed_models?.length;
      hint.textContent = t("pluginSettings.subagent.modelPolicyHint." + (!enabled.checked ? "off" : exact ? "exact" : "on"));
      const invalid = manual.size > limit;
      problem.hidden = !invalid;
      if (invalid) problem.textContent = t("pluginSettings.subagent.allowlistLimit", {limit});
      enabled.disabled = locked;
      return {dirty, invalid};
    },
    edit(set:ModelPolicy, reset:string[]) {
      const fixed = select.value !== savedKey();
      if (fixed) {
        const route = selectedModel(select);
        if (route) set.default_model = route;
        else reset.push("default_model");
      }
      if (selectionChanged()) {
        set.allowed_models = [...manual.values()];
        set.allow_parent_model = allowParent;
      } else if (fixed && saved.allow_parent_model === undefined && manual.size) {
        set.allow_parent_model = false;
      }
    },
  };
}
