import { localeStore, setLocale, t, type LocaleCode } from "../kernel/i18n.ts";
import { setThemePreference, themeStore, type ThemePreference } from "../kernel/theme.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import {
  HOST_PLUGIN_PAGE_SIZE,
  PROVIDER_OWNER_BY_KIND,
  buildNewProviderDefinition,
  credentialMapKey,
  formatCapacity,
  modelRouteKey,
  parseCapacity,
  parseModelRouteKey,
  supplementDiscoveredModel,
  type DiscoveredModelWire,
  type LanguageModelLimitsWire,
  type ManagedProviderWire,
  type ProviderKind,
} from "../models/setup-store.ts";

export type SettingsTabId = "models" | "appearance" | "plugins";

interface ModelRowDraft {
  id: string;
  contextText: string;
  outputText: string;
  effortsText: string;
}

interface ProviderEditorDraft {
  editingExistingName: string | null;
  baseDefinition: ManagedProviderWire | null;
  provider: ProviderKind;
  deployment: string;
  endpoint: string;
  slot: string;
  deepseekProtocol: "chat-completions" | "responses";
  compatiblePath: string;
  allowImageInput: boolean;
  openaiImage: boolean;
  rows: ModelRowDraft[];
  setAsDefault: boolean;
}

export interface SettingsDialogController {
  open(tab?: SettingsTabId, autoFocus?: boolean): void;
  close(): void;
  handleKeyDown(event: KeyboardEvent): void;
  rerender(): void;
  readonly isOpen: boolean;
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

function hydrateDraftFromProvider(entry: ManagedProviderWire): ProviderEditorDraft {
  const cfg = entry.config ?? {};
  const deployment = typeof cfg.deployment === "string" ? cfg.deployment : entry.provider;
  const endpoint = typeof cfg.endpoint === "string" ? cfg.endpoint : "";
  const cred = (cfg.credential ?? {}) as Record<string, unknown>;
  const slot = typeof cred.slot === "string" && cred.slot ? cred.slot : "default";
  const rawModels = (cfg.language_models ?? {}) as Record<string, Partial<LanguageModelLimitsWire>>;
  const rawEfforts = (cfg.reasoning_efforts ?? {}) as Record<
    string,
    { supported?: string[]; default?: string | null }
  >;
  const rows: ModelRowDraft[] = Object.entries(rawModels).map(([id, lim]) => ({
    id,
    contextText: formatCapacity(lim?.context_window_tokens ?? null),
    outputText: formatCapacity(lim?.max_output_reserve_tokens ?? null),
    effortsText: Array.isArray(rawEfforts[id]?.supported)
      ? rawEfforts[id]!.supported!.join(",")
      : "",
  }));
  if (rows.length === 0) {
    if (entry.provider === "deepseek") {
      rows.push({
        id: "deepseek-flash",
        contextText: "1M",
        outputText: "384K",
        effortsText: "",
      });
    } else if (entry.provider === "openai") {
      rows.push({
        id: "gpt-5-mini",
        contextText: "400K",
        outputText: "128K",
        effortsText: "",
      });
    } else {
      rows.push({ id: "", contextText: "128K", outputText: "8192", effortsText: "" });
    }
  }
  const isExisting = Boolean(entry.config.language_models && Object.keys(rawModels).length > 0);
  return {
    editingExistingName: isExisting ? deployment : null,
    baseDefinition: isExisting
      ? (JSON.parse(JSON.stringify(entry)) as ManagedProviderWire)
      : null,
    provider: entry.provider,
    deployment,
    endpoint,
    slot,
    deepseekProtocol: cfg.protocol === "chat-completions" ? "chat-completions" : "responses",
    compatiblePath: typeof cfg.path === "string" ? cfg.path : "/v1/chat/completions",
    allowImageInput: Boolean(cfg.allow_image_input ?? false),
    openaiImage: Boolean(cfg.image ?? false),
    rows,
    setAsDefault: !isExisting,
  };
}

export function createSettingsDialogController(
  doc: Document,
  backdropEl: HTMLElement,
  controller: WorkbenchController,
  onAfterClose?: () => void,
): SettingsDialogController {
  let openState = false;
  let activeTab: SettingsTabId = "models";
  function refreshTab(tab: SettingsTabId) {
    if (tab === "models") void controller.setup.refreshProviderSettings();
    if (tab === "plugins") {
      void controller.setup.readHostPlugins();
      void controller.loadProfileCatalog();
      void controller.refreshWorkspacePlugins();
    }
  }
  let editorOpen = false;
  let editorAutoOpenedOnce = false;
  let draft: ProviderEditorDraft | null = null;
  let transientSecretDraft = "";
  let pendingDeleteDeployment: string | null = null;
  let localValidationError: string | null = null;
  let dialogEl: HTMLElement | null = null;
  let headingEl: HTMLElement | null = null;
  let topCloseBtnEl: HTMLButtonElement | null = null;
  let tabsBarEl: HTMLElement | null = null;
  let panelEl: HTMLElement | null = null;

  const close = () => {
    if (!openState) return;
    openState = false;
    transientSecretDraft = "";
    pendingDeleteDeployment = null;
    localValidationError = null;
    dialogEl = null;
    headingEl = null;
    topCloseBtnEl = null;
    tabsBarEl = null;
    panelEl = null;
    backdropEl.hidden = true;
    backdropEl.replaceChildren();
    onAfterClose?.();
  };

  const ensureDefaultDraft = () => {
    if (draft) return draft;
    const existing = controller.setup.store.getSnapshot().providersSnapshot?.deployments ?? [];
    const base = buildNewProviderDefinition("deepseek", undefined, existing);
    draft = hydrateDraftFromProvider(base);
    return draft;
  };

  const buildValidatedDefinition = (
    d: ProviderEditorDraft,
  ): { definition: ManagedProviderWire; firstModelId: string } | { error: string } => {
    const deployment = d.deployment.trim();
    if (!/^[A-Za-z0-9._-]{1,128}$/.test(deployment)) {
      return { error: "Deployment name must be 1..=128 ASCII letters, digits, '.', '_', or '-'." };
    }
    const endpoint = d.endpoint.trim();
    try {
      const parsed = new URL(endpoint);
      if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
        return { error: "Endpoint URL must start with http:// or https://." };
      }
    } catch {
      return { error: "Enter a valid HTTP or HTTPS endpoint URL." };
    }
    const slot = d.slot.trim() || "default";
    const languageModels: Record<string, LanguageModelLimitsWire> = {};
    const reasoningEfforts: Record<string, { supported: string[]; default: string | null }> = {};
    let firstModelId = "";
    const seenIds = new Set<string>();

    const baseCfg =
      d.baseDefinition && d.baseDefinition.provider === d.provider
        ? (JSON.parse(JSON.stringify(d.baseDefinition.config ?? {})) as Record<string, unknown>)
        : null;
    const baseModels = ((baseCfg?.language_models ?? {}) as Record<
      string,
      Partial<LanguageModelLimitsWire>
    >);
    const baseEfforts = ((baseCfg?.reasoning_efforts ?? {}) as Record<
      string,
      { supported?: string[]; default?: string | null }
    >);

    for (const row of d.rows) {
      const id = row.id.trim();
      if (!id) continue;
      if (!/^[A-Za-z0-9._:/-]{1,128}$/.test(id)) {
        return { error: `Invalid model ID "${id}".` };
      }
      if (seenIds.has(id)) {
        return { error: `Duplicate model ID "${id}".` };
      }
      seenIds.add(id);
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
          error: `Model "${id}" requires a valid context window (e.g. 128K or 1M).`,
        };
      }
      if (typeof out !== "number" || !Number.isInteger(out) || out < 1 || out >= ctx) {
        return {
          error: `Model "${id}" max output tokens must be a positive integer smaller than context (${formatCapacity(ctx)}).`,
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

      const effTrim = row.effortsText.trim();
      if (effTrim) {
        const parts = effTrim
          .split(",")
          .map(p => p.trim())
          .filter(Boolean);
        const unique = Array.from(new Set(parts));
        if (unique.length !== parts.length || unique.length > 16) {
          return { error: `Model "${id}" reasoning efforts must be 1..=16 unique IDs.` };
        }
        const prevEff = baseEfforts[id];
        let resolvedDefault: string | null;
        if (prevEff && Object.prototype.hasOwnProperty.call(prevEff, "default")) {
          if (prevEff.default === null) {
            resolvedDefault = null;
          } else if (typeof prevEff.default === "string" && unique.includes(prevEff.default)) {
            resolvedDefault = prevEff.default;
          } else {
            resolvedDefault = unique.includes("off") ? "off" : (unique[0] ?? null);
          }
        } else {
          resolvedDefault = unique.includes("off") ? "off" : (unique[0] ?? null);
        }
        reasoningEfforts[id] = {
          supported: unique,
          default: resolvedDefault,
        };
      }
    }

    if (!firstModelId) {
      return { error: "Add at least one model ID before saving the provider." };
    }

    const config: Record<string, unknown> = baseCfg ? { ...baseCfg } : {};
    config.deployment = deployment;
    config.endpoint = endpoint;
    config.credential = {
      owner: PROVIDER_OWNER_BY_KIND[d.provider],
      slot,
    };
    config.language_models = languageModels;
    if (Object.keys(reasoningEfforts).length > 0) {
      config.reasoning_efforts = reasoningEfforts;
    } else {
      delete config.reasoning_efforts;
    }
    if (d.provider === "deepseek") {
      config.protocol = d.deepseekProtocol;
    } else if (d.provider === "openai") {
      config.language = true;
      config.image = d.openaiImage;
    } else {
      config.path = d.compatiblePath.trim() || "/v1/chat/completions";
      config.allow_image_input = d.allowImageInput;
    }

    return {
      definition: { provider: d.provider, config },
      firstModelId,
    };
  };

  const renderModelsTab = (panel: HTMLElement) => {
    const setupSnap = controller.setup.store.getSnapshot();
    const deployments = setupSnap.providersSnapshot?.deployments ?? [];

    if (!editorAutoOpenedOnce && setupSnap.providersSnapshot && setupSnap.allowed && deployments.length === 0) {
      editorOpen = true;
      editorAutoOpenedOnce = true;
      ensureDefaultDraft();
    }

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
        `Applying provider routes (desired rev ${setupSnap.providersSnapshot.desired_revision}, applied rev ${setupSnap.providersSnapshot.applied_revision})…`;
      panel.appendChild(convBanner);
    }

    if (localValidationError || setupSnap.lastDiagnostic) {
      const diag = doc.createElement("div");
      diag.className = "rsi-receipt is-failed";
      diag.setAttribute("role", "alert");
      diag.textContent = localValidationError ?? setupSnap.lastDiagnostic ?? "";
      panel.appendChild(diag);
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
        const key = modelRouteKey(m);
        const opt = doc.createElement("option");
        opt.value = key;
        opt.textContent = key;
        opt.selected = key === currentDefaultKey;
        routeSelect.appendChild(opt);
      }

      const activeDesc = currentDefaultKey
        ? setupSnap.descriptionsByRoute[currentDefaultKey]
        : undefined;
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
        const parsed = parseModelRouteKey(routeSelect.value);
        void controller.setup.setDefaultConversationModel(parsed, null);
      });
      effortSelect.addEventListener("change", () => {
        if (!setupSnap.defaultModel) return;
        void controller.setup.setDefaultConversationModel(
          setupSnap.defaultModel,
          effortSelect.value || null,
        );
      });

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
    });
    headerBtns.appendChild(refreshBtn);

    if (setupSnap.allowed) {
      const addBtn = doc.createElement("button");
      addBtn.type = "button";
      addBtn.className = "rsi-btn rsi-btn-primary";
      addBtn.dataset.action = "add-provider";
      addBtn.textContent = `+ ${t("settings.models.addProvider")}`;
      addBtn.disabled = Boolean(setupSnap.busyOperation);
      addBtn.addEventListener("click", () => {
        localValidationError = null;
        const base = buildNewProviderDefinition("deepseek", undefined, deployments);
        draft = hydrateDraftFromProvider(base);
        editorOpen = true;
        rerender();
      });
      headerBtns.appendChild(addBtn);
    }
    headerRow.append(provTitle, headerBtns);
    panel.appendChild(headerRow);

    for (const entry of deployments) {
      const depName = String(entry.config?.deployment ?? entry.provider);
      const credObj = (entry.config?.credential ?? {}) as Record<string, unknown>;
      const slot = typeof credObj.slot === "string" && credObj.slot ? credObj.slot : "default";
      const credStatus = setupSnap.credentialByKey[credentialMapKey(entry.provider, slot)];
      const modelsMap = (entry.config?.language_models ?? {}) as Record<string, unknown>;
      const modelNames = Object.keys(modelsMap);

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
      const avail = credStatus?.availability;
      keyPill.className = avail?.kind === "configured" ? "rsi-pill is-ok" : "rsi-pill is-warn";
      keyPill.textContent =
        avail?.kind === "configured"
          ? avail.source.kind === "environment"
            ? `Key: ${avail.source.variable}`
            : t("settings.models.keyConfigured")
          : t("settings.models.keyMissing");

      meta.append(nameEl, famBadge, keyPill);

      const actions = doc.createElement("div");
      actions.className = "rsi-inline-row";
      if (setupSnap.allowed) {
        const editBtn = doc.createElement("button");
        editBtn.type = "button";
        editBtn.className = "rsi-btn";
        editBtn.dataset.action = `edit-provider-${depName}`;
        editBtn.textContent = t("settings.models.edit");
        editBtn.addEventListener("click", () => {
          localValidationError = null;
          draft = hydrateDraftFromProvider(entry);
          draft.editingExistingName = depName;
          editorOpen = true;
          rerender();
        });
        actions.appendChild(editBtn);

        if (pendingDeleteDeployment === depName) {
          const confirmBtn = doc.createElement("button");
          confirmBtn.type = "button";
          confirmBtn.className = "rsi-btn rsi-btn-danger";
          confirmBtn.dataset.action = `confirm-remove-${depName}`;
          confirmBtn.textContent = t("settings.models.confirmRemove");
          confirmBtn.addEventListener("click", () => {
            pendingDeleteDeployment = null;
            void controller.setup.removeProviderDeployment(depName);
          });
          actions.appendChild(confirmBtn);
        } else {
          const delBtn = doc.createElement("button");
          delBtn.type = "button";
          delBtn.className = "rsi-btn-ghost";
          delBtn.dataset.action = `remove-provider-${depName}`;
          delBtn.textContent = t("settings.models.remove");
          delBtn.addEventListener("click", () => {
            pendingDeleteDeployment = depName;
            rerender();
          });
          actions.appendChild(delBtn);
        }
      }
      rowTop.append(meta, actions);

      const subText = doc.createElement("div");
      subText.className = "rsi-muted-note";
      subText.textContent = `${String(entry.config?.endpoint ?? "")} · ${modelNames.join(", ") || "0 models"}`;
      card.append(rowTop, subText);
      panel.appendChild(card);
    }

    // Provider Editor Card (Add or Edit)
    if (editorOpen && setupSnap.allowed) {
      const d = ensureDefaultDraft();
      const editorCard = doc.createElement("div");
      editorCard.className = "rsi-card";
      editorCard.dataset.section = "provider-editor";

      const editorTop = doc.createElement("div");
      editorTop.className = "rsi-card-header";
      const edHeading = doc.createElement("strong");
      edHeading.textContent = d.editingExistingName
        ? `${t("settings.models.edit")}: ${d.editingExistingName}`
        : t("settings.models.addProvider");
      const cancelEdBtn = doc.createElement("button");
      cancelEdBtn.type = "button";
      cancelEdBtn.className = "rsi-btn-ghost";
      cancelEdBtn.textContent = t("settings.cancel");
      cancelEdBtn.addEventListener("click", () => {
        editorOpen = false;
        localValidationError = null;
        rerender();
      });
      editorTop.append(edHeading, cancelEdBtn);
      editorCard.appendChild(editorTop);

      // Family + Deployment name
      const kindSelect = doc.createElement("select");
      kindSelect.className = "rsi-select";
      kindSelect.setAttribute("aria-label", "Provider Family");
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
      kindSelect.addEventListener("change", () => {
        const nextKind = kindSelect.value as ProviderKind;
        const fresh = buildNewProviderDefinition(nextKind, undefined, deployments);
        transientSecretDraft = "";
        draft = hydrateDraftFromProvider(fresh);
        void controller.setup.checkCredentialStatus(draft.provider, draft.slot);
        rerender();
      });

      const depInput = doc.createElement("input");
      depInput.type = "text";
      depInput.className = "rsi-input";
      depInput.value = d.deployment;
      depInput.setAttribute("aria-label", "Deployment Name");
      depInput.addEventListener("input", () => {
        d.deployment = depInput.value;
      });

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
      epInput.setAttribute("aria-label", "API Endpoint");
      epInput.addEventListener("input", () => {
        d.endpoint = epInput.value;
      });

      const secondGrid = doc.createElement("div");
      secondGrid.className = "rsi-grid-2";
      secondGrid.appendChild(
        makeField(doc, "rsi-prov-endpoint", t("settings.models.endpoint"), epInput),
      );

      if (d.provider === "deepseek") {
        const protoSelect = doc.createElement("select");
        protoSelect.className = "rsi-select";
        protoSelect.setAttribute("aria-label", "DeepSeek Wire Protocol");
        for (const [val, label] of [
          ["responses", "Stateless Responses (/responses)"],
          ["chat-completions", "Chat Completions (/chat/completions)"],
        ] as const) {
          const opt = doc.createElement("option");
          opt.value = val;
          opt.textContent = label;
          opt.selected = d.deepseekProtocol === val;
          protoSelect.appendChild(opt);
        }
        protoSelect.addEventListener("change", () => {
          d.deepseekProtocol = protoSelect.value as "chat-completions" | "responses";
        });
        secondGrid.appendChild(
          makeField(doc, "rsi-prov-protocol", t("settings.models.protocol"), protoSelect),
        );
      } else if (d.provider === "openai-compatible") {
        const pathInput = doc.createElement("input");
        pathInput.type = "text";
        pathInput.className = "rsi-input";
        pathInput.value = d.compatiblePath;
        pathInput.setAttribute("aria-label", "Completions Path");
        pathInput.addEventListener("input", () => {
          d.compatiblePath = pathInput.value;
        });
        secondGrid.appendChild(
          makeField(doc, "rsi-prov-path", t("settings.models.path"), pathInput),
        );
      } else {
        const slotInput = doc.createElement("input");
        slotInput.type = "text";
        slotInput.className = "rsi-input";
        slotInput.value = d.slot;
        slotInput.setAttribute("aria-label", "Credential Slot");
        slotInput.addEventListener("input", () => {
          d.slot = slotInput.value;
        });
        secondGrid.appendChild(
          makeField(doc, "rsi-prov-slot", t("settings.models.slot"), slotInput),
        );
      }
      editorCard.appendChild(secondGrid);

      // Independent Credential Box (masked input, immediate wipe on submit!)
      const credKey = credentialMapKey(d.provider, d.slot || "default");
      const credStatus = setupSnap.credentialByKey[credKey];
      const credReadOnly = credStatus ? !credStatus.editable : false;

      const secretWrap = doc.createElement("div");
      secretWrap.className = "rsi-field";
      const secretLbl = doc.createElement("label");
      secretLbl.htmlFor = "rsi-prov-secret";
      const statusSuffix =
        credStatus?.availability.kind === "configured"
          ? credStatus.availability.source.kind === "environment"
            ? ` (${credStatus.availability.source.variable})`
            : ` (${t("settings.models.keyConfigured")})`
          : ` (${t("settings.models.keyMissing")})`;
      secretLbl.textContent = `${t("settings.models.apiKey")}${statusSuffix}`;

      const secretRow = doc.createElement("div");
      secretRow.className = "rsi-inline-row";
      const secretInput = doc.createElement("input");
      secretInput.id = "rsi-prov-secret";
      secretInput.type = "password";
      secretInput.autocomplete = "off";
      secretInput.spellcheck = false;
      secretInput.className = "rsi-input";
      secretInput.value = transientSecretDraft;
      secretInput.placeholder = credReadOnly
        ? "Read-only credential store"
        : "sk-… (never echoed or retained)";
      secretInput.disabled = credReadOnly || Boolean(setupSnap.busyOperation);
      secretInput.setAttribute("aria-label", "API Key");
      secretInput.addEventListener("input", () => {
        transientSecretDraft = secretInput.value;
      });

      const saveKeyBtn = doc.createElement("button");
      saveKeyBtn.type = "button";
      saveKeyBtn.className = "rsi-btn";
      saveKeyBtn.dataset.action = "save-credential";
      saveKeyBtn.textContent = t("settings.models.saveKey");
      saveKeyBtn.disabled = credReadOnly || Boolean(setupSnap.busyOperation);
      saveKeyBtn.addEventListener("click", () => {
        const captured = secretInput.value;
        secretInput.value = "";
        transientSecretDraft = "";
        localValidationError = null;
        void controller.setup.saveCredential(d.provider, d.slot || "default", captured);
      });

      const discoverBtn = doc.createElement("button");
      discoverBtn.type = "button";
      discoverBtn.className = "rsi-btn";
      discoverBtn.dataset.action = "discover-models";
      discoverBtn.textContent = t("settings.models.discover");
      discoverBtn.disabled = Boolean(setupSnap.busyOperation);
      discoverBtn.addEventListener("click", () => {
        const transient = secretInput.value;
        secretInput.value = "";
        transientSecretDraft = "";
        localValidationError = null;
        void controller.setup.discoverModels(
          {
            provider: d.provider,
            endpoint: d.endpoint,
            slot: d.slot || "default",
          },
          transient || undefined,
        );
      });

      secretRow.append(secretInput, saveKeyBtn, discoverBtn);
      if (credStatus?.availability.kind === "configured" && credStatus.editable) {
        const unsetBtn = doc.createElement("button");
        unsetBtn.type = "button";
        unsetBtn.className = "rsi-btn-ghost";
        unsetBtn.dataset.action = "unset-credential";
        unsetBtn.textContent = t("settings.models.clearKey");
        unsetBtn.disabled = Boolean(setupSnap.busyOperation);
        unsetBtn.addEventListener("click", () => {
          secretInput.value = "";
          transientSecretDraft = "";
          void controller.setup.unsetCredential(d.provider, d.slot || "default");
        });
        secretRow.appendChild(unsetBtn);
      }
      secretWrap.append(secretLbl, secretRow);
      editorCard.appendChild(secretWrap);

      // Discovered model candidate chips (one click adds/fills model row!)
      if (
        setupSnap.discoveredModels.length > 0 &&
        setupSnap.discoveryRequest?.provider === d.provider
      ) {
        const candWrap = doc.createElement("div");
        candWrap.className = "rsi-field";
        const candLbl = doc.createElement("label");
        candLbl.textContent = `${t("settings.models.discovered")} (${setupSnap.discoveredModels.length})`;
        const chipBox = doc.createElement("div");
        chipBox.className = "rsi-candidate-chips";
        for (const cand of setupSnap.discoveredModels.slice(0, 24)) {
          const btn = doc.createElement("button");
          btn.type = "button";
          btn.className = "rsi-btn";
          btn.dataset.candidateId = cand.id;
          const ctxNum = cand.context_window_tokens;
          const humanCap =
            typeof ctxNum === "number" && ctxNum > 0
              ? ctxNum % (1024 * 1024) === 0
                ? `${ctxNum / (1024 * 1024)}M`
                : formatCapacity(ctxNum)
              : "";
          const capLabel = humanCap ? ` · ${humanCap}` : "";
          btn.textContent = `+ ${cand.id}${capLabel}`;
          btn.addEventListener("click", () => {
            addOrUpdateDraftModelRow(d, cand);
            rerender();
          });
          chipBox.appendChild(btn);
        }
        candWrap.append(candLbl, chipBox);
        editorCard.appendChild(candWrap);
      }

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
        d.rows.push({ id: "", contextText: "128K", outputText: "8192", effortsText: "" });
        rerender();
      });
      rowsHeading.append(rowsLbl, addRowBtn);
      editorCard.appendChild(rowsHeading);

      d.rows.forEach((row, idx) => {
        const rowGrid = doc.createElement("div");
        rowGrid.className = "rsi-grid-3";

        const idInput = doc.createElement("input");
        idInput.type = "text";
        idInput.className = "rsi-input";
        idInput.placeholder = "Model ID (e.g. deepseek-chat)";
        idInput.value = row.id;
        idInput.setAttribute("aria-label", `Model ID ${idx + 1}`);
        idInput.addEventListener("input", () => {
          row.id = idInput.value;
          const auto = supplementDiscoveredModel(
            { provider: d.provider, endpoint: d.endpoint, slot: d.slot || "default" },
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
        });

        const ctxInput = doc.createElement("input");
        ctxInput.type = "text";
        ctxInput.className = "rsi-input";
        ctxInput.placeholder = "Context (128K)";
        ctxInput.value = row.contextText;
        ctxInput.setAttribute("aria-label", `Context Window ${idx + 1}`);
        ctxInput.addEventListener("input", () => {
          row.contextText = ctxInput.value;
        });

        const outWrap = doc.createElement("div");
        outWrap.className = "rsi-inline-row";
        const outInput = doc.createElement("input");
        outInput.id = `rsi-model-out-${idx}`;
        outInput.type = "text";
        outInput.className = "rsi-input";
        outInput.placeholder = "Max out (8192)";
        outInput.value = row.outputText;
        outInput.setAttribute("aria-label", `Max Output ${idx + 1}`);
        outInput.addEventListener("input", () => {
          row.outputText = outInput.value;
        });
        outWrap.appendChild(outInput);

        if (d.rows.length > 1) {
          const rmRowBtn = doc.createElement("button");
          rmRowBtn.type = "button";
          rmRowBtn.className = "rsi-btn-ghost";
          rmRowBtn.dataset.action = `remove-model-row-${idx}`;
          rmRowBtn.textContent = "✕";
          rmRowBtn.setAttribute("aria-label", `Remove model row ${idx + 1}`);
          rmRowBtn.addEventListener("click", () => {
            d.rows.splice(idx, 1);
            rerender();
          });
          outWrap.appendChild(rmRowBtn);
        }

        const outFieldWrap = doc.createElement("div");
        outFieldWrap.className = "rsi-field";
        const outLbl = doc.createElement("label");
        outLbl.htmlFor = `rsi-model-out-${idx}`;
        outLbl.textContent = idx === 0 ? "Max Output" : "";
        outFieldWrap.append(outLbl, outWrap);

        rowGrid.append(
          makeField(doc, `rsi-model-id-${idx}`, idx === 0 ? "Model ID" : "", idInput),
          makeField(doc, `rsi-model-ctx-${idx}`, idx === 0 ? "Context" : "", ctxInput),
          outFieldWrap,
        );
        editorCard.appendChild(rowGrid);
      });

      const defaultToggleLabel = doc.createElement("label");
      defaultToggleLabel.className = "rsi-leaf-toggle";
      const defaultCb = doc.createElement("input");
      defaultCb.type = "checkbox";
      defaultCb.checked = d.setAsDefault;
      defaultCb.addEventListener("change", () => {
        d.setAsDefault = defaultCb.checked;
      });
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
        // If user also typed an unsaved key into secretInput, save it independently first?
        // Per contract: credential writes and provider replacement have independent receipts!
        // Wipe any residual secret text if user forgot to click Save Key, or save key first if non-empty.
        void (async () => {
          localValidationError = null;
          const built = buildValidatedDefinition(d);
          if ("error" in built) {
            localValidationError = built.error;
            rerender();
            return;
          }
          const typedKey = secretInput.value;
          secretInput.value = "";
          transientSecretDraft = "";
          if (typedKey.trim()) {
            const keySaved = await controller.setup.saveCredential(
              d.provider,
              d.slot || "default",
              typedKey,
            );
            if (!keySaved) return;
          }
          const deploymentName = String(built.definition.config.deployment);
          const ok = await controller.setup.saveProviderDeployment(built.definition, {
            previousDeploymentName: d.editingExistingName,
            setDefaultModel: d.setAsDefault
              ? { deployment: deploymentName, model: built.firstModelId }
              : null,
            defaultEffort: null,
          });
          if (ok) {
            // If an active Session exists, also select this model on the Session if none was usable!
            const wbSnap = controller.store.getSnapshot();
            if (d.setAsDefault && wbSnap.activeSessionId) {
              await controller.selectSessionModel({
                model: { deployment: deploymentName, model: built.firstModelId },
                reasoning_effort: null,
              });
            }
            editorOpen = false;
            draft = null;
            rerender();
          }
        })();
      });
      saveRow.appendChild(saveProviderBtn);
      editorCard.appendChild(saveRow);

      panel.appendChild(editorCard);
    }

    // Independent operation receipts
    if (setupSnap.receipts.length > 0) {
      const recBox = doc.createElement("div");
      recBox.className = "rsi-receipt-list";
      for (const rec of [...setupSnap.receipts].reverse().slice(0, 3)) {
        const item = doc.createElement("div");
        item.className = `rsi-receipt is-${rec.outcome}`;
        item.textContent = `[${rec.operation}] ${rec.message}`;
        recBox.appendChild(item);
      }
      panel.appendChild(recBox);
    }
  };

  const renderAppearanceTab = (panel: HTMLElement) => {
    const langSelect = doc.createElement("select");
    langSelect.className = "rsi-select";
    for (const code of ["en", "zh-CN"] as LocaleCode[]) {
      const opt = doc.createElement("option");
      opt.value = code;
      opt.textContent = code === "zh-CN" ? "简体中文 (zh-CN)" : "English (en)";
      opt.selected = localeStore.getSnapshot() === code;
      langSelect.appendChild(opt);
    }
    langSelect.addEventListener("change", () => {
      setLocale(langSelect.value as LocaleCode);
      rerender();
    });

    const themeSelect = doc.createElement("select");
    themeSelect.className = "rsi-select";
    for (const pref of ["system", "light", "dark"] as ThemePreference[]) {
      const opt = doc.createElement("option");
      opt.value = pref;
      opt.textContent = t(`settings.theme.${pref}`);
      opt.selected = themeStore.getSnapshot().preference === pref;
      themeSelect.appendChild(opt);
    }
    themeSelect.addEventListener("change", () => {
      setThemePreference(themeSelect.value as ThemePreference);
    });

    panel.append(
      makeField(doc, "rsi-setting-lang", t("settings.language"), langSelect),
      makeField(doc, "rsi-setting-theme", t("settings.theme"), themeSelect),
    );
  };

  const renderPluginsTab = (panel: HTMLElement) => {
    const wbSnap = controller.store.getSnapshot();
    const setupSnap = controller.setup.store.getSnapshot();

    const wsCard = doc.createElement("div");
    wsCard.className = "rsi-card";
    wsCard.dataset.section = "workspace-plugins";
    const wsHeader = doc.createElement("div");
    wsHeader.className = "rsi-card-header";
    const wsHeading = doc.createElement("strong");
    wsHeading.textContent = t("settings.plugins.workspaceHeading");
    const rescanBtn = doc.createElement("button");
    rescanBtn.type = "button";
    rescanBtn.className = "rsi-btn";
    rescanBtn.dataset.action = "rescan-workspace-plugins";
    rescanBtn.textContent = t("settings.plugins.rescan");
    rescanBtn.addEventListener("click", () => {
      void controller.refreshWorkspacePlugins();
    });
    wsHeader.append(wsHeading, rescanBtn);
    wsCard.appendChild(wsHeader);

    if (!wbSnap.workspacePluginsSupported) {
      const note = doc.createElement("p");
      note.className = "rsi-muted-note";
      note.textContent = t("settings.plugins.unsupportedLocation");
      wsCard.appendChild(note);
    } else if (wbSnap.workspacePlugins.length === 0) {
      const empty = doc.createElement("p");
      empty.className = "rsi-muted-note";
      empty.textContent = t("settings.plugins.empty");
      wsCard.appendChild(empty);
    } else {
      for (const wp of wbSnap.workspacePlugins) {
        const row = doc.createElement("div");
        row.className = "rsi-card-header";
        row.dataset.workspacePluginId = wp.plugin_id;

        const meta = doc.createElement("div");
        meta.className = "rsi-composer-group";
        const nameEl = doc.createElement("strong");
        nameEl.textContent = `${wp.title} (${wp.plugin_id})`;
        const kindBadge = doc.createElement("span");
        kindBadge.className = "rsi-surface-badge";
        kindBadge.textContent = wp.kind;
        const statusPill = doc.createElement("span");
        statusPill.className = wp.approval_state === "approved" ? "rsi-pill is-ok" : "rsi-pill";
        statusPill.textContent = wp.approval_state;
        meta.append(nameEl, kindBadge, statusPill);
        if (wp.content_sha256) {
          const shaBadge = doc.createElement("span");
          shaBadge.className = "rsi-surface-badge";
          shaBadge.textContent = `sha256:${wp.content_sha256.slice(0, 12)}`;
          shaBadge.title = wp.content_sha256;
          meta.appendChild(shaBadge);
        }
        if (wp.declared_capabilities && wp.declared_capabilities.length > 0) {
          const capBadge = doc.createElement("span");
          capBadge.className = "rsi-surface-badge";
          capBadge.textContent = wp.declared_capabilities.join(", ");
          meta.appendChild(capBadge);
        }

        const actions = doc.createElement("div");
        actions.className = "rsi-composer-group";
        if (setupSnap.allowed && wp.content_sha256 && wp.approval_state !== "invalid") {
          const sha = wp.content_sha256;
          if (wp.approval_state === "approval_required") {
            const approveBtn = doc.createElement("button");
            approveBtn.type = "button";
            approveBtn.className = "rsi-btn rsi-btn-primary";
            approveBtn.dataset.action = `approve-workspace-plugin-${wp.plugin_id}`;
            approveBtn.textContent = t("settings.plugins.approve");
            approveBtn.addEventListener("click", () => {
              void controller.setWorkspacePluginApproval(wp.plugin_id, sha, true);
            });
            actions.appendChild(approveBtn);
          } else if (wp.approval_state === "approved") {
            const disableBtn = doc.createElement("button");
            disableBtn.type = "button";
            disableBtn.className = "rsi-btn";
            disableBtn.dataset.action = `disable-workspace-plugin-${wp.plugin_id}`;
            disableBtn.textContent = t("settings.plugins.disable");
            disableBtn.addEventListener("click", () => {
              void controller.setWorkspacePluginApproval(wp.plugin_id, sha, false);
            });
            actions.appendChild(disableBtn);
          } else if (wp.approval_state === "disabled") {
            const enableBtn = doc.createElement("button");
            enableBtn.type = "button";
            enableBtn.className = "rsi-btn rsi-btn-primary";
            enableBtn.dataset.action = `enable-workspace-plugin-${wp.plugin_id}`;
            enableBtn.textContent = t("settings.plugins.enable");
            enableBtn.addEventListener("click", () => {
              void controller.setWorkspacePluginApproval(wp.plugin_id, sha, true);
            });
            actions.appendChild(enableBtn);
          }
        }
        if (
          setupSnap.allowed &&
          (wp.approval_state === "disabled" || wp.approval_state === "invalid")
        ) {
          const forgetBtn = doc.createElement("button");
          forgetBtn.type = "button";
          forgetBtn.className = "rsi-btn-ghost";
          forgetBtn.dataset.action = `forget-workspace-plugin-${wp.plugin_id}`;
          forgetBtn.textContent = t("settings.plugins.forget");
          forgetBtn.addEventListener("click", () => {
            void controller.forgetWorkspacePlugin(wp.plugin_id);
          });
          actions.appendChild(forgetBtn);
        }

        row.append(meta, actions);
        wsCard.appendChild(row);
        if (wp.diagnostic) {
          const diag = doc.createElement("div");
          diag.className = "rsi-muted-note";
          diag.textContent = wp.diagnostic;
          wsCard.appendChild(diag);
        }
      }
    }
    panel.appendChild(wsCard);

    const leafCheckboxes = new Map<string, HTMLInputElement>();
    if (wbSnap.writableProfiles.length === 0 || !wbSnap.selectedProfile) {
      const note = doc.createElement("p");
      note.className = "rsi-muted-note";
      note.textContent = t("settings.noProfile");
      panel.appendChild(note);
    } else {
      const profileSelect = doc.createElement("select");
      profileSelect.className = "rsi-select";
      for (const prof of wbSnap.writableProfiles) {
        const opt = doc.createElement("option");
        opt.value = prof;
        opt.textContent = prof;
        opt.selected = prof === wbSnap.selectedProfile;
        profileSelect.appendChild(opt);
      }
      profileSelect.addEventListener("change", () => {
        void controller.loadProfileCatalog(profileSelect.value);
      });
      panel.appendChild(makeField(doc, "rsi-setting-profile", t("settings.profile"), profileSelect));

      for (const leaf of wbSnap.profileLeaves) {
        const row = doc.createElement("label");
        row.className = "rsi-leaf-toggle";
        const cb = doc.createElement("input");
        cb.type = "checkbox";
        cb.checked = leaf.enabled;
        cb.disabled = leaf.enabled ? !leaf.canDisable : !leaf.canEnable;
        leafCheckboxes.set(leaf.leaf, cb);
        const span = doc.createElement("span");
        span.textContent = `${t("settings.leafEnable", { leaf: leaf.leaf })} (${leaf.plugin})`;
        row.append(cb, span);
        panel.appendChild(row);
      }

      if (leafCheckboxes.size > 0) {
        const applyRow = doc.createElement("div");
        applyRow.className = "rsi-modal-actions";
        const saveLeavesBtn = doc.createElement("button");
        saveLeavesBtn.type = "button";
        saveLeavesBtn.className = "rsi-btn rsi-btn-primary";
        saveLeavesBtn.dataset.action = "apply-profile-leaves";
        saveLeavesBtn.textContent = t("settings.save");
        saveLeavesBtn.addEventListener("click", () => {
          const desired: Record<string, boolean> = {};
          for (const [leaf, cb] of leafCheckboxes) {
            desired[leaf] = cb.checked;
          }
          void controller.applyProfileLeafToggles(desired);
        });
        applyRow.appendChild(saveLeavesBtn);
        panel.appendChild(applyRow);
      }
    }

    const page = setupSnap.hostPluginPage;
    if (page && page.total > 0) {
      const card = doc.createElement("div");
      card.className = "rsi-card";
      card.dataset.section = "host-plugins";
      card.dataset.offset = String(page.offset);
      const heading = doc.createElement("strong");
      heading.textContent = `${t("settings.plugins.hostInventory")} (${page.total})`;
      card.appendChild(heading);

      for (const row of page.plugins) {
        const line = doc.createElement("div");
        line.className = "rsi-card-header";
        const label = doc.createElement("span");
        const plugin = row.desired_plugin ?? row.observed?.plugin;
        label.textContent = plugin && plugin !== row.instance ? `${row.instance} (${plugin})` : row.instance;
        const statePill = doc.createElement("span");
        const state = row.observed?.state ?? (row.enabled ? "unobserved" : "disabled");
        statePill.className = state === "active" ? "rsi-pill is-ok" : "rsi-pill";
        statePill.textContent = t(`plugin.state.${state}`);
        line.append(label, statePill);
        card.appendChild(line);
      }
      const pagination = doc.createElement("div");
      pagination.className = "rsi-modal-actions";
      const turnPage = (label: string, offset: number) => {
        const button = doc.createElement("button");
        button.type = "button";
        button.className = "rsi-btn-ghost";
        button.textContent = t(label);
        button.addEventListener("click", () => void controller.setup.readHostPlugins(offset));
        pagination.append(button);
      };
      if (page.offset) turnPage("page.previous", Math.max(0, page.offset - HOST_PLUGIN_PAGE_SIZE));
      if (page.next_offset !== null) turnPage("page.next", page.next_offset);
      if (pagination.childElementCount) card.append(pagination);
      wsCard.after(card);
    }
  };

  const rerender = (autoFocus = false) => {
    if (!openState) return;
    backdropEl.hidden = false;

    // R14: Preserve the live dialog shell, Tab trap, and active control focus/selection
    // across async background refreshes instead of tearing down the modal DOM.
    let priorFocusId = "";
    let priorFocusAction = "";
    let priorFocusTab = "";
    let priorHadFocusInDialog = false;
    let priorSelStart: number | null = null;
    let priorSelEnd: number | null = null;
    if (dialogEl && doc.activeElement && typeof dialogEl.contains === "function" && dialogEl.contains(doc.activeElement)) {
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

    if (!dialogEl || !headingEl || !topCloseBtnEl || !tabsBarEl || !panelEl) {
      backdropEl.replaceChildren();
      dialogEl = doc.createElement("div");
      dialogEl.className = "rsi-modal";
      dialogEl.setAttribute("role", "dialog");
      dialogEl.setAttribute("aria-modal", "true");
      dialogEl.setAttribute("aria-labelledby", "rsi-settings-title");

      const modalHeader = doc.createElement("div");
      modalHeader.className = "rsi-modal-header";
      headingEl = doc.createElement("h2");
      headingEl.id = "rsi-settings-title";

      topCloseBtnEl = doc.createElement("button");
      topCloseBtnEl.type = "button";
      topCloseBtnEl.className = "rsi-btn";
      topCloseBtnEl.dataset.action = "close-settings";
      topCloseBtnEl.addEventListener("click", close);
      modalHeader.append(headingEl, topCloseBtnEl);

      tabsBarEl = doc.createElement("div");
      tabsBarEl.className = "rsi-settings-tabs";
      tabsBarEl.setAttribute("role", "tablist");

      panelEl = doc.createElement("div");
      panelEl.className = "rsi-settings-panel";
      panelEl.setAttribute("role", "tabpanel");

      dialogEl.append(modalHeader, tabsBarEl, panelEl);
      backdropEl.appendChild(dialogEl);
    }

    headingEl.textContent = t("settings.title");
    topCloseBtnEl.textContent = t("settings.close");

    tabsBarEl.replaceChildren();
    for (const [id, key] of [
      ["models", "settings.tab.models"],
      ["appearance", "settings.tab.appearance"],
      ["plugins", "settings.tab.plugins"],
    ] as const) {
      const tabBtn = doc.createElement("button");
      tabBtn.type = "button";
      tabBtn.setAttribute("role", "tab");
      tabBtn.setAttribute("aria-selected", String(activeTab === id));
      tabBtn.dataset.settingsTab = id;
      tabBtn.className = activeTab === id ? "rsi-seg-btn is-active" : "rsi-seg-btn";
      tabBtn.textContent = t(key);
      tabBtn.addEventListener("click", () => {
        if (id === activeTab) return;
        activeTab = id;
        localValidationError = null;
        refreshTab(id);
        rerender();
      });
      tabsBarEl.appendChild(tabBtn);
    }

    panelEl.replaceChildren();
    if (activeTab === "models") {
      renderModelsTab(panelEl);
    } else if (activeTab === "appearance") {
      renderAppearanceTab(panelEl);
    } else {
      renderPluginsTab(panelEl);
    }

    if (autoFocus) {
      const firstFocusable = dialogEl.querySelector<HTMLElement>(
        "select:not([disabled]), input:not([disabled]), button:not([disabled])",
      );
      firstFocusable?.focus();
    } else if (priorHadFocusInDialog && typeof dialogEl.querySelector === "function") {
      if (doc.activeElement === topCloseBtnEl) {
        return;
      }
      let target: HTMLElement | null = null;
      if (priorFocusId) {
        target = dialogEl.querySelector<HTMLElement>(`#${priorFocusId}:not([disabled])`);
      }
      if (!target && priorFocusAction) {
        target = dialogEl.querySelector<HTMLElement>(
          `[data-action="${priorFocusAction}"]:not([disabled])`,
        );
      }
      if (!target && priorFocusTab) {
        target = dialogEl.querySelector<HTMLElement>(
          `[data-settings-tab="${priorFocusTab}"]:not([disabled])`,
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
    get isOpen() {
      return openState;
    },
    open(tab = "models", autoFocus = true) {
      openState = true;
      activeTab = tab;
      localValidationError = null;
      refreshTab(tab);
      rerender(autoFocus);
    },
    close,
    handleKeyDown(ev) {
      if (ev.key === "Escape") {
        ev.preventDefault();
        close();
        return;
      }
      if (ev.key !== "Tab" || !dialogEl) return;
      const focusables = Array.from(
        dialogEl.querySelectorAll<HTMLElement>(
          'button:not([disabled]), select:not([disabled]), input:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
        ),
      );
      if (focusables.length === 0) return;
      const first = focusables[0]!;
      const last = focusables[focusables.length - 1]!;
      if (ev.shiftKey && doc.activeElement === first) {
        ev.preventDefault();
        last.focus();
      } else if (!ev.shiftKey && doc.activeElement === last) {
        ev.preventDefault();
        first.focus();
      }
    },
    rerender: () => rerender(false),
  };
}

function addOrUpdateDraftModelRow(draft: ProviderEditorDraft, cand: DiscoveredModelWire): void {
  const existing = draft.rows.find(r => r.id.trim() === cand.id || r.id.trim() === "");
  const ctxText = formatCapacity(cand.context_window_tokens ?? null) || "128K";
  const outText =
    formatCapacity(
      cand.max_output_tokens && cand.context_window_tokens && cand.max_output_tokens >= cand.context_window_tokens
        ? Math.min(4_096, cand.context_window_tokens - 1)
        : (cand.max_output_tokens ?? null),
    ) || "8192";
  if (existing) {
    existing.id = cand.id;
    existing.contextText = ctxText;
    existing.outputText = outText;
  } else {
    draft.rows.push({
      id: cand.id,
      contextText: ctxText,
      outputText: outText,
      effortsText: "",
    });
  }
}
