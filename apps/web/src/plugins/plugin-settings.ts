import type { WorkbenchController } from "../models/session-store.ts";
import { pluginControls } from "./plugin-controls.ts";
import { isTaskPage, mountAuxiliaryModels, type TaskPage } from "./auxiliary-models.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";
import { t } from "../kernel/i18n.ts";
import { LocalDiagnostics, MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { preferenceSwitch } from "../primitives/preference-switch.ts";
import { SETTINGS_API, changeSettings, isModelRef, modelRouteKey, type Configuration, type ModelRefWire } from "../models/setup-store.ts";
import { pluginArtwork } from "./plugin-artwork.ts";
import { modelOption, selectedModel } from "./model-option.ts";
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
  "auto-review": "shield-check",
  "session-search": "search",
  timeline: "activity",
  translation: "globe",
  mcp: pluginArtwork.default,
  diagnostics: pluginArtwork.default,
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
  const description = element("p", t("pluginSettings." + page + ".hint"), "rsi-muted-note rsi-plugin-hero-desc");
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

type FieldValue = number | string | ModelRefWire | ModelRefWire[];
type Fields = Record<string, FieldValue | undefined>;
type AllowPolicy = "inherit" | "disallow" | "allowlist";

type ModelCheckbox = HTMLInputElement & {route: ModelRefWire};

function sameModelRef(a: ModelRefWire | undefined, b: ModelRefWire | undefined): boolean {
  if (!a || !b) return a === b;
  return a.deployment === b.deployment && a.model === b.model;
}

function options(
  panel: HTMLElement,
  {mux,setup}: Pick<WorkbenchController,"mux"|"setup">,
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

  const fieldMeta = new Map<string, { badge: HTMLElement; resetBtn: HTMLButtonElement }>();
  function makeOverrideMeta(fieldName: string, labelText: string) {
    const meta = element("span", "", "rsi-plugin-field-meta");
    const badge = element("span", t("pluginSettings.overridden"), "rsi-pill rsi-overridden-badge");
    badge.dataset.overriddenField = fieldName;
    badge.hidden = true;
    const resetBtn = button(t("pluginSettings.resetField"), () => void resetOneField(fieldName), "rsi-btn-ghost rsi-field-reset");
    resetBtn.dataset.action = `reset-field-${fieldName}`;
    resetBtn.setAttribute("aria-label", t("pluginSettings.resetFieldLabel", { field: labelText }));
    resetBtn.hidden = true;
    meta.append(badge, resetBtn);
    fieldMeta.set(fieldName, { badge, resetBtn });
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

  // Subagent child model selection section (default_model & allowed_models)
  let catalog: {groups: Map<string, ModelRefWire[]>; keys: Set<string>} | undefined;
  let savedGroup: HTMLOptGroupElement | undefined;
  let draftDefaultModel: ModelRefWire | undefined;
  let draftAllowPolicy: AllowPolicy = "inherit";
  const draftAllowedSet = new Map<string, ModelRefWire>();
  let policyEdited = false;
  let allowedLimit = Infinity;
  let defaultModelSelect: HTMLSelectElement | undefined;
  let allowPolicySelect: HTMLSelectElement | undefined;
  let policyHint: HTMLElement | undefined;
  let allowlistBox: HTMLFieldSetElement | undefined;
  let allowlistError: HTMLElement | undefined;
  let catalogFeedback: HTMLElement | undefined;

  if (isSubagent) {
    const modelsSection = element("section", "", "rsi-plugin-section");
    modelsSection.dataset.section = "subagent-models";
    modelsSection.append(element("h3", t("pluginSettings.subagent.modelsSection"), "rsi-plugin-section-title"));

    const defWrap = element("div", "", "rsi-subagent-row");
    const defCopy = element("div", "", "rsi-subagent-row-copy");
    const defHead = element("div", "", "rsi-plugin-field-head");
    const defLabelText = t("pluginSettings.subagent.defaultModel");
    const defLbl = element("label", defLabelText);
    defLbl.htmlFor = "rsi-subagent-default-model";
    defHead.append(defLbl, makeOverrideMeta("default_model", defLabelText));
    const modelHint=element("p", t("pluginSettings.subagent.defaultModelHint"), "rsi-plugin-hint");
    modelHint.id = "rsi-subagent-default-hint";
    defCopy.append(defHead, modelHint);
    defaultModelSelect = element("select", "", "rsi-select rsi-subagent-select");
    defaultModelSelect.id = "rsi-subagent-default-model";
    defaultModelSelect.name = "default_model";
    defaultModelSelect.setAttribute("aria-describedby",modelHint.id);
    const inherit = element("option", t("pluginSettings.subagent.defaultModelInherit"));
    inherit.value = "";
    defaultModelSelect.append(inherit);
    defaultModelSelect.addEventListener("change", () => {
      draftDefaultModel = selectedModel(defaultModelSelect!) ?? undefined;
      changed();
    }, {signal});
    defWrap.append(defCopy, defaultModelSelect);

    const policyWrap = element("div", "", "rsi-subagent-permission");
    const policyTop = element("div", "", "rsi-subagent-toggle-row");
    const policyHead = element("div", "", "rsi-plugin-field-head");
    const policyLabelText = t("pluginSettings.subagent.modelPolicy");
    const policyLbl = element("label", policyLabelText);
    policyLbl.htmlFor = "rsi-subagent-model-policy";
    policyHead.append(policyLbl, makeOverrideMeta("allowed_models", policyLabelText));
    allowPolicySelect = element("select", "", "rsi-select rsi-subagent-select");
    allowPolicySelect.id = "rsi-subagent-model-policy";
    allowPolicySelect.name = "allowed_models_mode";
    for (const [val, key] of [
      ["inherit", "pluginSettings.subagent.policyInherit"],
      ["disallow", "pluginSettings.subagent.policyDisallow"],
      ["allowlist", "pluginSettings.subagent.policyAllowlist"],
    ] as const) {
      const opt = element("option", t(key));
      opt.value = val;
      allowPolicySelect.append(opt);
    }
    allowPolicySelect.addEventListener("change", () => {
      draftAllowPolicy = allowPolicySelect!.value as AllowPolicy;
      renderAllowlist();
      policyChanged();
    }, {signal});
    policyTop.append(policyHead, allowPolicySelect);
    policyHint = element("p", "", "rsi-plugin-hint");
    policyHint.id = "rsi-subagent-policy-hint";
    policyHint.setAttribute("role", "status");
    allowPolicySelect.setAttribute("aria-describedby", policyHint.id);
    policyWrap.append(policyTop,policyHint);

    catalogFeedback = element("div", "", "rsi-plugin-status-slot");
    allowlistBox = element("fieldset", "", "rsi-subagent-allowlist");
    allowlistBox.hidden = true;
    allowlistBox.addEventListener("change", event => {
      const input = event.target as ModelCheckbox;
      const key = modelRouteKey(input.route);
      if (input.checked) draftAllowedSet.set(key, input.route);
      else draftAllowedSet.delete(key);
      policyChanged();
    }, {signal});
    allowlistError = element("p", "", "rsi-plugin-hint is-error");
    allowlistError.setAttribute("role", "alert");
    allowlistError.hidden = true;

    modelsSection.append(defWrap, policyWrap, catalogFeedback, allowlistBox, allowlistError);
    controls.append(modelsSection);
  }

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

  function renderDefaultModel() {
    if (!defaultModelSelect) return;
    const saved = savedDefault();
    savedGroup?.remove();
    savedGroup = undefined;
    if (saved && !catalog?.keys.has(modelRouteKey(saved))) {
      savedGroup = doc.createElement("optgroup");
      savedGroup.label = t("pluginSettings.subagent.savedGroup");
      const opt = modelOption(doc, saved);
      if (catalog) opt.textContent = `${opt.value} (${t("pluginSettings.unavailableBadge")})`;
      savedGroup.append(opt);
      defaultModelSelect.append(savedGroup);
    }
    defaultModelSelect.value = draftDefaultModel ? modelRouteKey(draftDefaultModel) : "";
  }

  function renderAllowlist() {
    if (!allowlistBox || !policyHint || !allowPolicySelect) return;
    allowPolicySelect.value = draftAllowPolicy;
    const showList = draftAllowPolicy === "allowlist";
    const saved = accepted?.value.allowed_models;
    const help = t("pluginSettings.subagent.modelPolicyHint." + draftAllowPolicy);
    const message = !showList && Array.isArray(saved) && saved.length
      ? help + " " + t("pluginSettings.subagent.clearsList") : help;
    if (policyHint.textContent !== message) policyHint.textContent = message;
    allowlistBox.hidden = !showList;
    if (showList) {
      const focused = allowlistBox.contains(doc.activeElement)
        ? (doc.activeElement as HTMLElement).dataset.subagentModel : undefined;
      let restore: HTMLInputElement | undefined;
      allowlistBox.replaceChildren(element("legend", t("pluginSettings.subagent.allowedModels")));
      const unlisted = Array.isArray(saved)
        ? saved.filter((route): route is ModelRefWire => isModelRef(route) && !catalog?.keys.has(modelRouteKey(route)))
        : [];
      if (!catalog?.groups.size && unlisted.length === 0) {
        if (catalog) {
          allowlistBox.append(element("p", t("pluginSettings.subagent.catalogEmpty"), "rsi-muted-note"));
        }
      } else {
        const addGroup = (title: string, routes: ModelRefWire[], isUnavailable: boolean) => {
          const groupEl = element("div", "", "rsi-subagent-group");
          groupEl.append(element("div", title, "rsi-subagent-group-title"));
          for (const route of routes) {
            const key = modelRouteKey(route);
            const lbl = element("label", "", "rsi-plugin-toggle");
            const cb = element("input") as ModelCheckbox;
            cb.type = "checkbox";
            cb.route = route;
            cb.dataset.subagentModel = key;
            cb.checked = draftAllowedSet.has(key);
            if (key === focused) restore = cb;
            lbl.append(cb, element("span", key));
            if (isUnavailable) {
              lbl.append(element("span", t("pluginSettings.unavailableBadge"), "rsi-pill"));
            }
            groupEl.append(lbl);
          }
          allowlistBox!.append(groupEl);
        };
        for (const [deployment, routes] of catalog?.groups ?? []) addGroup(deployment, routes, false);
        if (unlisted.length > 0) addGroup(t("pluginSettings.subagent.savedGroup"), unlisted, !!catalog);
        restore?.focus();
      }
    } else {
      allowlistBox.replaceChildren();
    }
  }

  async function loadSubagentCatalog() {
    if (!defaultModelSelect || !catalogFeedback) return;
    const loading = element("p", t("pluginSettings.subagent.catalogLoading"), "rsi-muted-note");
    loading.setAttribute("role", "status");
    catalogFeedback.replaceChildren(loading);
    try {
      await setup.ensureConfiguredModels(signal);
      if (signal.aborted) return;
      const groups = new Map<string, ModelRefWire[]>();
      const keys = new Set<string>();
      for (const route of setup.store.getSnapshot().configuredModels) {
        const list = groups.get(route.deployment);
        if (list) list.push(route);
        else groups.set(route.deployment, [route]);
      }
      for (const [deployment, routes] of groups) {
        const group = doc.createElement("optgroup");
        group.label = deployment;
        for (const route of routes) {
          const option = modelOption(doc, route);
          keys.add(option.value);
          group.append(option);
        }
        defaultModelSelect.append(group);
      }
      catalog = {groups, keys};
    } catch {
      if (signal.aborted) return;
      const row = element("div", "", "rsi-inline-row");
      row.setAttribute("role", "alert");
      const msg = element("span", t("pluginSettings.subagent.catalogFailed"), "rsi-muted-note");
      const retryBtn = button(t("pluginSettings.subagent.catalogRetry"), () => {
        defaultModelSelect?.focus();
        void loadSubagentCatalog();
      }, "rsi-btn-ghost");
      retryBtn.dataset.action = "retry-subagent-models";
      row.append(msg, retryBtn);
      catalogFeedback.replaceChildren(row);
      return;
    }
    catalogFeedback.replaceChildren();
    if (accepted) {
      renderDefaultModel();
      renderAllowlist();
    }
  }

  function savedDefault() {
    const model = accepted?.value.default_model;
    return isModelRef(model) ? model : undefined;
  }

  function defaultChanged() {
    return isSubagent && !sameModelRef(draftDefaultModel, savedDefault());
  }

  function policyDiffers() {
    const saved = accepted?.value.allowed_models;
    if (draftAllowPolicy === "inherit") return Array.isArray(saved) || overridden.has("allowed_models");
    if (!Array.isArray(saved)) return true;
    if (draftAllowPolicy === "disallow") return saved.length !== 0;
    return draftAllowedSet.size !== saved.length ||
      saved.some(route => !isModelRef(route) || !draftAllowedSet.has(modelRouteKey(route)));
  }

  function policyChanged() {
    policyEdited = policyDiffers();
    changed();
  }

  function syncSaveState() {
    const saved = accepted?.value;
    if (!saved) {
      save.disabled = true;
      return;
    }
    const invalid = draftAllowPolicy === "allowlist" && (!draftAllowedSet.size || draftAllowedSet.size > allowedLimit);
    if (allowlistError) {
      allowlistError.hidden = !invalid;
      if (invalid) allowlistError.textContent = draftAllowedSet.size
        ? t("pluginSettings.subagent.allowlistLimit", {limit:allowedLimit})
        : t("pluginSettings.subagent.allowlistRequired");
    }
    const hasChanges = invalid || policyEdited ||
      inputs.some(input => readScalar(input) !== saved[input.name]) || defaultChanged();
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
    if (defaultModelSelect) defaultModelSelect.disabled = disabled;
    if (allowPolicySelect) allowPolicySelect.disabled = disabled;
    for (const [name, { badge, resetBtn }] of fieldMeta) {
      resetBtn.disabled = disabled || !reload.hidden;
      if (!busy) badge.hidden = resetBtn.hidden = !overridden.has(name);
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

  function syncAllowedDraft() {
    const saved = accepted?.value.allowed_models;
    policyEdited = false;
    draftAllowedSet.clear();
    if (Array.isArray(saved)) {
      for (const route of saved) {
        if (isModelRef(route)) draftAllowedSet.set(modelRouteKey(route), route);
      }
      draftAllowPolicy = draftAllowedSet.size ? "allowlist" : "disallow";
    } else draftAllowPolicy = "inherit";
    renderAllowlist();
  }

  function show(snapshot: Configuration<Fields>) {
    if (!accepted && isRetrieval) form.append(actions, notice);
    accepted = snapshot;
    for (const input of inputs) {
      writeScalar(input, snapshot.value[input.name]);
    }
    if (isSubagent) {
      draftDefaultModel = savedDefault();
      renderDefaultModel();
      if (draftAllowPolicy !== "allowlist" || policyEdited || policyDiffers()) syncAllowedDraft();
    }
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

  async function resetOneField(fieldName: string) {
    if (!accepted || busy || !writable) return;
    const scalar = inputs.find(input => input.name === fieldName);
    const finish = beginRequest(scalar ?? (fieldName === "default_model" ? defaultModelSelect : allowPolicySelect));
    notice.textContent = t("pluginSettings.saving");
    try {
      const snapshot = await changeSettings<Fields>(mux, namespace, accepted, {fields:[fieldName]}, signal);
      if (signal.aborted) return;
      accepted = snapshot;
      overridden.delete(fieldName);
      if (scalar) {
        writeScalar(scalar, snapshot.value[fieldName]);
      } else if (isSubagent && fieldName === "default_model") {
        draftDefaultModel = savedDefault();
        renderDefaultModel();
      } else if (isSubagent && fieldName === "allowed_models") {
        syncAllowedDraft();
      }
      reload.hidden = true;
      notice.textContent = t("pluginSettings.resetDone");
    } catch (error) {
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
      writable = response.writable;
      if (isSubagent) {
        const schema = response.metadata?.schema;
        const max = typeof schema === "object" ? schema?.properties?.allowed_models?.maxItems : undefined;
        allowedLimit = typeof max === "number" && Number.isSafeInteger(max) && max >= 0 ? max : Infinity;
      }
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
    if (defaultChanged()) {
      if (draftDefaultModel) setFields.default_model = draftDefaultModel;
      else resetFields.push("default_model");
    }
    if (policyEdited) {
      if (draftAllowPolicy === "inherit") resetFields.push("allowed_models");
      else setFields.allowed_models = draftAllowPolicy === "disallow" ? [] : [...draftAllowedSet.values()];
    }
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
  if (isSubagent) void loadSubagentCatalog();
  const dismiss = retrieval?.dismiss;
  return { dismiss, dispose() { dismiss?.(); lifetime.abort(); } };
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
