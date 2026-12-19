import { tabList } from "../primitives/tab-list.ts";
import { icon } from "../primitives/icon.ts";
import { modelOption, selectedModel } from "./model-option.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";
import { singleRootSlot } from "./single-root-slot.ts";
import { slotList } from "./slot-list.ts";
import { localeStore, t, type LocaleCode } from "../kernel/i18n.ts";
import { createSlotRefresh, type RegisteredSlotContribution, type SlotOutletController, type SlotRegistry } from "../kernel/slots.ts";
import { localizeGeneralSettings, renderGeneralSettings } from "./general-settings.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import {
  PROVIDER_OWNER_BY_KIND,
  DEFAULT_ENDPOINT_BY_KIND,
  credentialMapKey,
  providerSlot,
  formatCapacity,
  modelRouteKey,
  parseCapacity,
  setupMessage,
  supplementDiscoveredModel,
  type CredentialStatusWire,
  type DiscoveredModelWire,
  type LanguageModelLimitsWire,
  type ManagedProviderWire,
  type ProviderKind,
} from "../models/setup-store.ts";

export type SettingsTabId = "general" | "models";

interface ModelRowDraft {
  id: string;
  contextText: string;
  outputText: string;
}

interface ProviderEditorDraft {
  openedAt: string;
  keyField?: HTMLInputElement;
  lookup?: {slot: string; status: CredentialStatusWire | undefined};
  baseDefinition: ManagedProviderWire | null;
  provider: ProviderKind;
  deployment: string;
  endpoint: string;
  slot: string;
  deepseekProtocol: "chat-completions" | "responses";
  compatiblePath: string;
  rows: ModelRowDraft[];
  setAsDefault: boolean;
}

export interface SettingsDialogController {
  open(section?: string): void;
  close(): void;
  handleKeyDown(event: KeyboardEvent): void;
  rerender(tab?: SettingsTabId): void;
}

function makeField(doc: Document, id: string, labelText: string, control: HTMLElement): HTMLElement {
  const wrap = doc.createElement("div");
  wrap.className = "rsi-field";
  const lbl = doc.createElement("label");
  lbl.htmlFor = id;
  lbl.textContent = labelText;
  control.id = id;
  wrap.append(lbl, control);
  return wrap;
}

function credentialLabel(status?: CredentialStatusWire): string {
  const availability = status?.availability;
  switch (availability?.kind) {
    case "configured": return availability.source.kind === "environment"
      ? availability.source.variable : t("settings.models.keyConfigured");
    case "missing": return t("settings.models.keyMissing");
    case "unavailable": return t("settings.models.keyUnavailable");
    default: return t("settings.models.keyUnknown");
  }
}

function editProvider(entry: ManagedProviderWire, openedAt: string): ProviderEditorDraft {
  const cfg = entry.config;
  const models = cfg.language_models as Record<string, LanguageModelLimitsWire>;
  return {
    openedAt,
    baseDefinition: entry,
    provider: entry.provider,
    deployment: cfg.deployment,
    endpoint: String(cfg.endpoint),
    slot: providerSlot(entry),
    deepseekProtocol: cfg.protocol === "chat-completions" ? "chat-completions" : "responses",
    compatiblePath: typeof cfg.path === "string" ? cfg.path : "/v1/chat/completions",
    rows: Object.entries(models).map(([id, limits]) => ({
      id,
      contextText: formatCapacity(limits.context_window_tokens),
      outputText: formatCapacity(limits.max_output_reserve_tokens),
    })),
    setAsDefault: false,
  };
}

function newProvider(
  provider: ProviderKind, openedAt: string, deployments: ManagedProviderWire[], setAsDefault: boolean,
): ProviderEditorDraft {
  const stem = provider === "openai-compatible" ? "compatible" : provider;
  const taken = new Set<string>();
  let sameFamily = false;
  for (const entry of deployments) {
    taken.add(entry.config.deployment);
    if (entry.provider === provider) {
      sameFamily = true;
      taken.add(providerSlot(entry));
    }
  }
  let deployment: string = stem;
  for (let suffix = 2; taken.has(deployment); suffix++) deployment = `${stem}-${suffix}`;
  const row = provider === "deepseek"
    ? {id: "deepseek-flash", contextText: "1M", outputText: "384K"}
    : provider === "openai"
      ? {id: "gpt-5-mini", contextText: "400K", outputText: "128K"}
      : {id: "", contextText: "128K", outputText: "8192"};
  return {
    openedAt, provider, deployment, setAsDefault,
    baseDefinition: null,
    slot: sameFamily ? deployment : "default",
    endpoint: DEFAULT_ENDPOINT_BY_KIND[provider],
    deepseekProtocol: "responses",
    compatiblePath: "/v1/chat/completions",
    rows: [row],
  };
}

export function createSettingsDialogController(
  doc: Document,
  shell: HTMLElement,
  controller: WorkbenchController,
  slots: SlotRegistry,
  handles: InstalledWorkbenchComposition["handles"],
  launcher: HTMLButtonElement,
  onAfterClose?: () => void,
): SettingsDialogController {
  let view: ReturnType<typeof createView> | undefined;
  type Tab = SettingsTabId | RegisteredSlotContribution;
  let activeTab: Tab = "general";
  let updateModels: (() => void) | undefined;
  let editorAutoOpenedOnce = false;
  let draft: ProviderEditorDraft | null = null;
  let discovery: {owner: ProviderEditorDraft; controller: AbortController; content: HTMLElement} | undefined;
  function clearDiscovery() {
    discovery?.controller.abort();
    discovery?.content.remove();
    discovery = undefined;
  }
  let pendingDelete: {name: string; revision: string} | null = null;
  let localValidationError: string | null = null;
  let mountedSection: Tab | undefined;
  let unmountSection: (() => void) | undefined;
  let unsubscribeSections: (() => void) | undefined;
  let navSections: readonly RegisteredSlotContribution[] | undefined;
  let navLocale: LocaleCode | undefined;
  let navSelected: Tab | undefined;

  const close = () => {
    if (!view) return;
    const {dialogEl, labels, actionLists, syncNavigation, stopMarks, topCloseBtnEl} = view;
    topCloseBtnEl.removeEventListener("click", close);
    view = undefined;
    window.removeEventListener("resize", syncNavigation);
    unsubscribeSections?.();
    unsubscribeSections = undefined;
    mountedSection = undefined;
    const releaseSection = unmountSection;
    unmountSection = undefined;
    navSections = undefined;
    navLocale = undefined;
    navSelected = undefined;
    activeTab = "general";
    clearDiscovery();
    pendingDelete = null;
    localValidationError = null;
    launcher.ariaExpanded = "false";
    dialogEl.close();
    dialogEl.remove();
    releaseSection?.();
    stopMarks();
    for (const show of actionLists) show(undefined);
    for (const label of labels) label.dispose();
    if (!view) onAfterClose?.();
  };

  const buildValidatedDefinition = (
    d: ProviderEditorDraft,
  ): { definition: ManagedProviderWire; firstModelId: string } | { error: string } => {
    const deployment = d.deployment.trim();
    if (!/^[!-~]{1,248}$/.test(deployment)) {
      return { error: t("settings.models.nameInvalid") };
    }
    const endpoint = d.endpoint.trim();
    try {
      const parsed = new URL(endpoint);
      if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
        return { error: t("settings.models.endpointInvalid") };
      }
    } catch {
      return { error: t("settings.models.endpointInvalid") };
    }
    const slot = d.slot;
    const languageModels: Record<string, LanguageModelLimitsWire> = Object.create(null);
    let firstModelId = "";

    const baseCfg = d.baseDefinition?.provider === d.provider ? d.baseDefinition.config : undefined;
    const baseModels = ((baseCfg?.language_models ?? {}) as Record<
      string,
      Partial<LanguageModelLimitsWire>
    >);

    for (const row of d.rows) {
      const id = row.id.trim();
      if (!id) continue;
      if (!/^[!-~]{1,255}$/.test(id)) {
        return { error: t("settings.models.modelInvalid") };
      }
      if (Object.hasOwn(languageModels, id)) {
        return { error: t("settings.models.modelDuplicate", {id}) };
      }
      if (!firstModelId) firstModelId = id;

      const enriched = supplementDiscoveredModel(
        { provider: d.provider, endpoint, slot },
        {
          id,
          context_window_tokens: parseCapacity(row.contextText),
          max_output_tokens: parseCapacity(row.outputText),
        },
      );
      const ctx = enriched.context_window_tokens;
      const out = enriched.max_output_tokens;
      if (typeof ctx !== "number" || !Number.isInteger(ctx) || ctx < 2) {
        return {
          error: t("settings.models.contextInvalid", {id}),
        };
      }
      if (typeof out !== "number" || !Number.isInteger(out) || out < 1 || out >= ctx) {
        return {
          error: t("settings.models.outputInvalid", {id, context: formatCapacity(ctx)}),
        };
      }
      const prevReserve = baseModels[id]?.default_output_reserve_tokens;
      const preservedReserve =
        typeof prevReserve === "number" && Number.isInteger(prevReserve) && prevReserve >= 1
          ? Math.min(prevReserve, out)
          : Math.min(4_096, out);
      languageModels[id] = {
        ...baseModels[id],
        context_window_tokens: ctx,
        default_output_reserve_tokens: preservedReserve,
        max_output_reserve_tokens: out,
      };
    }

    if (!firstModelId && (d.provider !== "openai" || !baseCfg?.image || d.setAsDefault)) {
      return { error: t("settings.models.modelsRequired") };
    }

    const config: ManagedProviderWire["config"] = { ...baseCfg, deployment, endpoint };
    config.credential = {
      owner: PROVIDER_OWNER_BY_KIND[d.provider],
      slot,
    };
    config.language_models = languageModels;
    for (const field of ["reasoning_efforts", "image_input", "default_output_tokens"]) {
      const values = baseCfg?.[field] as Record<string, unknown> | undefined;
      if (!values) continue;
      let retained = values;
      for (const id of Object.keys(values)) {
        if (Object.hasOwn(languageModels, id)) continue;
        if (retained === values) retained = { ...values };
        delete retained[id];
      }
      config[field] = retained;
    }
    if (d.provider === "deepseek") {
      config.protocol = d.deepseekProtocol;
    } else if (d.provider === "openai") {
      config.language = Boolean(firstModelId);
      config.image ??= false;
    } else {
      config.path = d.compatiblePath.trim() || "/v1/chat/completions";
      config.allow_image_input ??= false;
    }

    return {
      definition: { provider: d.provider, config },
      firstModelId,
    };
  };

  const focusSelectedTab = () => view?.tabsBarEl.querySelector<HTMLElement>('[aria-selected="true"]')?.focus();

  const renderModelsTab = (panel: HTMLElement) => {
    const lifetime = new AbortController();
    const listeners = {signal:lifetime.signal};
    const setupSnap = controller.setup.store.getSnapshot();
    const deployments = setupSnap.providersSnapshot?.deployments ?? [];
    const firstSetup = deployments.length === 0 && !setupSnap.defaultModel;
    const startProvider = (provider: ProviderKind, revision: string, prior?: ProviderEditorDraft) => {
      localValidationError = null;
      const original = prior?.baseDefinition;
      draft = original?.provider === provider
        ? editProvider(original, revision)
        : newProvider(provider, revision, deployments, firstSetup);
      if (prior) {
        draft.setAsDefault = prior.setAsDefault && draft.rows.length > 0;
        if (original) {
          draft.baseDefinition = original;
          draft.deployment = prior.deployment;
        }
      }
      rerender();
    };

    const revision = setupSnap.providersSnapshot?.desired_revision;
    if (pendingDelete && pendingDelete.revision !== revision) pendingDelete = null;
    if (!editorAutoOpenedOnce && revision !== undefined && setupSnap.allowed && deployments.length === 0) {
      editorAutoOpenedOnce = true;
      draft ??= newProvider("deepseek", revision, deployments, firstSetup);
    }

    const editor = setupSnap.allowed ? draft : null;
    if (!setupSnap.allowed && !setupSnap.loading) {
      const roBanner = doc.createElement("p");
      roBanner.className = "rsi-muted-note";
      roBanner.textContent = t("settings.models.readOnly");
      panel.appendChild(roBanner);
    }

    if (
      setupSnap.providersSnapshot &&
      (setupSnap.providersSnapshot.applying ||
        setupSnap.providersSnapshot.applied_revision !==
          setupSnap.providersSnapshot.desired_revision ||
        setupSnap.providersSnapshot.diagnostic)
    ) {
      const convBanner = doc.createElement("div");
      convBanner.className = "rsi-receipt is-unknown";
      convBanner.setAttribute("role", "status");
      convBanner.textContent =
        setupSnap.providersSnapshot.diagnostic ??
        t("settings.models.applyingRevisions", {desired: setupSnap.providersSnapshot.desired_revision, applied: setupSnap.providersSnapshot.applied_revision});
      panel.appendChild(convBanner);
    }

    const errorText = localValidationError ?? setupSnap.lastDiagnostic;
    const diag = errorText ? doc.createElement("div") : null;
    if (diag) {
      diag.className = "rsi-receipt is-failed rsi-provider-error";
      diag.setAttribute("role", "alert");
      diag.tabIndex = -1;
      diag.textContent = errorText;
      if (!draft || !setupSnap.allowed) panel.append(diag);
    }

    // Default conversation model selector when routes exist
    if (setupSnap.configuredModels.length > 0) {
      const defCard = doc.createElement("div");
      defCard.className = "rsi-card";

      const routeSelect = doc.createElement("select");
      routeSelect.className = "rsi-select";
      routeSelect.dataset.setting = "default-model";
      routeSelect.disabled = !setupSnap.agentSettingsVersion || Boolean(setupSnap.busyOperation);

      const currentDefaultKey = setupSnap.defaultModel
        ? modelRouteKey(setupSnap.defaultModel)
        : "";
      const emptyOpt = doc.createElement("option");
      emptyOpt.value = "";
      emptyOpt.textContent = t("settings.models.selectDefault");
      emptyOpt.selected = !currentDefaultKey;
      routeSelect.appendChild(emptyOpt);

      for (const m of setupSnap.configuredModels) {
        const opt = modelOption(doc, m);
        opt.selected = opt.value === currentDefaultKey;
        routeSelect.appendChild(opt);
      }

      const activeDesc = controller.setup.cachedDescription(currentDefaultKey);
      if (!activeDesc && setupSnap.defaultModel) void controller.setup.describeModel(setupSnap.defaultModel);
      const supportedEfforts = activeDesc?.profile?.reasoning_efforts?.supported ?? [];

      const effortSelect = doc.createElement("select");
      effortSelect.className = "rsi-select";
      effortSelect.dataset.setting = "default-effort";
      effortSelect.disabled =
        !setupSnap.defaultModel ||
        !setupSnap.agentSettingsVersion ||
        Boolean(setupSnap.busyOperation);
      const defEffOpt = doc.createElement("option");
      defEffOpt.value = "";
      defEffOpt.textContent = t("composer.effort.default");
      defEffOpt.selected = !setupSnap.defaultReasoningEffort;
      effortSelect.appendChild(defEffOpt);
      for (const eff of supportedEfforts) {
        const opt = doc.createElement("option");
        opt.value = eff;
        opt.textContent = eff;
        opt.selected = setupSnap.defaultReasoningEffort === eff;
        effortSelect.appendChild(opt);
      }

      routeSelect.addEventListener("change", () => {
        void controller.setup.setDefaultConversationModel(selectedModel(routeSelect), null);
      }, listeners);
      effortSelect.addEventListener("change", () => {
        if (!setupSnap.defaultModel) return;
        void controller.setup.setDefaultConversationModel(
          setupSnap.defaultModel,
          effortSelect.value || null,
        );
      }, listeners);

      const grid = doc.createElement("div");
      grid.className = "rsi-grid-2";
      grid.append(
        makeField(doc, "rsi-default-route", t("settings.models.defaultRoute"), routeSelect),
        makeField(doc, "rsi-default-effort", t("composer.effort.label"), effortSelect),
      );
      defCard.appendChild(grid);
      panel.appendChild(defCard);
    }

    // Configured provider rows
    const headerRow = doc.createElement("div");
    headerRow.className = "rsi-card-header";
    const provTitle = doc.createElement("strong");
    provTitle.textContent = t("settings.models.providersHeading");
    const headerBtns = doc.createElement("div");
    headerBtns.className = "rsi-inline-row";

    const refreshBtn = doc.createElement("button");
    refreshBtn.type = "button";
    refreshBtn.className = "rsi-btn";
    refreshBtn.dataset.action = "refresh-setup";
    refreshBtn.textContent = t("tasks.refresh");
    refreshBtn.disabled = setupSnap.loading || Boolean(setupSnap.busyOperation);
    refreshBtn.addEventListener("click", () => {
      localValidationError = null;
      void controller.setup.refreshProviderSettings();
    }, listeners);
    headerBtns.appendChild(refreshBtn);

    if (setupSnap.allowed && revision !== undefined) {
      const addBtn = doc.createElement("button");
      addBtn.type = "button";
      addBtn.className = "rsi-btn rsi-btn-primary";
      addBtn.dataset.action = "add-provider";
      addBtn.textContent = `+ ${t("settings.models.addProvider")}`;
      addBtn.disabled = Boolean(setupSnap.busyOperation);
      addBtn.addEventListener("click", () => startProvider("deepseek", revision), listeners);
      headerBtns.appendChild(addBtn);
    }
    headerRow.append(provTitle, headerBtns);
    panel.appendChild(headerRow);

    const cards: {
      card: HTMLElement;
      entry: ManagedProviderWire;
      keyConfigured: boolean;
      outlet?: SlotOutletController;
    }[] = [];
    for (const entry of deployments) {
      const depName = entry.config.deployment;
      const slot = providerSlot(entry);
      const credStatus = setupSnap.credentialByKey[credentialMapKey(entry.provider, slot)];

      const card = doc.createElement("div");
      card.className = "rsi-card";
      card.dataset.deployment = depName;

      const rowTop = doc.createElement("div");
      rowTop.className = "rsi-card-header";

      const meta = doc.createElement("div");
      meta.className = "rsi-provider-meta";
      const nameEl = doc.createElement("strong");
      nameEl.textContent = depName;
      const famBadge = doc.createElement("span");
      famBadge.className = "rsi-pill";
      famBadge.textContent = entry.provider;

      const keyPill = doc.createElement("span");
      const keyConfigured = credStatus?.availability.kind === "configured";
      keyPill.className = keyConfigured ? "rsi-pill is-ok" : "rsi-pill is-warn";
      keyPill.textContent = credentialLabel(credStatus);

      meta.append(nameEl, famBadge, keyPill);

      const actions = doc.createElement("div");
      actions.className = "rsi-inline-row";
      if (setupSnap.allowed && revision !== undefined) {
        const editBtn = doc.createElement("button");
        editBtn.type = "button";
        editBtn.className = "rsi-btn";
        editBtn.dataset.action = `edit-provider-${depName}`;
        editBtn.textContent = t("settings.models.edit");
        editBtn.addEventListener("click", () => {
          localValidationError = null;
          draft = editProvider(entry, revision);
          rerender();
        }, listeners);
        actions.appendChild(editBtn);

        if (pendingDelete?.name === depName) {
          const confirmBtn = doc.createElement("button");
          confirmBtn.type = "button";
          confirmBtn.className = "rsi-btn rsi-btn-danger";
          confirmBtn.dataset.action = `confirm-remove-${depName}`;
          confirmBtn.textContent = t("settings.models.confirmRemove");
          confirmBtn.addEventListener("click", () => {
            pendingDelete = null;
            void controller.setup.removeProviderDeployment(depName, revision);
          }, listeners);
          actions.appendChild(confirmBtn);
        } else {
          const delBtn = doc.createElement("button");
          delBtn.type = "button";
          delBtn.className = "rsi-btn-ghost";
          delBtn.dataset.action = `remove-provider-${depName}`;
          delBtn.textContent = t("settings.models.remove");
          delBtn.addEventListener("click", () => {
            pendingDelete = {name: depName, revision};
            rerender();
          }, listeners);
          actions.appendChild(delBtn);
        }
      }
      rowTop.append(meta, actions);

      const subText = doc.createElement("div");
      subText.className = "rsi-muted-note";
      subText.textContent = String(entry.config?.endpoint ?? "");
      card.append(rowTop, subText);
      if (setupSnap.allowed && revision !== undefined) {
        const account = doc.createElement("div");
        account.className = "rsi-inline-row rsi-provider-quota";
        const check = doc.createElement("button");
        check.className = "rsi-btn-ghost";
        check.type = "button";
        check.textContent = t("quota.check");
        check.dataset.action = "check-quota";
        const result = doc.createElement("span");
        result.setAttribute("role", "status");
        check.addEventListener("click", async () => {
          if (check.hasAttribute("aria-busy")) return;
          check.setAttribute("aria-busy", "true");
          result.textContent = t("quota.loading");
          try {
            const reading = await controller.setup.readProviderQuota(depName, revision, lifetime.signal);
            if (lifetime.signal.aborted) return;
            if (reading.status === "available") {
              const amount = reading.balances.map(b => b.remaining + " " + b.unit).join(" · ");
              result.textContent = t(reading.sufficient ? "quota.available" : "quota.low", { amount });
            } else {
              result.textContent = t("quota." + reading.status);
            }
          } catch {
            if (!lifetime.signal.aborted) result.textContent = t("quota.unavailable");
          } finally {
            check.removeAttribute("aria-busy");
          }
        }, listeners);
        account.append(check, result);
        card.append(account);
      }
      panel.appendChild(card);
      cards.push({card, entry, keyConfigured});
    }

    const extras = handles["settings.models.provider-card"];
    const focusCard = (card: HTMLElement) => {
      const edit = card.querySelector<HTMLElement>('[data-action^="edit-provider-"]');
      if (edit) edit.focus();
      else focusSelectedTab();
    };
    const syncCards = createSlotRefresh(() => {
      if (!extras) return;
      const items = slots.contributionsFor(extras.name);
      for (const row of cards) {
        const {entry, card, keyConfigured, outlet} = row;
        const entryKey = PROVIDER_OWNER_BY_KIND[entry.provider];
        if (!items.some(item => item.key === entryKey)) {
          if (!outlet) continue;
          if (outlet.element.contains(doc.activeElement)) focusCard(card);
          delete row.outlet;
          outlet.dispose();
          outlet.element.remove();
        } else if (!outlet) {
          const area = doc.createElement("div");
          card.append(area);
          row.outlet = extras.mountOutlet(area, {
            entryKey, focusOnRemoval:() => focusCard(card),
            props: {
              provider:{id:entry.config.deployment, kind:entry.provider},
              configured:true, keyConfigured,
            },
          });
        }
      }
    });
    const unsubscribeCards = cards.length ? slots.subscribe("settings.models.provider-card", syncCards) : undefined;
    if (unsubscribeCards && slots.contributionsFor("settings.models.provider-card").length) syncCards();

    let rowEvents: AbortController | undefined;
    // Provider Editor Card (Add or Edit)
    if (editor) {
      const d = editor;
      const editorCard = doc.createElement("div");
      editorCard.className = "rsi-card";
      editorCard.dataset.section = "provider-editor";

      const editorTop = doc.createElement("div");
      editorTop.className = "rsi-card-header";
      const edHeading = doc.createElement("strong");
      const editing = d.baseDefinition?.config.deployment;
      edHeading.textContent = editing
        ? `${t("settings.models.edit")}: ${editing}`
        : t("settings.models.addProvider");
      const cancelEdBtn = doc.createElement("button");
      cancelEdBtn.type = "button";
      cancelEdBtn.className = "rsi-btn-ghost";
      cancelEdBtn.textContent = t("settings.cancel");
      cancelEdBtn.addEventListener("click", () => {
        draft = null;
        localValidationError = null;
        rerender();
      }, listeners);
      editorTop.append(edHeading, cancelEdBtn);
      editorCard.appendChild(editorTop);

      // Family + Deployment name
      const kindSelect = doc.createElement("select");
      kindSelect.className = "rsi-select";

      for (const [val, label] of [
        ["deepseek", "DeepSeek"],
        ["openai", "OpenAI"],
        ["openai-compatible", "OpenAI-Compatible"],
      ] as const) {
        const opt = doc.createElement("option");
        opt.value = val;
        opt.textContent = label;
        opt.selected = d.provider === val;
        kindSelect.appendChild(opt);
      }
      kindSelect.addEventListener("change", () => startProvider(kindSelect.value as ProviderKind, d.openedAt, d), listeners);

      const depInput = doc.createElement("input");
      depInput.type = "text";
      depInput.className = "rsi-input";
      depInput.value = d.deployment;

      depInput.addEventListener("input", () => {
        d.deployment = depInput.value;
      }, listeners);

      const topGrid = doc.createElement("div");
      topGrid.className = "rsi-grid-2";
      topGrid.append(
        makeField(doc, "rsi-prov-family", t("settings.models.family"), kindSelect),
        makeField(doc, "rsi-prov-deployment", t("settings.models.deploymentName"), depInput),
      );
      editorCard.appendChild(topGrid);

      // Endpoint + Protocol/Path
      const epInput = doc.createElement("input");
      epInput.type = "url";
      epInput.className = "rsi-input";
      epInput.placeholder = "https://api.deepseek.com";
      epInput.value = d.endpoint;

      epInput.addEventListener("input", () => {
        clearDiscovery();
        d.endpoint = epInput.value;
      }, listeners);

      const secondGrid = doc.createElement("div");
      secondGrid.className = "rsi-grid-2";
      secondGrid.appendChild(
        makeField(doc, "rsi-prov-endpoint", t("settings.models.endpoint"), epInput),
      );

      if (d.provider === "deepseek") {
        const protoSelect = doc.createElement("select");
        protoSelect.className = "rsi-select";

        for (const [val, label] of [
          ["responses", t("settings.models.responses")],
          ["chat-completions", "Chat Completions"],
        ] as const) {
          const opt = doc.createElement("option");
          opt.value = val;
          opt.textContent = label;
          opt.selected = d.deepseekProtocol === val;
          protoSelect.appendChild(opt);
        }
        const protocolField = makeField(doc, "rsi-prov-protocol", t("settings.models.protocol"), protoSelect);
        const path = doc.createTextNode("");
        protocolField.querySelector("label")!.append(" · ", path);
        const updatePath = () => {
          path.data = d.deepseekProtocol === "responses" ? "/responses" : "/chat/completions";
        };
        updatePath();
        protoSelect.addEventListener("change", () => {
          d.deepseekProtocol = protoSelect.value as ProviderEditorDraft["deepseekProtocol"];
          updatePath();
        }, listeners);
        secondGrid.appendChild(protocolField);
      } else if (d.provider === "openai-compatible") {
        const pathInput = doc.createElement("input");
        pathInput.type = "text";
        pathInput.className = "rsi-input";
        pathInput.value = d.compatiblePath;

        pathInput.addEventListener("input", () => {
          d.compatiblePath = pathInput.value;
        }, listeners);
        secondGrid.appendChild(
          makeField(doc, "rsi-prov-path", t("settings.models.path"), pathInput),
        );
      }
      editorCard.appendChild(secondGrid);

      const slotInput = doc.createElement("input");
      slotInput.className = "rsi-input";
      slotInput.spellcheck = false;
      slotInput.autocomplete = "off";
      slotInput.value = d.slot;
      slotInput.placeholder = "default";
      const slotField = makeField(doc, "rsi-prov-slot", t("settings.models.slot"), slotInput);
      (d.provider === "openai" ? secondGrid : editorCard).appendChild(slotField);

      const secretWrap = doc.createElement("div");
      secretWrap.className = "rsi-field";
      const secretLbl = doc.createElement("label");
      secretLbl.htmlFor = "rsi-prov-secret";

      const secretRow = doc.createElement("div");
      secretRow.className = "rsi-inline-row";
      const opening = !d.keyField;
      const secretInput = d.keyField ??= doc.createElement("input");
      secretInput.id = "rsi-prov-secret";
      secretInput.type = "password";
      secretInput.autocomplete = "new-password";
      secretInput.spellcheck = false;
      secretInput.className = "rsi-input";
      secretInput.addEventListener("input", clearDiscovery, listeners);

      const saveKeyBtn = doc.createElement("button");
      saveKeyBtn.type = "button";
      saveKeyBtn.className = "rsi-btn";
      saveKeyBtn.dataset.action = "save-credential";
      saveKeyBtn.textContent = t("settings.models.saveKey");
      saveKeyBtn.addEventListener("click", () => {
        const captured = secretInput.value;
        secretInput.value = "";
        localValidationError = null;
        void controller.setup.saveCredential(d.provider, d.slot, captured);
      }, listeners);

      const discoverBtn = doc.createElement("button");
      discoverBtn.type = "button";
      discoverBtn.className = "rsi-btn";
      discoverBtn.dataset.action = "discover-models";
      discoverBtn.textContent = t("settings.models.discover");
      discoverBtn.disabled = Boolean(setupSnap.busyOperation);
      const focusModel = (index: number) => {
        renderRows();
        const field = index >= 0 ? `#rsi-model-id-${index}` : '[data-action="add-model-row"]';
        editorCard.querySelector<HTMLElement>(field)?.focus();
      };
      discoverBtn.addEventListener("click", async () => {
        if (discoverBtn.ariaBusy === "true") return;
        clearDiscovery();
        const transient = secretInput.value;
        secretInput.value = "";
        const request = {provider: d.provider, endpoint: d.endpoint.trim(), slot: d.slot};
        const content = doc.createElement("div");
        const status = doc.createElement("div");
        status.setAttribute("role", "status");
        status.textContent = t("settings.models.listing");
        content.className = "rsi-field";
        content.append(status);
        secretWrap.after(content);
        const abort = new AbortController();
        discovery = {owner: d, controller: abort, content};
        discoverBtn.ariaBusy = "true";
        let models;
        try {
          models = await controller.setup.discoverModels(request, transient, abort.signal);
        } catch {
          if (!abort.signal.aborted) status.textContent = t("settings.models.listFailed");
          return;
        } finally {
          discoverBtn.ariaBusy = null;
        }
        if (abort.signal.aborted) return;
        if (!models.length) {
          status.textContent = t("settings.models.empty");
          return;
        }
        renderCandidates(doc, content, status, models, candidate => {
          if (abort.signal.aborted) return;
          const existing = d.rows.findIndex(row => row.id.trim() === candidate.id);
          if (existing >= 0) return focusModel(existing);
          const blank = d.rows.findIndex(row => !row.id.trim());
          const index = blank < 0 ? d.rows.length : blank;
          d.rows[index] = discoveredRow(supplementDiscoveredModel(request, candidate));
          focusModel(index);
        });
      }, listeners);

      const unsetBtn = doc.createElement("button");
      unsetBtn.type = "button";
      unsetBtn.className = "rsi-btn-ghost";
      unsetBtn.dataset.action = "unset-credential";
      unsetBtn.textContent = t("settings.models.clearKey");
      unsetBtn.disabled = Boolean(setupSnap.busyOperation);
      unsetBtn.addEventListener("click", () => {
        secretInput.value = "";
        clearDiscovery();
        void controller.setup.unsetCredential(d.provider, d.slot);
      }, listeners);

      const knownKey = () => setupSnap.credentialByKey[credentialMapKey(d.provider, d.slot)];
      const showKey = () => {
        const status = knownKey() ?? (d.lookup?.slot === d.slot ? d.lookup.status : undefined);
        const available = status?.availability;
        const readOnly = status?.editable === false;
        secretLbl.textContent = t("settings.models.apiKey") + " (" + credentialLabel(status) + ")";
        secretInput.placeholder = readOnly ? t("settings.models.keyReadOnly") : "sk-…";
        secretInput.disabled = saveKeyBtn.disabled = readOnly || Boolean(setupSnap.busyOperation);
        unsetBtn.hidden = readOnly || available?.kind !== "configured" || available.source.kind === "environment";
      };
      const checkKey = async () => {
        const {provider, slot} = d;
        if (knownKey() || (d.lookup?.slot === slot && d.lookup.status)) return;
        const lookup: NonNullable<ProviderEditorDraft["lookup"]> = {slot, status:undefined};
        d.lookup = lookup;
        const status = await controller.setup.readCredentialStatus(provider, slot, lifetime.signal);
        if (lifetime.signal.aborted || d.lookup !== lookup) return;
        lookup.status = status;
        if (d.slot === slot) showKey();
      };
      slotInput.addEventListener("input", () => {
        clearDiscovery();
        d.slot = slotInput.value.trim() || "default";
        showKey();
      }, listeners);
      slotInput.addEventListener("change", () => {
        slotInput.value = d.slot;
        void checkKey();
      }, listeners);
      showKey();
      if (opening && !setupSnap.loading) void checkKey();
      secretRow.append(secretInput, saveKeyBtn, discoverBtn, unsetBtn);
      secretWrap.append(secretLbl, secretRow);
      editorCard.appendChild(secretWrap);

      if (discovery) editorCard.append(discovery.content);

      // Model rows editor
      const rowsHeading = doc.createElement("div");
      rowsHeading.className = "rsi-card-header";
      const rowsLbl = doc.createElement("strong");
      rowsLbl.textContent = t("settings.models.modelsList");
      const addRowBtn = doc.createElement("button");
      addRowBtn.type = "button";
      addRowBtn.className = "rsi-btn-ghost";
      addRowBtn.dataset.action = "add-model-row";
      addRowBtn.textContent = `+ ${t("settings.models.addModelRow")}`;
      addRowBtn.addEventListener("click", () => {
        d.rows.push({ id: "", contextText: "128K", outputText: "8192" });
        focusModel(d.rows.length - 1);
      }, listeners);
      rowsHeading.append(rowsLbl, addRowBtn);
      editorCard.appendChild(rowsHeading);

      const modelLabel = t("settings.models.modelId");
      const contextLabel = t("settings.models.contextWindow");
      const outputLabel = t("settings.models.maxOutput");
      const fields = doc.createElement("div");
      fields.style.display = "contents";
      editorCard.append(fields);

      const defaultToggleLabel = doc.createElement("label");
      defaultToggleLabel.className = "rsi-leaf-toggle";
      const defaultCb = doc.createElement("input");
      defaultCb.type = "checkbox";
      const renderRows = () => {
        rowEvents?.abort();
        rowEvents = new AbortController();
        const listeners = {signal:rowEvents.signal};
        fields.replaceChildren();
        defaultCb.checked = d.setAsDefault;
        defaultCb.disabled = d.rows.length === 0;
        d.rows.forEach((row, idx) => {
          const rowGrid = doc.createElement("div");
          rowGrid.className = "rsi-grid-3";

          const idInput = doc.createElement("input");
          idInput.type = "text";
          idInput.className = "rsi-input";
          idInput.placeholder = "deepseek-chat";
          idInput.value = row.id;
          idInput.setAttribute("aria-label", `${modelLabel} ${idx + 1}`);
          idInput.addEventListener("input", () => {
            row.id = idInput.value;
            const auto = supplementDiscoveredModel(
              { provider: d.provider, endpoint: d.endpoint, slot: d.slot },
              { id: row.id.trim() },
            );
            if (auto.context_window_tokens && !row.contextText) {
              row.contextText = formatCapacity(auto.context_window_tokens);
              ctxInput.value = row.contextText;
            }
            if (auto.max_output_tokens && !row.outputText) {
              row.outputText = formatCapacity(auto.max_output_tokens);
              outInput.value = row.outputText;
            }
          }, listeners);

          const ctxInput = doc.createElement("input");
          ctxInput.type = "text";
          ctxInput.className = "rsi-input";
          ctxInput.placeholder = "128K";
          ctxInput.value = row.contextText;
          ctxInput.setAttribute("aria-label", `${contextLabel} ${idx + 1}`);
          ctxInput.addEventListener("input", () => {
            row.contextText = ctxInput.value;
          }, listeners);

          const outWrap = doc.createElement("div");
          outWrap.className = "rsi-inline-row";
          const outInput = doc.createElement("input");
          outInput.id = `rsi-model-out-${idx}`;
          outInput.type = "text";
          outInput.className = "rsi-input";
          outInput.placeholder = "8192";
          outInput.value = row.outputText;
          outInput.setAttribute("aria-label", `${outputLabel} ${idx + 1}`);
          outInput.addEventListener("input", () => {
            row.outputText = outInput.value;
          }, listeners);
          outWrap.appendChild(outInput);

          if (d.rows.length > 1 || (d.provider === "openai" && d.baseDefinition?.config.image)) {
            const rmRowBtn = doc.createElement("button");
            rmRowBtn.type = "button";
            rmRowBtn.className = "rsi-btn-ghost";
            rmRowBtn.dataset.action = `remove-model-row-${idx}`;
            rmRowBtn.textContent = "✕";
            rmRowBtn.setAttribute("aria-label", t("settings.models.removeModel", {row: idx + 1}));
            rmRowBtn.addEventListener("click", () => {
              d.rows.splice(idx, 1);
              if (!d.rows.length) d.setAsDefault = false;
              focusModel(Math.min(idx, d.rows.length - 1));
            }, listeners);
            outWrap.appendChild(rmRowBtn);
          }

          const outFieldWrap = doc.createElement("div");
          outFieldWrap.className = "rsi-field";
          const outLbl = doc.createElement("label");
          outLbl.htmlFor = `rsi-model-out-${idx}`;
          outLbl.textContent = outputLabel;
          outFieldWrap.append(outLbl, outWrap);

          rowGrid.append(
            makeField(doc, `rsi-model-id-${idx}`, modelLabel, idInput),
            makeField(doc, `rsi-model-ctx-${idx}`, contextLabel, ctxInput),
            outFieldWrap,
          );
          fields.appendChild(rowGrid);
        });
      };
      renderRows();
      defaultCb.addEventListener("change", () => {
        d.setAsDefault = defaultCb.checked;
      }, listeners);
      const defaultSpan = doc.createElement("span");
      defaultSpan.textContent = t("settings.models.setDefaultOnSave");
      defaultToggleLabel.append(defaultCb, defaultSpan);
      editorCard.appendChild(defaultToggleLabel);

      const saveRow = doc.createElement("div");
      saveRow.className = "rsi-modal-actions";
      const saveProviderBtn = doc.createElement("button");
      saveProviderBtn.type = "button";
      saveProviderBtn.className = "rsi-btn rsi-btn-primary";
      saveProviderBtn.dataset.action = "save-provider";
      saveProviderBtn.disabled = Boolean(setupSnap.busyOperation);
      saveProviderBtn.textContent = t("settings.models.saveProvider");
      saveProviderBtn.addEventListener("click", () => {
        void (async () => {
          localValidationError = null;
          const built = revision === d.openedAt ? buildValidatedDefinition(d) : {error: t("settings.models.conflict")};
          if ("error" in built) {
            localValidationError = built.error;
            rerender();
            view?.panelEl.querySelector<HTMLElement>(".rsi-provider-error")?.focus();
            return;
          }
          clearDiscovery();
          const key = secretInput.value;
          const slot = d.slot;
          const model = {deployment: built.definition.config.deployment, model: built.firstModelId};
          const setDefault = d.setAsDefault;
          secretInput.value = "";
          const saved = await controller.setup.saveProviderDeployment(built.definition, d.openedAt, d.baseDefinition?.config.deployment ?? null);
          if (!saved) {
            if (draft === d) view?.panelEl.querySelector<HTMLElement>(".rsi-provider-error")?.focus();
            return;
          }
          d.openedAt = saved.desired_revision;
          d.baseDefinition = built.definition;
          if (key.trim() && !await controller.setup.saveCredential(d.provider, slot, key)) return;
          if (saved.applying || saved.applied_revision !== saved.desired_revision || saved.diagnostic) return;
          if (setDefault) {
            const current = controller.setup.store.getSnapshot().defaultModel;
            if (current?.deployment !== model.deployment || current.model !== model.model) {
              if (!await controller.setup.setDefaultConversationModel(model, null)) return;
            }
          }
          if (draft === d) {
            draft = null;
            if (activeTab === "models") rerender();
          }
        })();
      }, listeners);
      saveRow.appendChild(saveProviderBtn);
      if (diag) editorCard.append(diag);
      editorCard.appendChild(saveRow);

      panel.appendChild(editorCard);
    }

    // Independent operation receipts
    if (setupSnap.receipts.length > 0) {
      const recBox = doc.createElement("div");
      recBox.className = "rsi-receipt-list";
      for (const rec of setupSnap.receipts) {
        const item = doc.createElement("div");
        item.className = `rsi-receipt is-${rec.outcome}`;
        item.textContent = typeof rec.message === "string"
          ? `${t("settings.operation." + rec.operation)} · ${rec.message}`
          : setupMessage(rec.message);
        recBox.appendChild(item);
      }
      panel.appendChild(recBox);
    }
    return (leaving: boolean) => {
      lifetime.abort();
      rowEvents?.abort();
      unsubscribeCards?.();
      for (const row of cards) row.outlet?.dispose();
      if (editor?.keyField && (leaving || draft !== editor || !controller.setup.store.getSnapshot().allowed)) {
        editor.keyField.value = "";
        delete editor.keyField;
        delete editor.lookup;
        clearDiscovery();
      }
    };
  };

  function mountSection(panel: HTMLElement, selected: Tab) {
    const id = typeof selected === "string" ? selected : selected.id;
    let readModels = false;
    let releaseContent: (() => void) | undefined;
    function mount(host: HTMLElement) {
      if (selected === "general") return renderGeneralSettings(host, slots);
      if (selected !== "models") {
        const body = doc.createElement("div");
        host.append(body);
        return slots.mountContribution(selected, body, `settings:${selected.pluginId}:${id}`, current => ({
          close() { if (current()) close(); },
        }), "root");
      }
      if (!readModels) {
        readModels = true;
        void controller.setup.refreshProviderSettings();
      }
      const content = doc.createElement("div");
      content.className = "rsi-model-settings";
      const footer = doc.createElement("div");
      host.append(content, footer);
      let release = renderModelsTab(content);
      const tail = handles["settings.models.footer"]?.mountOutlet(footer, {focusOnRemoval:focusSelectedTab});
      updateModels = () => {
        release(false);
        content.replaceChildren();
        release = renderModelsTab(content);
      };
      return () => {
        updateModels = undefined;
        release(true);
        tail?.dispose();
      };
    }

    return slots.mountFactory("settings.section.view", panel, valid => ({
      id,
      close() { if (valid()) close(); },
      placeContent(host: HTMLElement) { if (valid()) releaseContent ??= mount(host); },
    }), {
      releaseContent() {
        releaseContent?.();
        releaseContent = undefined;
      },
      focusOnRemoval:focusSelectedTab,
    });
  }

  function createView() {
    const dialogEl = doc.createElement("dialog");
    dialogEl.className = "rsi-modal";
    dialogEl.setAttribute("aria-labelledby", "rsi-settings-title");
    const modalHeader = doc.createElement("div");
    modalHeader.className = "rsi-modal-header";
    const headingEl = doc.createElement("h2");
    headingEl.id = "rsi-settings-title";

    const topCloseBtnEl = doc.createElement("button");
    topCloseBtnEl.type = "button";
    topCloseBtnEl.dataset.action = "close-settings";
    topCloseBtnEl.addEventListener("click", close);
    const closeLabel = doc.createElement("span");
    closeLabel.id = "rsi-settings-close-label";
    topCloseBtnEl.setAttribute("aria-labelledby", closeLabel.id);
    topCloseBtnEl.append("×", closeLabel);
    const headingText = doc.createTextNode("");
    const closeText = doc.createTextNode("");
    const labels = [
      singleRootSlot(handles, "settings.header", headingEl, headingText),
      singleRootSlot(handles, "settings.close", closeLabel, closeText),
    ];
    const actions = doc.createElement("div");
    const navigationActions = doc.createElement("div");
    const mountAction = (item: RegisteredSlotContribution, host: HTMLElement) =>
      slots.mountContribution(item, host, `settings-action:${item.pluginId}:${item.id}`, undefined, "root");
    const actionFocus = {focusOnRemoval: () => topCloseBtnEl.focus()};
    const actionLists = [
      slotList<true>(actions, slots, "settings.action", mountAction, actionFocus),
      slotList<true>(navigationActions, slots, "settings.navigation.action", mountAction, actionFocus),
    ];
    modalHeader.append(actions, topCloseBtnEl);

    const tabsBarEl = tabList(doc);
    tabsBarEl.className = "rsi-settings-tabs";
    tabsBarEl.setAttribute("aria-labelledby", headingEl.id);
    const navigation = doc.createElement("div");
    navigation.className = "rsi-settings-navigation";
    navigation.setAttribute("role", "navigation");
    navigation.setAttribute("aria-labelledby", headingEl.id);
    navigation.append(tabsBarEl, navigationActions);
    const revealFocus = () => {
      const focused = doc.activeElement;
      if (focused && navigation.contains(focused)) focused.scrollIntoView({block: "nearest", inline: "nearest"});
    };
    navigation.addEventListener("focusin", revealFocus);
    const rail = window.matchMedia("(min-width: 768px)");
    const artwork = handles["settings.section.icon"];
    const marks = new Map<HTMLButtonElement, SlotOutletController>();
    const selected = {size:16, active:true};
    const normal = {size:16, active:false};
    const syncMarks = createSlotRefresh(() => {
      if (!artwork) return;
      const items = rail.matches ? slots.contributionsFor(artwork.name) : [];
      const matches = (tab: HTMLButtonElement) => items.some(item => item.id === tab.dataset.settingsTab);
      for (const [tab, outlet] of marks) {
        if (tab.parentElement === tabsBarEl && matches(tab)) continue;
        marks.delete(tab);
        outlet.dispose();
        outlet.element.remove();
      }
      if (!items.length) return;
      for (const tab of tabsBarEl.children as HTMLCollectionOf<HTMLButtonElement>) {
        if (!matches(tab)) continue;
        const props = tab.ariaSelected === "true" ? selected : normal;
        const previous = marks.get(tab);
        if (previous) previous.show(true, props);
        else {
          const host = doc.createElement("span");
          host.inert = true;
          host.setAttribute("aria-hidden", "true");
          tab.prepend(host);
          marks.set(tab, artwork.mountOutlet(host, {only:tab.dataset.settingsTab, props}));
        }
      }
    });
    const unsubscribe = slots.subscribe("settings.section.icon", syncMarks);
    function stopMarks() {
      unsubscribe();
      for (const outlet of marks.values()) outlet.dispose();
    }
    const syncNavigation = () => {
      const orientation = rail.matches ? "vertical" : "horizontal";
      if (tabsBarEl.ariaOrientation !== orientation) {
        tabsBarEl.ariaOrientation = orientation;
        syncMarks();
      }
      revealFocus();
    };
    syncNavigation();
    window.addEventListener("resize", syncNavigation);
    const panelEl = doc.createElement("div");
    panelEl.className = "rsi-settings-panel";
    panelEl.setAttribute("role", "tabpanel");
    panelEl.id = "rsi-settings-panel";

    dialogEl.append(headingEl, modalHeader, navigation, panelEl);
    shell.append(dialogEl);
    // The workbench handles Escape after the IME finishes with the key.
    dialogEl.addEventListener("cancel", event => event.preventDefault());
    dialogEl.addEventListener("close", () => {
      if (view?.dialogEl === dialogEl) close();
    }, {once:true});
    return {dialogEl, labels, actions, actionLists, headingText, closeText, topCloseBtnEl, tabsBarEl, panelEl, syncNavigation, syncMarks, stopMarks};
  }

  const rerender = (navigationOnly = false) => {
    if (!view) return;
    const {dialogEl, headingText, closeText, topCloseBtnEl, tabsBarEl, panelEl} = view;
    let priorFocusId = "";
    let priorFocusAction = "";
    let priorFocusTab = "";
    let priorHadFocusInDialog = false;
    let priorSelStart: number | null = null;
    let priorSelEnd: number | null = null;
    if (doc.activeElement && dialogEl.contains(doc.activeElement)) {
      priorHadFocusInDialog = true;
      const active = doc.activeElement as HTMLElement & {
        selectionStart?: number | null;
        selectionEnd?: number | null;
      };
      priorFocusId = active.id || "";
      priorFocusAction = active.dataset?.action || "";
      priorFocusTab = active.dataset?.settingsTab || "";
      if (typeof active.selectionStart === "number") priorSelStart = active.selectionStart;
      if (typeof active.selectionEnd === "number") priorSelEnd = active.selectionEnd;
    }

    const sections = slots.contributionsFor("settings.section");
    if (discovery && (activeTab !== "models" || draft !== discovery.owner)) clearDiscovery();
    const previousTab = activeTab;
    if (typeof previousTab !== "string" && sections !== navSections && !sections.includes(previousTab)) {
      activeTab = sections.find(s => s.pluginId === previousTab.pluginId && s.id === previousTab.id) ?? "general";
    }
    const locale = localeStore.getSnapshot();
    if (navLocale !== locale) {
      headingText.data = t("settings.title");
      closeText.data = t("settings.close");
      if (activeTab === "general" && mountedSection === activeTab) localizeGeneralSettings(panelEl);
    }
    if (sections !== navSections || navLocale !== locale) {
      tabsBarEl.replaceChildren();
      const appendTab = (id: Tab, title: string) => {
        const tabBtn = doc.createElement("button");
        tabBtn.type = "button";
        tabBtn.setAttribute("role", "tab");
        tabBtn.setAttribute("aria-selected", "false");
        tabBtn.setAttribute("aria-controls", panelEl.id);
        tabBtn.tabIndex = -1;
        tabBtn.id = "rsi-settings-tab-" + tabsBarEl.childElementCount;
        tabBtn.dataset.settingsTab = typeof id === "string" ? id : id.id;
        if (typeof id === "string") tabBtn.append(icon(doc, id === "general" ? "settings" : "models"));
        else if (id.id === "agent-presets") tabBtn.append(icon(doc, "presets"));
        else if (id.id === "remote") tabBtn.append(icon(doc, "remote"));
        if (typeof id !== "string" && id.id === "remote") {
          tabBtn.setAttribute("aria-label", title);
          const long = doc.createElement("span");
          long.className = "rsi-settings-full";
          long.textContent = title;
          const compact = doc.createElement("span");
          compact.className = "rsi-settings-short";
          compact.textContent = t("settings.tab.remote");
          tabBtn.append(long, compact);
        } else tabBtn.append(title);
        tabBtn.addEventListener("click", () => {
          if (id === activeTab || tabBtn.parentElement !== view?.tabsBarEl) return;
          activeTab = id;
          localValidationError = null;
          rerender();
        });
        tabsBarEl.appendChild(tabBtn);
      };
      appendTab("general", t("settings.tab.general"));
      appendTab("models", t("settings.tab.models"));
      for (const section of sections) appendTab(section, section.title ?? section.id);
      navSections = sections;
      navLocale = locale;
      navSelected = undefined;
    }
    if (navSelected !== activeTab) {
      const previous = tabsBarEl.querySelector<HTMLButtonElement>('[aria-selected="true"]');
      if (previous) {
        previous.tabIndex = -1;
        previous.setAttribute("aria-selected", "false");
      }
      const index = activeTab === "general" ? 0 : activeTab === "models" ? 1 : 2 + sections.indexOf(activeTab);
      const selected = tabsBarEl.children[index] as HTMLButtonElement;
      selected.tabIndex = 0;
      selected.setAttribute("aria-selected", "true");
      panelEl.setAttribute("aria-labelledby", selected.id);
      navSelected = activeTab;
      view.syncMarks();
    }

    if (mountedSection !== activeTab) {
      const selected = activeTab;
      const dispose = unmountSection;
      unmountSection = undefined;
      mountedSection = selected;
      dispose?.();
      if (panelEl !== view?.panelEl || activeTab !== selected) return;
      const release = mountSection(panelEl, selected);
      if (panelEl !== view?.panelEl || activeTab !== selected) { release(); return; }
      unmountSection = release;
    } else if (activeTab === "models" && !navigationOnly) updateModels?.();

    if (view?.dialogEl === dialogEl && priorHadFocusInDialog) {
      if (dialogEl.contains(doc.activeElement)) return;
      let target: HTMLElement | null = null;
      if (priorFocusTab || typeof previousTab !== "string") {
        target = tabsBarEl.querySelector<HTMLElement>('[aria-selected="true"]') ?? null;
      } else if (priorFocusId) {
        target = dialogEl.querySelector<HTMLElement>(`#${CSS.escape(priorFocusId)}:not([disabled])`);
      }
      if (!target && priorFocusAction) {
        target = dialogEl.querySelector<HTMLElement>(
          `[data-action="${CSS.escape(priorFocusAction)}"]:not([disabled])`,
        );
      }
      if (!target) {
        target = topCloseBtnEl;
      }
      if (target && typeof target.focus === "function") {
        target.focus({ preventScroll: true });
        const maybeInput = target as HTMLInputElement;
        if (
          priorSelStart !== null &&
          priorSelEnd !== null &&
          typeof maybeInput.setSelectionRange === "function"
        ) {
          try {
            maybeInput.setSelectionRange(priorSelStart, priorSelEnd);
          } catch {
            // Some input types (e.g. checkbox) do not support selection ranges.
          }
        }
      }
    }
  };

  return {
    open(tab = "general") {
      const current = view ??= createView();
      unsubscribeSections ??= slots.subscribe("settings.section", () => rerender(true));
      activeTab = tab === "general" || tab === "models" ? tab
        : slots.contributionsFor("settings.section").find(section => section.id === tab) ?? "general";
      localValidationError = null;
      rerender();
      for (const label of current.labels) {
        if (current !== view) return;
        label.show(true);
      }
      for (const show of current.actionLists) {
        if (current !== view) return;
        show(true);
      }
      if (current !== view) return;
      const selected = current.tabsBarEl.querySelector<HTMLButtonElement>('[aria-selected="true"]')!;
      if (current.dialogEl.open) selected.focus();
      else {
        selected.autofocus = true;
        current.dialogEl.showModal();
        launcher.ariaExpanded = "true";
      }
    },
    close,
    handleKeyDown(ev) {
      if (ev.key === "Escape") {
        ev.preventDefault();
        close();
        return;
      }
      if (!view || ev.key !== "Tab" || ev.ctrlKey || ev.metaKey || ev.altKey) return;
      const {dialogEl, actions, topCloseBtnEl} = view;
      const inHeader = doc.activeElement === topCloseBtnEl || actions.contains(doc.activeElement);
      if (ev.shiftKey !== inHeader) return;
      const selector = ':is(button, select, input, textarea, a[href], summary:first-of-type, [tabindex], [contenteditable="true"]):not(:disabled, [tabindex="-1"], [type="hidden"], [inert], [inert] *)';
      const firstControl = () => {
        if (!actions.hidden) {
          for (const control of actions.querySelectorAll<HTMLElement>(selector)) {
            if (control.checkVisibility({visibilityProperty:true})) return control;
          }
        }
        return topCloseBtnEl;
      };
      if (ev.shiftKey && doc.activeElement !== firstControl()) return;
      const controls = dialogEl.querySelectorAll<HTMLElement>(selector);
      for (let i = controls.length - 1; i >= 0; i--) {
        const last = controls[i]!;
        if (!last.checkVisibility({visibilityProperty:true})) continue;
        if (ev.shiftKey || doc.activeElement === last) {
          ev.preventDefault();
          (ev.shiftKey ? last : firstControl()).focus();
        }
        break;
      }
    },
    rerender(tab) { if (!tab || tab === activeTab) rerender(); },
  };
}

function discoveredRow(model: DiscoveredModelWire): ModelRowDraft {
  const context = model.context_window_tokens ?? 128_000;
  const output = model.max_output_tokens ?? 8_192;
  return {
    id: model.id,
    contextText: formatCapacity(context),
    outputText: formatCapacity(output < context ? output : Math.min(4_096, context - 1)),
  };
}

function renderCandidates(
  doc: Document, content: HTMLElement, status: HTMLElement,
  models: DiscoveredModelWire[], choose: (model: DiscoveredModelWire) => void,
) {
  const batch = 12;
  const numbers = new Intl.NumberFormat(localeStore.getSnapshot());
  const list = doc.createElement("div");
  list.className = "rsi-candidate-chips";
  const more = doc.createElement("button");
  more.type = "button";
  more.className = "rsi-btn-ghost";
  more.textContent = t("settings.models.more");
  let matches = models;
  function append() {
    const start = list.childElementCount;
    for (const model of matches.slice(start, start + batch)) {
      const button = doc.createElement("button");
      button.type = "button";
      button.className = "rsi-btn";
      button.dataset.candidateId = model.id;
      button.textContent = model.context_window_tokens
        ? t("settings.models.candidate", {id: model.id, context: numbers.format(model.context_window_tokens)})
        : model.id;
      button.addEventListener("click", () => choose(model));
      list.append(button);
    }
    status.textContent = matches.length
      ? t("settings.models.discovered", {shown: list.childElementCount, count: matches.length})
      : t("settings.models.noMatches");
    more.hidden = list.childElementCount === matches.length;
  }
  more.addEventListener("click", () => {
    const next = list.childElementCount;
    append();
    (list.children[next] as HTMLButtonElement).focus();
  });
  if (models.length > batch) {
    const search = doc.createElement("input");
    search.type = "search";
    search.className = "rsi-input";
    content.append(makeField(doc, "rsi-filter-models", t("settings.models.filter"), search));
    search.addEventListener("input", () => {
      const query = search.value.trim().toLowerCase();
      matches = query ? models.filter(model => model.id.toLowerCase().includes(query)) : models;
      list.replaceChildren();
      append();
    });
  }
  content.append(list, more);
  append();
}
