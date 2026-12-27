import type { SlotAuthorityHandle, SlotRegistry } from "../kernel/slots.ts";
import { t } from "../kernel/i18n.ts";
import { LocalDiagnostics, type MuxClient } from "../kernel/mux-client.ts";
import type { ModelRefWire } from "../models/setup-store.ts";
import { icon, type WorkbenchIcon } from "../primitives/icon.ts";
import {
  changeSettings,
  credentialEditor,
  describeSettings,
  mountAccount,
  pluginControls,
  readModelRoutes,
  readRetrievalProviders,
  readSettings,
  resetSettingField,
  settingsError,
  type Configuration,
  type RetrievalProviders,
  type SettingsDescription,
} from "./plugin-configuration.ts";

export const pluginPages = ["subagent", "search", "loop", "shell", "titles", "mcp", "diagnostics"] as const;
export type PluginPage = typeof pluginPages[number];

const settings = {
  shell: { namespace: "rsi.shell", fields: [["timeout_ms", 1, 570000], ["output_bytes", 1, 262144]] },
  titles: { namespace: "rsi.auxiliary-models", fields: [["generate_titles"]] },
  loop: { namespace: "rsi.agent-loop", fields: [["max_parallel_tool_calls", 1]] },
  subagent: { namespace: "rsi.subagent", fields: [["max_depth", 0, 8], ["max_live", 1, 4095]] },
  search: { namespace: "rsi.retrieval", fields: [["web_fetch"], ["web_search"]] },
} satisfies Record<string, { namespace: string; fields: [string, number?, number?][] }>;

export const pageArtwork: Record<PluginPage, WorkbenchIcon> = {
  subagent: "plugin-artwork-subagent",
  search: "plugin-artwork-search",
  loop: "plugin-artwork-loop",
  shell: "plugin-artwork-terminal",
  titles: "plugin-artwork-default",
  mcp: "plugin-artwork-default",
  diagnostics: "plugin-artwork-default",
};

export function mountPluginSettings(
  panel: HTMLElement,
  page: Exclude<PluginPage, "mcp">,
  mux: MuxClient,
  slots: SlotRegistry,
  back?: () => void,
  control?: SlotAuthorityHandle,
) {
  const doc = panel.ownerDocument;
  const { element, button } = pluginControls(doc);
  const title = element("h2", t("pluginSettings." + page));
  title.tabIndex = -1;
  const body = element("div", "", "rsi-plugin-detail-body");
  panel.dataset.pluginSettings = page;
  const hero = element("div", "", "rsi-plugin-hero");
  const iconBox = element("span", "", "rsi-plugin-hero-icon" + (page === "diagnostics" ? " is-mono" : ""));
  iconBox.setAttribute("aria-hidden", "true");
  iconBox.append(icon(doc, pageArtwork[page]));
  const heading = element("div", "", "rsi-plugin-heading");
  const actions = element("div");
  heading.append(title);
  if (control) heading.append(actions);
  const description = element("p", t("pluginSettings." + page + ".hint"), "rsi-muted-note rsi-plugin-hero-desc");
  hero.append(iconBox, heading, description);
  panel.replaceChildren(hero, body);
  const outlet = control?.mountOutlet(actions, { entryKey: page });
  if (back) {
    const backBtn = button(t("pluginSettings.back"), back, "rsi-btn-ghost rsi-plugin-back");
    backBtn.prepend(icon(doc, "chevron-right"));
    panel.prepend(backBtn);
    title.focus();
  }
  const content = page === "diagnostics"
    ? diagnostics(body, mux)
    : options(body, mux, slots, settings[page]);
  return {
    dismiss: content.dismiss,
    dispose() {
      outlet?.dispose();
      content.dispose();
    },
  };
}

type FieldValue = number | boolean | ModelRefWire | ModelRefWire[];
type Fields = Record<string, FieldValue | undefined>;
type AllowPolicy = "inherit" | "disallow" | "allowlist";

function routeKey(route: ModelRefWire): string {
  return `${route.deployment}\0${route.model}`;
}

function isModelRef(value: unknown): value is ModelRefWire {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const candidate = value as Partial<ModelRefWire>;
  return typeof candidate.deployment === "string" && candidate.deployment.length > 0 &&
    typeof candidate.model === "string" && candidate.model.length > 0;
}

function readAllowedList(value: unknown): ModelRefWire[] | undefined {
  if (!Array.isArray(value)) return undefined;
  return value.filter(isModelRef);
}

function sameModelRef(a: ModelRefWire | undefined, b: ModelRefWire | undefined): boolean {
  if (!a || !b) return a === b;
  return a.deployment === b.deployment && a.model === b.model;
}

function sameModelList(a: readonly ModelRefWire[] | undefined, b: readonly ModelRefWire[] | undefined): boolean {
  if (!a || !b) return a === b;
  if (a.length !== b.length) return false;
  const set = new Set(b.map(routeKey));
  return a.every(item => set.has(routeKey(item)));
}

async function readConsistentSettings<T>(
  mux: MuxClient,
  namespace: string,
  signal: AbortSignal,
): Promise<{ snapshot: Configuration<T>; description?: SettingsDescription<T> }> {
  for (let attempt = 0; attempt < 2; attempt++) {
    const [snapshot, description] = await Promise.all([
      readSettings<T>(mux, namespace, signal),
      describeSettings<T>(mux, namespace, signal).catch(() => undefined),
    ]);
    if (signal.aborted || !description) return { snapshot, description };
    if (description.version.scope_id === snapshot.scope_id &&
        description.version.revision === snapshot.revision) {
      return { snapshot, description };
    }
  }
  const snapshot = await readSettings<T>(mux, namespace, signal);
  return { snapshot, description: undefined };
}

function options(
  panel: HTMLElement,
  mux: MuxClient,
  slots: SlotRegistry,
  { namespace, fields }: { namespace: string; fields: [string, number?, number?][] },
) {
  const doc = panel.ownerDocument;
  const { element, button } = pluginControls(doc);
  const lifetime = new AbortController();
  const { signal } = lifetime;
  const isSubagent = namespace === "rsi.subagent";
  const isRetrieval = namespace === "rsi.retrieval";
  const notice = element("p");
  notice.setAttribute("role", "status");
  const reload = button(t("browser.reload"), () => void load(true));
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

  function readScalar(ctrl: HTMLInputElement | HTMLSelectElement): boolean | number {
    if (ctrl.tagName === "SELECT") return ctrl.value === "true";
    const input = ctrl as HTMLInputElement;
    return input.type === "checkbox" ? input.checked : input.valueAsNumber;
  }

  function writeScalar(ctrl: HTMLInputElement | HTMLSelectElement, value: FieldValue | undefined) {
    if (ctrl.tagName === "SELECT") {
      ctrl.value = value === true ? "true" : "false";
    } else {
      const input = ctrl as HTMLInputElement;
      if (input.type === "checkbox") input.checked = value === true;
      else input.value = String(value);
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

  let searchHintEl: HTMLElement | undefined;
  let searchFieldBoxEl: HTMLElement | undefined;
  let fetchHintEl: HTMLElement | undefined;
  let retrievalStatusEl: HTMLElement | undefined;

  const inputs: (HTMLInputElement | HTMLSelectElement)[] = isRetrieval
    ? (["web_search", "web_fetch"] as const).map(name => {
        const isSearch = name === "web_search";
        const sectionTitleKey = isSearch ? "pluginSettings.search.searchSection" : "pluginSettings.search.fetchSection";
        const labelText = t(sectionTitleKey);
        const sec = element("section", "", "rsi-web-provider-section");
        const head = element("div", "", "rsi-plugin-field-head");
        const headingEl = element("h3", labelText, "rsi-plugin-section-title");
        const headingId = isSearch ? "plugin-config-web-search-section" : "plugin-config-web-fetch-section";
        headingEl.id = headingId;
        head.append(headingEl, makeOverrideMeta(name, labelText));
        const fieldBox = element("div", "", "rsi-web-provider-field");
        const sel = element("select", "", "rsi-select");
        sel.name = name;
        sel.id = isSearch ? "plugin-config-web-search-provider" : "plugin-config-web-fetch-provider";
        sel.setAttribute("aria-labelledby", headingId);
        const offOpt = element("option", t("pluginSettings.search.disabled"));
        offOpt.value = "false";
        const onOpt = element("option", t(isSearch ? "pluginSettings.search.provider.exa" : "pluginSettings.search.provider.local"));
        onOpt.value = "true";
        sel.append(offOpt, onOpt);
        const hintEl = element(
          "p",
          t(isSearch ? "pluginSettings.search.searchDefaultHint" : "pluginSettings.search.fetchDefaultHint"),
          "rsi-plugin-hint",
        );
        const selWrap = element("div", "", "rsi-plugin-select-wrap");
        selWrap.append(sel, icon(doc, "chevron-down"));
        if (isSearch) {
          searchHintEl = hintEl;
          searchFieldBoxEl = fieldBox;
          retrievalStatusEl = element("div", "", "rsi-plugin-status-slot");
          fieldBox.append(selWrap, hintEl, retrievalStatusEl);
        } else {
          fetchHintEl = hintEl;
          fieldBox.append(selWrap, hintEl);
        }
        sec.append(head, fieldBox);
        controls.append(sec);
        return sel;
      })
    : fields.map(([name, min, max]) => {
        const labelText = t("pluginSettings." + name);
        const meta = makeOverrideMeta(name, labelText);
        const input = element("input");
        input.name = name;
        const id = `rsi-plugin-${namespace.replace(/\./g, "-")}-${name}`;
        input.id = id;
        if (min === undefined) {
          input.type = "checkbox";
          const wrap = element("div", "", "rsi-plugin-toggle-row");
          const lbl = element("label", "", "rsi-plugin-toggle");
          lbl.htmlFor = id;
          lbl.append(input, labelText);
          wrap.append(lbl, meta);
          controls.append(wrap);
        } else {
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
          if (isSubagent) {
            const labelGroup = element("div", "", "rsi-plugin-label-group");
            const helpBody = element("p", t("pluginSettings." + name + ".help"), "rsi-plugin-help-body");
            helpBody.hidden = true;
            const helpBtn = element("button", "", "rsi-plugin-help-btn");
            helpBtn.type = "button";
            helpBtn.setAttribute("aria-label", labelText);
            helpBtn.setAttribute("aria-expanded", "false");
            helpBtn.append(icon(doc, "role-info"));
            helpBtn.addEventListener("click", () => {
              const nextOpen = helpBody.hidden;
              helpBody.hidden = !nextOpen;
              helpBtn.setAttribute("aria-expanded", String(nextOpen));
            });
            labelGroup.append(lbl, helpBtn);
            head.append(labelGroup, meta);
            wrap.append(head, input, helpBody);
            limitsGrid!.append(wrap);
          } else {
            head.append(lbl, meta);
            const hintKey = "pluginSettings." + name + ".hint";
            const customHint = t(hintKey);
            const hintText = customHint !== hintKey
              ? customHint
              : max === undefined
                ? t("pluginSettings.minimum", { min })
                : t("pluginSettings.range", { min, max });
            const hint = element("p", hintText, "rsi-plugin-hint");
            wrap.append(head, input, hint);
            controls.append(wrap);
          }
        }
        return input;
      });

  // Subagent child model selection section (default_model & allowed_models)
  let catalogRoutes: ModelRefWire[] = [];
  let catalogStatus: "idle" | "loading" | "ready" | "error" = "idle";
  let draftDefaultModel: ModelRefWire | undefined;
  let draftAllowPolicy: AllowPolicy = "inherit";
  let draftAllowedSet = new Map<string, ModelRefWire>();
  let defaultModelSelect: HTMLSelectElement | undefined;
  let allowPolicySelect: HTMLSelectElement | undefined;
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
    defCopy.append(defHead, element("p", t("pluginSettings.subagent.defaultModelHint"), "rsi-plugin-hint"));
    defaultModelSelect = element("select", "", "rsi-select rsi-subagent-select");
    defaultModelSelect.id = "rsi-subagent-default-model";
    defaultModelSelect.name = "default_model";
    defaultModelSelect.addEventListener("change", () => {
      const value = defaultModelSelect!.value;
      if (!value) {
        draftDefaultModel = undefined;
      } else {
        const sep = value.indexOf("\0");
        draftDefaultModel = sep > 0
          ? { deployment: value.slice(0, sep), model: value.slice(sep + 1) }
          : undefined;
      }
      syncSaveState();
    });
    defWrap.append(defCopy, defaultModelSelect);

    const policyWrap = element("div", "", "rsi-subagent-permission");
    const policyTop = element("div", "", "rsi-subagent-toggle-row");
    const policyHead = element("div", "", "rsi-plugin-field-head");
    const policyLabelText = t("pluginSettings.subagent.modelPolicy");
    const policyLbl = element("label", policyLabelText);
    policyLbl.htmlFor = "rsi-subagent-model-policy";
    policyHead.append(policyLbl, makeOverrideMeta("allowed_models", policyLabelText));
    allowPolicySelect = element("select", "", "rsi-select rsi-subagent-select rsi-subagent-policy-select");
    allowPolicySelect.id = "rsi-subagent-model-policy";
    allowPolicySelect.name = "allowed_models_mode";
    allowPolicySelect.dataset.policy = draftAllowPolicy;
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
      renderSubagentModelControls();
      syncSaveState();
    });
    policyTop.append(policyHead, allowPolicySelect);
    policyWrap.append(policyTop, element("p", t("pluginSettings.subagent.modelPolicyHint"), "rsi-plugin-hint"));

    catalogFeedback = element("div", "", "rsi-plugin-status-slot");
    allowlistBox = element("fieldset", "", "rsi-subagent-allowlist");
    allowlistBox.hidden = true;
    allowlistError = element("p", t("pluginSettings.subagent.allowlistRequired"), "rsi-plugin-hint is-error");
    allowlistError.setAttribute("role", "alert");
    allowlistError.hidden = true;

    modelsSection.append(defWrap, policyWrap, catalogFeedback, allowlistBox, allowlistError);
    controls.append(modelsSection);
  }

  const save = element("button", t("pluginSettings.save"), "rsi-btn rsi-btn-primary rsi-plugin-save");
  save.type = "submit";
  const actions = element("div", "", "rsi-inline-row rsi-plugin-actions");
  actions.append(save, reload);
  form.append(controls, actions, notice);
  panel.append(form);

  let retrievalState: "idle" | "loading" | "ready" | "error" = "idle";
  let retrievalProviders: RetrievalProviders | undefined;
  function renderRetrievalProviders() {
    if (!isRetrieval || !retrievalStatusEl) return;
    retrievalStatusEl.replaceChildren();
    if (retrievalState === "loading") {
      const msg = element("p", t("pluginSettings.search.providersLoading"), "rsi-plugin-hint");
      msg.setAttribute("role", "status");
      retrievalStatusEl.append(msg);
      return;
    }
    if (retrievalState === "error") {
      const row = element("div", "", "rsi-inline-row rsi-plugin-provider-error");
      row.setAttribute("role", "alert");
      const msg = element("span", t("pluginSettings.search.providersFailed"));
      const retryBtn = button(t("pluginSettings.subagent.catalogRetry"), () => void loadRetrievalProviders(), "rsi-btn-ghost");
      retryBtn.dataset.action = "retry-retrieval-providers";
      row.append(msg, retryBtn);
      retrievalStatusEl.append(row);
      return;
    }
    if (!retrievalProviders) return;
    const exa = retrievalProviders.search.find(p => p.id === "exa") ?? retrievalProviders.search[0];
    if (exa && searchHintEl) {
      searchHintEl.dataset.retrievalProvider = exa.id;
      searchHintEl.textContent = exa.id === "exa"
        ? t("pluginSettings.search.searchDefaultHint")
        : exa.description || t("pluginSettings.search.searchDefaultHint");
    }
    const local = retrievalProviders.fetch.find(p => p.id === "local") ?? retrievalProviders.fetch[0];
    if (local && fetchHintEl) {
      fetchHintEl.dataset.retrievalProvider = local.id;
      fetchHintEl.textContent = local.id === "local"
        ? t("pluginSettings.search.fetchDefaultHint")
        : local.description || t("pluginSettings.search.fetchDefaultHint");
    }
  }
  async function loadRetrievalProviders() {
    if (!isRetrieval) return;
    retrievalState = "loading";
    renderRetrievalProviders();
    try {
      const providers = await readRetrievalProviders(mux, signal);
      if (signal.aborted) return;
      retrievalProviders = providers;
      retrievalState = "ready";
    } catch {
      if (signal.aborted) return;
      retrievalState = "error";
    }
    renderRetrievalProviders();
  }

  const dismiss = isRetrieval && searchFieldBoxEl
    ? mountAccount(searchFieldBoxEl, slots, "exa", t("pluginSettings.exa"), (section, abortSignal) =>
        credentialEditor(section, mux, abortSignal))
    : undefined;

  let accepted: Configuration<Fields> | undefined;
  let overridden = new Set<string>();
  let writable = true;
  let busy = false;

  function renderSubagentModelControls() {
    if (!isSubagent || !defaultModelSelect || !allowPolicySelect || !allowlistBox || !allowlistError || !catalogFeedback) return;
    const grouped = new Map<string, ModelRefWire[]>();
    const liveKeys = new Set<string>();
    for (const route of catalogRoutes) {
      const key = routeKey(route);
      liveKeys.add(key);
      let list = grouped.get(route.deployment);
      if (!list) {
        list = [];
        grouped.set(route.deployment, list);
      }
      list.push(route);
    }

    // Default model select
    const selectedDefaultKey = draftDefaultModel ? routeKey(draftDefaultModel) : "";
    defaultModelSelect.replaceChildren();
    const inheritOpt = element("option", t("pluginSettings.subagent.defaultModelInherit"));
    inheritOpt.value = "";
    inheritOpt.selected = selectedDefaultKey === "";
    defaultModelSelect.append(inheritOpt);
    for (const [deployment, list] of grouped) {
      const group = doc.createElement("optgroup");
      group.label = deployment;
      for (const route of list) {
        const key = routeKey(route);
        const opt = element("option", `${deployment} / ${route.model}`);
        opt.value = key;
        opt.selected = key === selectedDefaultKey;
        group.append(opt);
      }
      defaultModelSelect.append(group);
    }
    if (draftDefaultModel && !liveKeys.has(selectedDefaultKey)) {
      const unavailableGroup = doc.createElement("optgroup");
      unavailableGroup.label = t("pluginSettings.subagent.unavailableGroup");
      const opt = element("option", `${draftDefaultModel.deployment}/${draftDefaultModel.model} (${t("pluginSettings.subagent.unavailableBadge")})`);
      opt.value = selectedDefaultKey;
      opt.selected = true;
      unavailableGroup.append(opt);
      defaultModelSelect.append(unavailableGroup);
    }

    // Policy select
    allowPolicySelect.value = draftAllowPolicy;
    allowPolicySelect.dataset.policy = draftAllowPolicy;

    // Catalog feedback
    catalogFeedback.replaceChildren();
    if (catalogStatus === "loading") {
      const msg = element("p", t("pluginSettings.subagent.catalogLoading"), "rsi-muted-note");
      msg.setAttribute("role", "status");
      catalogFeedback.append(msg);
    } else if (catalogStatus === "error") {
      const row = element("div", "", "rsi-inline-row");
      row.setAttribute("role", "alert");
      const msg = element("span", t("pluginSettings.subagent.catalogFailed"), "rsi-muted-note");
      const retryBtn = button(t("pluginSettings.subagent.catalogRetry"), () => void loadSubagentCatalog(), "rsi-btn-ghost");
      retryBtn.dataset.action = "retry-subagent-models";
      row.append(msg, retryBtn);
      catalogFeedback.append(row);
    }

    // Allowlist checkboxes
    const showList = draftAllowPolicy === "allowlist";
    allowlistBox.hidden = !showList;
    if (showList) {
      allowlistBox.replaceChildren(element("legend", t("pluginSettings.subagent.allowedModels")));
      const unavailable: ModelRefWire[] = [];
      for (const [key, route] of draftAllowedSet) {
        if (!liveKeys.has(key)) unavailable.push(route);
      }
      if (grouped.size === 0 && unavailable.length === 0) {
        if (catalogStatus === "ready") {
          allowlistBox.append(element("p", t("pluginSettings.subagent.catalogEmpty"), "rsi-muted-note"));
        }
      } else {
        const addGroup = (title: string, routes: ModelRefWire[], isUnavailable: boolean) => {
          const groupEl = element("div", "", "rsi-subagent-group");
          groupEl.append(element("div", title, "rsi-subagent-group-title"));
          for (const route of routes) {
            const key = routeKey(route);
            const lbl = element("label", "", "rsi-plugin-toggle");
            const cb = element("input");
            cb.type = "checkbox";
            cb.dataset.subagentModel = `${route.deployment}/${route.model}`;
            cb.checked = draftAllowedSet.has(key);
            cb.disabled = !writable || busy;
            cb.addEventListener("change", () => {
              if (cb.checked) draftAllowedSet.set(key, route);
              else draftAllowedSet.delete(key);
              allowlistError!.hidden = draftAllowedSet.size > 0;
              syncSaveState();
            });
            lbl.append(cb, element("span", `${route.deployment} / ${route.model}`));
            if (isUnavailable) {
              lbl.append(element("span", t("pluginSettings.subagent.unavailableBadge"), "rsi-pill"));
            }
            groupEl.append(lbl);
          }
          allowlistBox!.append(groupEl);
        };
        for (const [deployment, routes] of grouped) addGroup(deployment, routes, false);
        if (unavailable.length > 0) addGroup(t("pluginSettings.subagent.unavailableGroup"), unavailable, true);
      }
      allowlistError.hidden = draftAllowedSet.size > 0;
    } else {
      allowlistError.hidden = true;
    }
  }

  async function loadSubagentCatalog() {
    if (!isSubagent) return;
    catalogStatus = "loading";
    renderSubagentModelControls();
    try {
      const routes = await readModelRoutes(mux, signal);
      if (signal.aborted) return;
      catalogRoutes = routes;
      catalogStatus = "ready";
    } catch {
      if (signal.aborted) return;
      catalogStatus = "error";
    }
    renderSubagentModelControls();
  }

  function syncOverrideMeta() {
    for (const [fieldName, { badge, resetBtn }] of fieldMeta) {
      const isOverridden = overridden.has(fieldName);
      badge.hidden = !isOverridden;
      resetBtn.hidden = !isOverridden;
      resetBtn.disabled = !writable || busy;
    }
  }

  function pendingMutations(): { setFields: Fields; resetFields: string[]; invalid: boolean } {
    const setFields: Fields = {};
    const resetFields: string[] = [];
    for (const input of inputs) {
      const value = readScalar(input);
      if (value !== accepted?.value[input.name]) setFields[input.name] = value;
    }
    let invalid = false;
    if (isSubagent && accepted) {
      const acceptedDefault = isModelRef(accepted.value.default_model) ? accepted.value.default_model : undefined;
      if (!sameModelRef(draftDefaultModel, acceptedDefault)) {
        if (draftDefaultModel) setFields.default_model = draftDefaultModel;
        else if (acceptedDefault || overridden.has("default_model")) resetFields.push("default_model");
      }
      const acceptedAllowed = readAllowedList(accepted.value.allowed_models);
      if (draftAllowPolicy === "inherit") {
        if (acceptedAllowed !== undefined || overridden.has("allowed_models")) {
          resetFields.push("allowed_models");
        }
      } else if (draftAllowPolicy === "disallow") {
        if (!sameModelList([], acceptedAllowed)) setFields.allowed_models = [];
      } else {
        const nextAllowed = [...draftAllowedSet.values()];
        if (nextAllowed.length === 0) {
          invalid = true;
        } else if (!sameModelList(nextAllowed, acceptedAllowed)) {
          setFields.allowed_models = nextAllowed;
        }
      }
    }
    return { setFields, resetFields, invalid };
  }

  function syncSaveState() {
    if (!accepted) {
      save.disabled = true;
      return;
    }
    const { setFields, resetFields, invalid } = pendingMutations();
    const hasChanges = Object.keys(setFields).length > 0 || resetFields.length > 0;
    save.disabled = busy || !writable || !reload.hidden || invalid || !hasChanges;
  }

  function setFieldsDisabled(disabled: boolean) {
    controls.disabled = !isRetrieval && disabled;
    for (const input of inputs) input.disabled = disabled;
    if (defaultModelSelect) defaultModelSelect.disabled = disabled;
    if (allowPolicySelect) allowPolicySelect.disabled = disabled;
  }

  function syncSubagentDraftFromSnapshot(snapshot: Configuration<Fields>) {
    if (!isSubagent) return;
    draftDefaultModel = isModelRef(snapshot.value.default_model) ? snapshot.value.default_model : undefined;
    const savedAllowed = readAllowedList(snapshot.value.allowed_models);
    if (savedAllowed === undefined) {
      draftAllowPolicy = "inherit";
      draftAllowedSet = new Map();
    } else if (savedAllowed.length === 0) {
      draftAllowPolicy = "disallow";
      draftAllowedSet = new Map();
    } else {
      draftAllowPolicy = "allowlist";
      draftAllowedSet = new Map(savedAllowed.map(route => [routeKey(route), route]));
    }
    renderSubagentModelControls();
  }

  function show(snapshot: Configuration<Fields>, desc?: SettingsDescription<Fields>) {
    accepted = snapshot;
    if (desc) {
      overridden = new Set(desc.overridden ?? []);
      writable = desc.writable !== false;
    }
    for (const input of inputs) {
      writeScalar(input, snapshot.value[input.name]);
    }
    syncSubagentDraftFromSnapshot(snapshot);
    controls.hidden = false;
    setFieldsDisabled(!writable || busy);
    save.hidden = false;
    reload.hidden = true;
    syncOverrideMeta();
    syncSaveState();
    if (!writable && !notice.textContent) {
      notice.textContent = t("pluginSettings.readOnly");
    }
  }

  async function resetOneField(fieldName: string) {
    if (!accepted || busy || !writable) return;
    busy = true;
    save.disabled = true;
    setFieldsDisabled(true);
    syncOverrideMeta();
    notice.textContent = t("pluginSettings.saving");
    try {
      const snapshot = await resetSettingField<Fields>(mux, namespace, accepted, fieldName, signal);
      if (signal.aborted) return;
      accepted = snapshot;
      overridden.delete(fieldName);
      const scalar = inputs.find(input => input.name === fieldName);
      if (scalar) {
        writeScalar(scalar, snapshot.value[fieldName]);
      } else if (isSubagent && fieldName === "default_model") {
        draftDefaultModel = isModelRef(snapshot.value.default_model) ? snapshot.value.default_model : undefined;
        renderSubagentModelControls();
      } else if (isSubagent && fieldName === "allowed_models") {
        const savedAllowed = readAllowedList(snapshot.value.allowed_models);
        draftAllowPolicy = savedAllowed === undefined ? "inherit" : savedAllowed.length === 0 ? "disallow" : "allowlist";
        draftAllowedSet = new Map((savedAllowed ?? []).map(route => [routeKey(route), route]));
        renderSubagentModelControls();
      }
      reload.hidden = true;
      notice.textContent = t("pluginSettings.resetDone");
    } catch (error) {
      if (signal.aborted) return;
      notice.textContent = settingsError(error);
      reload.hidden = false;
    } finally {
      busy = false;
      setFieldsDisabled(!accepted || !writable);
      syncOverrideMeta();
      syncSaveState();
    }
  }

  async function load(moveFocus = false) {
    busy = true;
    reload.disabled = save.disabled = true;
    setFieldsDisabled(true);
    syncOverrideMeta();
    notice.textContent = t("plugin.state.loading");
    try {
      const { snapshot, description } = await readConsistentSettings<Fields>(mux, namespace, signal);
      if (signal.aborted) return;
      if (!snapshot?.value) throw new Error("Missing settings snapshot");
      busy = false;
      notice.textContent = "";
      show(snapshot, description);
    } catch (error) {
      if (signal.aborted) return;
      busy = false;
      notice.textContent = settingsError(error);
      reload.hidden = false;
    } finally {
      busy = false;
      setFieldsDisabled(!accepted || !writable);
      reload.disabled = false;
      syncOverrideMeta();
      syncSaveState();
    }
    if (moveFocus && accepted) inputs[0]?.focus();
  }

  form.addEventListener("input", () => {
    syncSaveState();
    if (reload.hidden && writable) notice.textContent = "";
  });
  form.addEventListener("change", () => {
    syncSaveState();
    if (reload.hidden && writable) notice.textContent = "";
  });
  form.addEventListener("submit", async event => {
    event.preventDefault();
    if (!accepted || save.disabled || busy || !writable) return;
    const { setFields, resetFields, invalid } = pendingMutations();
    if (invalid) return;
    busy = true;
    save.disabled = true;
    setFieldsDisabled(true);
    syncOverrideMeta();
    notice.textContent = t("pluginSettings.saving");
    try {
      let current = accepted;
      const setKeys = Object.keys(setFields);
      if (setKeys.length > 0) {
        current = await changeSettings<Fields>(mux, namespace, current, setFields, signal);
        if (signal.aborted) return;
        accepted = current;
        for (const key of setKeys) overridden.add(key);
      }
      for (const fieldName of resetFields) {
        current = await resetSettingField<Fields>(mux, namespace, current, fieldName, signal);
        if (signal.aborted) return;
        accepted = current;
        overridden.delete(fieldName);
      }
      busy = false;
      show(current);
      notice.textContent = t("pluginSettings.saved");
    } catch (error) {
      if (signal.aborted) return;
      busy = false;
      notice.textContent = settingsError(error);
      reload.hidden = false;
    } finally {
      busy = false;
      setFieldsDisabled(!accepted || !writable);
      syncOverrideMeta();
      syncSaveState();
    }
  });
  controls.hidden = !isRetrieval;
  reload.hidden = save.hidden = true;
  setFieldsDisabled(true);
  void load();
  if (isSubagent) void loadSubagentCatalog();
  if (isRetrieval) void loadRetrievalProviders();
  return { dismiss, dispose() { dismiss?.(); lifetime.abort(); } };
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
