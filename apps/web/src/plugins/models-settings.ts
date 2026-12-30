import { localeStore, t } from "../kernel/i18n.ts";
import { createSlotRefresh, type SlotOutletController, type SlotRegistry } from "../kernel/slots.ts";
import { icon } from "../primitives/icon.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";
import { mountAuxiliaryModels } from "./auxiliary-models.ts";
import { modelOption, preserveModelFocus, selectedModel, selectSavedValue } from "./model-option.ts";
import {
  discoverModels, readProviderQuota, removeProviderDeployment, saveCredential,
  saveProviderDeployment, unsetCredential,
} from "../models/provider-actions.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import {
  credentialMapKey,
  modelDisplayName,
  modelRouteKey,
  providerSlot,
  sameConfigurationValue,
  setupMessage,
  type CredentialStatusWire,
  type DiscoveredModelWire,
  type ManagedProviderWire,
  type ProviderKind,
  type SetupController,
  type SetupModelState,
} from "../models/setup-store.ts";
import {
  DEFAULT_ENDPOINT_BY_KIND,
  PROVIDER_OWNER_BY_KIND,
  blankModelRow,
  buildValidatedProviderDefinition,
  createFoldSection,
  appendModelHelp,
  createStyledCheckbox,
  discoveredModelRow,
  editProviderDraft,
  formatCapacity,
  mountModelRow,
  mountRetryPolicyEditor,
  newProviderDraft,
  providerKey,
  supplementDiscoveredModel,
  switchCustomRouteProtocol,
  type ProviderEditorDraft,
} from "./provider-options.ts";

type AddMode = "catalog" | "custom";

const SAVED_KEY_MASK = "•".repeat(8);
const PROVIDER_LABELS = {
  deepseek: "DeepSeek",
  openai: "OpenAI",
  "openai-compatible": "OpenAI-Compatible",
  anthropic: "Anthropic",
  gemini: "Gemini",
} satisfies Record<ProviderKind, string>;
const PROVIDER_FAMILY_CHOICES = Object.entries(PROVIDER_LABELS);
const DEFAULT_KEY = {
  deepseek: "DEEPSEEK_API_KEY",
  openai: "OPENAI_API_KEY",
  "openai-compatible": "RSI_OPENAI_COMPATIBLE_API_KEY",
  anthropic: "ANTHROPIC_API_KEY",
  gemini: "GEMINI_API_KEY",
} satisfies Record<ProviderKind, string>;

function providerDisplayTag(provider: ProviderKind): string {
  return provider === "openai-compatible" ? t("settings.models.customTag") : PROVIDER_LABELS[provider];
}

function makeField(
  doc: Document,
  id: string,
  labelText: string,
  control: HTMLElement,
  opts?: { help?: HTMLElement; suffix?: Node },
): HTMLDivElement {
  const wrap = doc.createElement("div");
  wrap.className = "rsi-models-field";
  const lbl = doc.createElement("label");
  lbl.className = "rsi-models-field-label";
  lbl.htmlFor = id;
  lbl.append(labelText);
  if (opts?.suffix) lbl.append(" · ", opts.suffix);
  if (opts?.help) lbl.append(opts.help);
  control.id = id;
  wrap.append(lbl, control);
  return wrap;
}

function forgetKeyLookup(draft: ProviderEditorDraft): void {
  draft.lookup?.controller.abort();
  delete draft.lookup;
}

function resetKeyEdit(draft: ProviderEditorDraft): void {
  if (draft.keyField) {
    draft.keyField.value = "";
    draft.keyField.removeAttribute("aria-invalid");
  }
  draft.keyRevealed = false;
  draft.keyEditMode = "readOnly";
  draft.pendingKeyRemoval = false;
}

function wipeDraftSecret(draft: ProviderEditorDraft | null): void {
  if (!draft) return;
  resetKeyEdit(draft);
  delete draft.keyField;
  forgetKeyLookup(draft);
}

function hasStoredFileOrKeyringKey(status?: CredentialStatusWire): boolean {
  return (
    status?.availability.kind === "configured" &&
    status.availability.source.kind !== "environment"
  );
}

function sameProviderPage(a: SetupModelState["providersSnapshot"], b: SetupModelState["providersSnapshot"]): boolean {
  // The desired revision identifies the deployment document. Application may still advance.
  if (!a || !b) return a === b;
  return a.desired_revision === b.desired_revision && a.applied_revision === b.applied_revision &&
    a.applying === b.applying && a.diagnostic === b.diagnostic;
}

function credentialBadge(doc: Document, availability?: CredentialStatusWire["availability"]) {
  if (!availability) return;
  const dot = doc.createElement("span");
  if (availability.kind === "configured") {
    dot.className = "rsi-models-cred-dot is-configured";
    dot.setAttribute("role", "img");
    const label = t("settings.models.keyConfigured");
    dot.title = availability.source.kind === "environment" ? `${label} (${availability.source.variable})` : label;
    dot.setAttribute("aria-label", dot.title);
    return dot;
  }
  const missing = doc.createElement("span");
  missing.className = "rsi-models-cred-missing";
  dot.className = "rsi-models-cred-dot is-missing";
  dot.setAttribute("aria-hidden", "true");
  missing.append(dot, t(availability.kind === "missing" ? "settings.models.keyMissing" : "settings.models.keyUnavailable"));
  return missing;
}

function isExclusiveCredential(
  deployments: readonly ManagedProviderWire[],
  target: ManagedProviderWire,
): boolean {
  const targetSlot = providerSlot(target);
  return deployments.every(
    other =>
      other.config.deployment === target.config.deployment ||
      other.provider !== target.provider ||
      providerSlot(other) !== targetSlot,
  );
}

function mountDefaultModel(card: HTMLElement, panel: HTMLElement, setup: SetupController, signal: AbortSignal) {
  const doc = card.ownerDocument;
  card.className = "rsi-models-row-card rsi-models-default-card";
  const pair = doc.createElement("div");
  pair.className = "rsi-models-field-pair";
  function selector(name: string, id: string, label: string, empty: string) {
    const control = doc.createElement("select");
    control.className = "rsi-models-input rsi-models-select";
    control.dataset.setting = name;
    const placeholder = doc.createElement("option");
    placeholder.value = "";
    placeholder.textContent = t(empty);
    control.append(placeholder);
    pair.append(makeField(doc, id, t(label), control));
    return control;
  }
  const route = selector("default-model", "rsi-default-route", "settings.models.defaultRoute", "settings.models.noDefault");
  const effort = selector("default-effort", "rsi-default-effort", "composer.effort.label", "composer.effort.default");
  card.append(pair);
  for (const control of [route, effort]) {
    control.addEventListener("change", () => {
      if (control.disabled || card.hidden) return;
      const model = control === route ? selectedModel(route) : setup.store.getSnapshot().defaultModel;
      if (control === effort && !model) return;
      const level = control === effort && effort.value;
      void preserveModelFocus(control,
        () => setup.setDefaultConversationModel(model, level || null),
        () => panel.querySelector<HTMLElement>(`#${control.id}`));
    }, {signal});
  }

  let previous: SetupModelState | undefined;
  let levels: readonly string[] | undefined;
  return (next: SetupModelState) => {
    const model = next.defaultModel;
    const key = model ? modelRouteKey(model) : "";
    const catalogChanged = previous?.configuredModels !== next.configuredModels;
    const routesChanged = catalogChanged || previous?.modelDisplayNames !== next.modelDisplayNames;
    if (routesChanged) {
      route.replaceChildren(route.options[0]!);
      for (const item of next.configuredModels) {
        route.append(modelOption(doc, item, modelDisplayName(next.modelDisplayNames, item)));
      }
    }
    if (routesChanged || previous?.defaultModel !== model) {
      selectSavedValue(route, key);
    }
    const available = model && !route.selectedOptions[0]?.disabled;
    const description = available ? setup.cachedDescription(key) : undefined;
    if (!description && available && (catalogChanged || previous?.defaultModel !== model)) void setup.describeModel(model);
    const supported = description?.profile?.reasoning_efforts?.supported;
    if (levels !== supported) {
      effort.replaceChildren(effort.options[0]!);
      for (const level of supported ?? []) {
        const option = doc.createElement("option");
        option.value = option.textContent = level;
        effort.append(option);
      }
    }
    if (levels !== supported || previous?.defaultReasoningEffort !== next.defaultReasoningEffort) {
      selectSavedValue(effort, next.defaultReasoningEffort ?? "");
    }
    route.disabled = !next.allowed || !next.agentSettingsVersion || Boolean(next.busyOperation);
    effort.disabled = route.disabled || !available || effort.options.length < 2;
    levels = supported;
    previous = next;
  };
}

export interface ModelsSettingsController {
  mountAuxiliary(panel: HTMLElement): {dispose():void};
  render(panel: HTMLElement): (leaving: boolean) => void;
  resetOnClose(): void;
  clearValidation(): void;
  hasOpenSubModal(): boolean;
  closeTopSubModal(): boolean;
}

export function createModelsSettingsController(
  doc: Document,
  controller: WorkbenchController,
  slots: SlotRegistry,
  handles: InstalledWorkbenchComposition["handles"],
  opts: {
    rerender: () => void;
    focusSelectedTab: () => void;
    dialogHost: () => HTMLElement;
  },
): ModelsSettingsController {
  // Active row-edit or first-run setup draft.
  let rowDraft: ProviderEditorDraft | null = null;
  let dismissedSetup = false;

  // Dual-mode Add card state: preserve drafts across catalog <-> custom switches.
  let addOpen = false;
  let addMode: AddMode = "catalog";
  let catalogDraft: ProviderEditorDraft | null = null;
  let customDraft: ProviderEditorDraft | null = null;
  let savingDraft: ProviderEditorDraft | null = null;

  let localValidationError: string | null = null;
  let savedDeployment: string | null = null;

  // Active discovery request + Choose models sub-modal (controller-owned across store rebuilds).
  let activeDiscovery: {
    owner: ProviderEditorDraft;
    controller: AbortController;
    pending: boolean;
    dialog?: HTMLDialogElement;
  } | undefined;
  let discoveryNoticeText: { owner: ProviderEditorDraft; text: string } | null = null;
  let livePanel: HTMLElement | null = null;
  let liveEditor: {
    owner: ProviderEditorDraft;
    renderKeyWidget: () => void;
    checkKey: () => void;
    renderModelRows: () => void;
    syncDiscoveryUi: () => void;
    discoverBtn: HTMLButtonElement;
  } | null = null;
  let liveAddModeSync: (() => void) | null = null;

  // Active delete confirmation sub-modal.
  let deleteModal: {
    revision: string;
    deleting: boolean;
    dialog: HTMLDialogElement;
    trigger: HTMLElement | null;
  } | undefined;

  function abortDiscovery(): void {
    if (!activeDiscovery) return;
    const prev = activeDiscovery;
    activeDiscovery = undefined;
    if (discoveryNoticeText?.owner === prev.owner) discoveryNoticeText = null;
    prev.controller.abort();
    if (prev.dialog) {
      if (prev.dialog.open) prev.dialog.close();
      prev.dialog.remove();
    }
    liveAddModeSync?.();
    liveEditor?.syncDiscoveryUi();
  }

  function closeDeleteDialog(restoreFocus = false): void {
    if (!deleteModal) return;
    const prev = deleteModal;
    deleteModal = undefined;
    if (prev.dialog.open) prev.dialog.close();
    prev.dialog.remove();
    if (restoreFocus && prev.trigger?.isConnected) prev.trigger.focus();
  }

  function closeAddCard(): void {
    abortDiscovery();
    wipeDraftSecret(catalogDraft);
    wipeDraftSecret(customDraft);
    catalogDraft = null;
    customDraft = null;
    addOpen = false;
    localValidationError = null;
  }

  function closeRowDraft(): void {
    abortDiscovery();
    wipeDraftSecret(rowDraft);
    rowDraft = null;
    localValidationError = null;
  }

  function activeDraft(): ProviderEditorDraft | null {
    if (addOpen) return addMode === "catalog" ? catalogDraft : customDraft;
    return rowDraft;
  }

  function openDeleteDialog(
    entry: ManagedProviderWire,
    revision: string,
    removesCredential: boolean,
    trigger: HTMLElement | null,
  ): void {
    closeDeleteDialog(false);
    const depName = entry.config.deployment;

    const dialog = doc.createElement("dialog");
    dialog.className = "rsi-models-dialog is-delete";
    dialog.setAttribute("aria-labelledby", "rsi-models-delete-title");
    dialog.setAttribute("aria-describedby", "rsi-models-delete-desc");

    const state = { revision, deleting: false, dialog, trigger };
    deleteModal = state;

    const header = doc.createElement("div");
    header.className = "rsi-models-dialog-header";
    const title = doc.createElement("h3");
    title.id = "rsi-models-delete-title";
    title.className = "rsi-models-dialog-title";
    title.textContent = t("settings.models.deleteTitle", { provider: depName });
    const closeBtn = doc.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "rsi-models-dialog-close";
    closeBtn.setAttribute("aria-label", t("settings.close"));
    closeBtn.textContent = "×";
    header.append(title, closeBtn);

    const desc = doc.createElement("p");
    desc.id = "rsi-models-delete-desc";
    desc.className = "rsi-models-dialog-desc";
    desc.textContent = t(
      removesCredential
        ? "settings.models.deleteDescriptionWithCredential"
        : "settings.models.deleteDescription",
      { provider: depName },
    );

    const errorEl = doc.createElement("p");
    errorEl.className = "rsi-models-error rsi-models-dialog-error";
    errorEl.setAttribute("role", "alert");
    errorEl.hidden = true;

    const footer = doc.createElement("div");
    footer.className = "rsi-models-dialog-footer";
    const cancelBtn = doc.createElement("button");
    cancelBtn.type = "button";
    cancelBtn.className = "rsi-models-btn-secondary";
    cancelBtn.autofocus = true;
    cancelBtn.textContent = t("settings.cancel");

    const confirmBtn = doc.createElement("button");
    confirmBtn.type = "button";
    confirmBtn.className = "rsi-models-btn-secondary is-delete-confirm";
    confirmBtn.dataset.action = `confirm-remove-${depName}`;
    confirmBtn.textContent = t("settings.models.confirmRemove", { provider: depName });

    footer.append(cancelBtn, confirmBtn);
    dialog.append(header, desc, errorEl, footer);

    const dismiss = () => {
      if (deleteModal !== state || state.deleting) return;
      closeDeleteDialog(true);
    };

    closeBtn.addEventListener("click", dismiss);
    cancelBtn.addEventListener("click", dismiss);
    dialog.addEventListener("cancel", event => {
      event.preventDefault();
      dismiss();
    });
    dialog.addEventListener("click", event => {
      if (event.target === dialog) dismiss();
    });

    confirmBtn.addEventListener("click", () => {
      if (deleteModal !== state || state.deleting || !dialog.open) return;
      state.deleting = true;
      errorEl.hidden = true;
      cancelBtn.disabled = true;
      closeBtn.disabled = true;
      confirmBtn.disabled = true;
      confirmBtn.textContent = t("settings.models.deleting", { provider: depName });

      void (async () => {
        try {
          const removed = await removeProviderDeployment(controller.setup, entry, revision, removesCredential);
          if (deleteModal !== state) return;
          if (!removed) {
            errorEl.textContent = controller.setup.store.getSnapshot().lastDiagnostic ?? t("settings.models.providerUnconfirmed");
            errorEl.hidden = false;
            return;
          }
          if (rowDraft?.baseDefinition?.config.deployment === depName) {
            closeRowDraft();
          }
          savedDeployment = null;
          closeDeleteDialog(false);
          opts.rerender();
          const nextFocus =
            livePanel?.querySelector<HTMLElement>('[data-action^="edit-provider-"]:not([disabled])') ??
            livePanel?.querySelector<HTMLElement>('[data-action="add-provider"]:not([disabled])');
          nextFocus?.focus();
        } finally {
          if (deleteModal === state) {
            state.deleting = false;
            cancelBtn.disabled = false;
            closeBtn.disabled = false;
            confirmBtn.disabled = false;
            confirmBtn.textContent = t("settings.models.confirmRemove", { provider: depName });
          }
        }
      })();
    });

    opts.dialogHost().append(dialog);
    if (typeof dialog.showModal === "function") dialog.showModal();
    else dialog.setAttribute("open", "");
    cancelBtn.focus();
  }

  function openChooseModelsDialog(
    d: ProviderEditorDraft,
    request: { provider: ProviderKind; endpoint: string; slot: string },
    found: DiscoveredModelWire[],
    onAdopt: () => void,
    resolveTrigger: () => HTMLElement | null,
  ): HTMLDialogElement {
    const configuredIds = new Set(d.rows.map(r => r.id.trim()).filter(Boolean));

    const dialog = doc.createElement("dialog");
    dialog.className = "rsi-models-dialog is-fetch";
    dialog.setAttribute("aria-labelledby", "rsi-models-fetch-title");
    dialog.setAttribute("aria-describedby", "rsi-models-fetch-desc");

    const header = doc.createElement("div");
    header.className = "rsi-models-dialog-header";
    const title = doc.createElement("h3");
    title.id = "rsi-models-fetch-title";
    title.className = "rsi-models-dialog-title";
    title.textContent = t("settings.models.fetchTitle");
    const closeBtn = doc.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "rsi-models-dialog-close";
    closeBtn.setAttribute("aria-label", t("settings.close"));
    closeBtn.textContent = "×";
    header.append(title, closeBtn);

    const desc = doc.createElement("p");
    desc.id = "rsi-models-fetch-desc";
    desc.className = "rsi-models-dialog-desc";
    desc.textContent = t("settings.models.fetchDescription");

    const body = doc.createElement("div");
    body.className = "rsi-models-dialog-body";

    const toolbar = doc.createElement("div");
    toolbar.className = "rsi-models-candidate-toolbar";
    const search = doc.createElement("input");
    search.type = "search";
    search.className = "rsi-models-input rsi-models-candidate-search";
    search.placeholder = t("settings.models.fetchSearch");
    search.setAttribute("aria-label", t("settings.models.fetchSearch"));
    const selectAllBtn = doc.createElement("button");
    selectAllBtn.type = "button";
    selectAllBtn.className = "rsi-models-btn-ghost is-sm";
    toolbar.append(search, selectAllBtn);

    const listHost = doc.createElement("div");
    body.append(toolbar, listHost);

    const footer = doc.createElement("div");
    footer.className = "rsi-models-dialog-footer";
    const cancelBtn = doc.createElement("button");
    cancelBtn.type = "button";
    cancelBtn.className = "rsi-models-btn-secondary";
    cancelBtn.textContent = t("settings.cancel");
    const adoptBtn = doc.createElement("button");
    adoptBtn.type = "button";
    adoptBtn.className = "rsi-models-btn-secondary";
    adoptBtn.dataset.action = "adopt-discovered-models";
    adoptBtn.textContent = t("settings.models.fetchAdopt");
    footer.append(cancelBtn, adoptBtn);

    dialog.append(header, desc, body, footer);

    const close = () => {
      if (activeDiscovery?.dialog !== dialog) return;
      abortDiscovery();
      const trigger = resolveTrigger();
      if (trigger?.isConnected) trigger.focus();
    };

    const numbers = new Intl.NumberFormat(localeStore.getSnapshot());
    const matchesQuery = (c: DiscoveredModelWire, q: string) =>
      !q || c.id.toLowerCase().includes(q) || Boolean(c.name && c.name.toLowerCase().includes(q));

    const emptyEl = doc.createElement("p");
    emptyEl.className = "rsi-models-candidate-empty";
    emptyEl.setAttribute("role", "status");
    emptyEl.textContent = t("settings.models.fetchNoMatches");
    emptyEl.hidden = true;

    const ul = doc.createElement("ul");
    ul.className = "rsi-models-candidate-list";

    type CandidateRow = { candidate: DiscoveredModelWire; li: HTMLLIElement; cb: HTMLInputElement };
    const candidateRows = new Map<string, CandidateRow>();

    for (const candidate of found) {
      const li = doc.createElement("li");
      li.className = "rsi-models-candidate";
      const rowLabel = doc.createElement("label");
      rowLabel.className = "rsi-models-candidate-label";
      rowLabel.dataset.candidateId = candidate.id;

      const cbWrap = doc.createElement("span");
      cbWrap.className = "rsi-models-checkbox-control";
      const cb = doc.createElement("input");
      cb.type = "checkbox";
      cb.checked = !configuredIds.size || configuredIds.has(candidate.id);
      const mark = doc.createElement("span");
      mark.className = "rsi-models-checkbox-mark";
      mark.setAttribute("aria-hidden", "true");
      mark.append(icon(doc, "check"));
      cbWrap.append(cb, mark);

      const idSpan = doc.createElement("span");
      idSpan.className = "rsi-models-candidate-id";
      const candidateName = candidate.name?.trim();
      idSpan.title = candidateName || candidate.id;
      idSpan.textContent = candidate.id;
      rowLabel.append(cbWrap, idSpan);
      if (candidateName && candidateName !== candidate.id) {
        const nameSpan = doc.createElement("span");
        nameSpan.className = "rsi-models-summary-name";
        nameSpan.textContent = candidateName;
        rowLabel.append(nameSpan);
      }

      if (candidate.context_window_tokens) {
        const cap = doc.createElement("span");
        cap.className = "rsi-models-candidate-meta";
        cap.textContent = formatCapacity(candidate.context_window_tokens);
        cap.title = t("settings.models.candidate", {
          id: candidate.id,
          context: numbers.format(candidate.context_window_tokens),
        });
        rowLabel.append(cap);
      }

      li.append(rowLabel);
      ul.append(li);
      candidateRows.set(candidate.id, { candidate, li, cb });
    }
    listHost.append(emptyEl, ul);

    // An unlisted row stays in the draft even if every candidate is unchecked.
    const needsPick = d.rows.length > 0 && d.rows.every(row => candidateRows.has(row.id.trim()));
    let allVisiblePicked = false;
    const syncControls = () => {
      let visible = 0;
      let picked = 0;
      let anyPicked = false;
      for (const { li, cb } of candidateRows.values()) {
        if (cb.checked) anyPicked = true;
        if (li.hidden) continue;
        visible++;
        if (cb.checked) picked++;
      }
      allVisiblePicked = visible > 0 && visible === picked;
      selectAllBtn.disabled = visible === 0;
      selectAllBtn.textContent = t(
        allVisiblePicked ? "settings.models.fetchDeselectAll" : "settings.models.fetchSelectAll",
      );
      adoptBtn.disabled = needsPick && !anyPicked;
      if (adoptBtn.disabled) adoptBtn.title = t("settings.models.fetchKeepOne");
      else adoptBtn.removeAttribute("title");
      emptyEl.hidden = visible > 0;
      ul.hidden = visible === 0;
    };

    ul.addEventListener("change", syncControls);
    search.addEventListener("input", () => {
      const query = search.value.trim().toLowerCase();
      for (const { candidate, li } of candidateRows.values()) {
        li.hidden = !matchesQuery(candidate, query);
      }
      syncControls();
    });

    selectAllBtn.addEventListener("click", () => {
      for (const { li, cb } of candidateRows.values()) {
        if (!li.hidden) cb.checked = !allVisiblePicked;
      }
      syncControls();
    });

    adoptBtn.addEventListener("click", () => {
      if (activeDiscovery?.dialog !== dialog || adoptBtn.disabled) return;
      const added = [];
      for (const { candidate, cb } of candidateRows.values()) {
        if (cb.checked && !configuredIds.has(candidate.id)) {
          added.push(discoveredModelRow(supplementDiscoveredModel(request, candidate)));
        }
      }
      const kept = d.rows.filter(row => {
        const id = row.id.trim();
        return id ? candidateRows.get(id)?.cb.checked !== false : !added.length;
      });
      d.rows = kept.concat(added);
      if (!d.rows.length) d.setAsDefault = false;
      close();
      onAdopt();
    });

    closeBtn.addEventListener("click", close);
    cancelBtn.addEventListener("click", close);
    dialog.addEventListener("cancel", event => {
      event.preventDefault();
      close();
    });
    dialog.addEventListener("click", event => {
      if (event.target === dialog) close();
    });

    syncControls();
    opts.dialogHost().append(dialog);
    if (typeof dialog.showModal === "function") dialog.showModal();
    else dialog.setAttribute("open", "");
    search.focus();
    return dialog;
  }

  function render(panel: HTMLElement): (leaving: boolean) => void {
    livePanel = panel;
    liveEditor = null;
    liveAddModeSync = null;
    const lifetime = new AbortController();
    const listeners = { signal: lifetime.signal };
    let setupSnap = controller.setup.store.getSnapshot();
    const deployments = setupSnap.providersSnapshot?.deployments ?? [];
    const revision = setupSnap.providersSnapshot?.desired_revision;
    const firstSetup = deployments.length === 0 && !setupSnap.defaultModel;

    // Expire delete confirmation modal if revision changed out from under it.
    if (deleteModal && !deleteModal.deleting && deleteModal.revision !== revision) {
      closeDeleteDialog(false);
    }

    // First-run posture: auto-open a setup card when no deployments exist.
    const showingFirstRunSetup =
      deployments.length === 0 &&
      !addOpen &&
      !dismissedSetup &&
      setupSnap.allowed &&
      revision !== undefined;
    if (showingFirstRunSetup && !rowDraft) {
      rowDraft = newProviderDraft("deepseek", revision, deployments, firstSetup);
      rowDraft.rows.push(blankModelRow("deepseek-v4-pro", "1M", "384K", false));
    }

    // If not allowed, hide editors and wipe any buffered secret without discarding non-secret draft metadata.
    if (!setupSnap.allowed) {
      abortDiscovery();
      closeDeleteDialog(false);
      wipeDraftSecret(rowDraft);
      wipeDraftSecret(catalogDraft);
      wipeDraftSecret(customDraft);
    }

    const section = doc.createElement("div");
    section.className = "rsi-models-section";

    const sectionHeader = doc.createElement("div");
    sectionHeader.className = "rsi-models-section-header";
    const headingGroup = doc.createElement("div");
    headingGroup.className = "rsi-models-section-heading";
    const titleEl = doc.createElement("h3");
    titleEl.className = "rsi-models-title";
    titleEl.textContent = t("settings.tab.models");
    const introEl = doc.createElement("p");
    introEl.className = "rsi-models-intro";
    introEl.textContent = t("settings.models.intro");
    headingGroup.append(titleEl, introEl);
    sectionHeader.append(headingGroup);
    section.append(sectionHeader);

    // Status banners
    if (!setupSnap.allowed && !setupSnap.loading) {
      const ro = doc.createElement("p");
      ro.className = "rsi-models-notice";
      ro.textContent = t("settings.models.readOnly");
      section.append(ro);
    }

    if (
      setupSnap.providersSnapshot &&
      (setupSnap.providersSnapshot.applying ||
        setupSnap.providersSnapshot.applied_revision !== setupSnap.providersSnapshot.desired_revision ||
        setupSnap.providersSnapshot.diagnostic)
    ) {
      const conv = doc.createElement("p");
      conv.className = "rsi-models-notice";
      conv.setAttribute("role", "status");
      conv.textContent =
        setupSnap.providersSnapshot.diagnostic ??
        t("settings.models.applyingRevisions", {
          desired: setupSnap.providersSnapshot.desired_revision,
          applied: setupSnap.providersSnapshot.applied_revision,
        });
      section.append(conv);
    }

    if (savedDeployment) {
      const savedNotice = doc.createElement("p");
      savedNotice.className = "rsi-models-saved-notice";
      savedNotice.setAttribute("role", "status");
      savedNotice.setAttribute("aria-live", "polite");
      savedNotice.textContent = t("settings.models.routeSaved", { deployment: savedDeployment });
      section.append(savedNotice);
    }

    const currentEditorDraft = setupSnap.allowed ? activeDraft() : null;
    const errorText = localValidationError ?? setupSnap.lastDiagnostic;
    if (errorText && !currentEditorDraft) {
      const topErr = doc.createElement("p");
      topErr.className = "rsi-models-error rsi-provider-error";
      topErr.setAttribute("role", "alert");
      topErr.tabIndex = -1;
      topErr.textContent = errorText;
      section.append(topErr);
    }

    const defaultCard = doc.createElement("div");
    section.append(defaultCard);
    let updateDefault: ReturnType<typeof mountDefaultModel> | undefined;
    const syncDefault = (state: SetupModelState) => {
      const hidden = !state.configuredModels.length && !state.defaultModel;
      if (defaultCard.hidden !== hidden) defaultCard.hidden = hidden;
      if (hidden) return;
      updateDefault ??= mountDefaultModel(defaultCard, panel, controller.setup, lifetime.signal);
      updateDefault(state);
    };
    syncDefault(setupSnap);

    const switchProviderOnDraft = (
      d: ProviderEditorDraft,
      nextProvider: ProviderKind,
      replaceDraft: (next: ProviderEditorDraft) => void,
    ) => {
      localValidationError = null;
      abortDiscovery();
      wipeDraftSecret(d);
      if (d.customRoute && !d.baseDefinition) {
        replaceDraft(switchCustomRouteProtocol(d, nextProvider));
        opts.rerender();
        return;
      }
      const original = d.baseDefinition;
      const next =
        original?.provider === nextProvider
          ? editProviderDraft(original, d.openedAt)
          : newProviderDraft(nextProvider, d.openedAt, deployments, firstSetup, {
              customRoute: d.customRoute,
            });
      next.setAsDefault = d.setAsDefault && next.rows.length > 0;
      next.advancedOpen = d.advancedOpen;
      if (original) {
        next.baseDefinition = original;
        next.deployment = d.deployment;
      }
      replaceDraft(next);
      opts.rerender();
    };

    const mountEditor = (
      d: ProviderEditorDraft,
      config: {
        hideTitle: boolean;
        providerInHeader?: boolean;
        firstRunSetup?: boolean;
        submitLabelKey: "settings.models.apply" | "settings.models.create";
        submitBusyLabelKey: "settings.models.applying" | "settings.models.creating";
        onCancel: () => void;
        onSaved: (deployment: string) => void;
        replaceDraft: (next: ProviderEditorDraft) => void;
        onFetchBusyChange?: (busy: boolean) => void;
      },
    ): HTMLDivElement => {
      const editorEl = doc.createElement("div");
      editorEl.className = "rsi-models-editor";
      editorEl.dataset.section = "provider-editor";
      if (errorText) editorEl.dataset.footerNote = "true";

      const busy = Boolean(setupSnap.busyOperation) || savingDraft === d;
      const isCustomAdd = d.customRoute && !d.baseDefinition;

      if (!config.hideTitle) {
        const header = doc.createElement("div");
        header.className = "rsi-models-editor-header";
        const edTitle = doc.createElement("span");
        edTitle.className = "rsi-models-editor-title";
        edTitle.textContent = d.provider === "deepseek" ? "DeepSeek API" : providerDisplayTag(d.provider);
        header.append(edTitle);
        if (d.deployment && d.deployment !== edTitle.textContent) {
          const routeSpan = doc.createElement("span");
          routeSpan.className = "rsi-models-editor-route";
          routeSpan.textContent = d.deployment;
          header.append(routeSpan);
        }
        editorEl.append(header);
      }

      // Reusable controls whose references are needed across sections
      let updateDiscoverState: (() => void) | undefined;

      const secretInput = (d.keyField ??= doc.createElement("input"));
      secretInput.id = "rsi-prov-secret";
      secretInput.autocomplete = "new-password";
      secretInput.spellcheck = false;

      const currentKeyStatus = (setup = setupSnap) => {
        const key = credentialMapKey(d.provider, d.slot);
        return Object.hasOwn(setup.credentialByKey, key) ? setup.credentialByKey[key] : d.lookup?.status;
      };

      // Help button & status hint host for API key field
      const keyFieldWrap = doc.createElement("div");
      keyFieldWrap.className = "rsi-models-field";
      const keyHeading = doc.createElement("div");
      keyHeading.className = "rsi-models-field-label";
      const keyLabelEl = doc.createElement("label");
      keyLabelEl.textContent = t("settings.models.apiKey");
      keyHeading.append(keyLabelEl);
      const keyHelp = appendModelHelp(keyHeading, "rsi-prov-key-help", t("settings.models.authHelp"), "");

      const keyControlHost = doc.createElement("div");
      const keyHintEl = doc.createElement("p");
      keyHintEl.id = "rsi-prov-key-hint";
      keyFieldWrap.append(keyHeading, keyControlHost, keyHintEl);

      let keyEvents: AbortController | undefined;
      let mountedKey: "display" | "locked" | (() => void) | undefined;
      lifetime.signal.addEventListener("abort", () => keyEvents?.abort(), { once: true });

      const renderKeyWidget = (focusTarget?: "input" | "replace") => {
        const status = currentKeyStatus();
        const available = status?.availability;
        const readOnlyKey = status?.editable === false;
        const stored = hasStoredFileOrKeyringKey(status);
        if (readOnlyKey || (d.pendingKeyRemoval && status && !stored)) resetKeyEdit(d);
        updateDiscoverState?.();

        // Status hint below field
        const environment = available?.kind === "configured" && available.source.kind === "environment"
          ? available.source.variable : undefined;
        let hintText = "";
        let hintClass = "rsi-models-hint";
        const invalid = secretInput.hasAttribute("aria-invalid");
        let hasDraftKey = Boolean(secretInput.value.trim());
        const wantDisplay = stored && !d.pendingKeyRemoval && d.keyEditMode !== "editing";
        if (invalid) {
          hintText = t("settings.models.keyInvalid");
          hintClass = "rsi-models-error";
        } else if (d.pendingKeyRemoval) {
          hintText = t("settings.models.keyRemovePending", {slot: `${d.provider}/${d.slot}`});
          hintClass = "rsi-models-notice";
        } else if (readOnlyKey) {
          hintText = t(available?.kind === "unavailable" ? "settings.models.keyUnavailable" : "settings.models.keyReadOnly");
          hintClass = "rsi-models-notice";
        } else if (stored && hasDraftKey) {
          hintText = t("settings.models.keyReplacementPending", {slot: `${d.provider}/${d.slot}`});
        } else if (environment && !hasDraftKey) {
          hintText = t("settings.models.keyFallbackDetected", { hint: environment });
          hintClass = "rsi-models-saved-notice";
        } else if (available?.kind === "missing" && !hasDraftKey) {
          if (d.slot === "default") {
            hintText = t("settings.models.keyFallbackMissingEnv", { hint: DEFAULT_KEY[d.provider] });
            hintClass = "rsi-models-notice";
          } else {
            hintText = t("settings.models.keyFallbackMissing", { slot: d.slot });
            hintClass = "rsi-models-hint";
          }
        }
        if (invalid) keyHintEl.setAttribute("role", "alert");
        else keyHintEl.removeAttribute("role");
        if (hintText) secretInput.setAttribute("aria-describedby", keyHintEl.id);
        else secretInput.removeAttribute("aria-describedby");
        keyHintEl.className = hintClass;
        keyHintEl.textContent = hintText;
        keyHintEl.hidden = !hintText;

        const displayMode = readOnlyKey ? "locked" : "display";
        if (wantDisplay && mountedKey === displayMode) return;
        if (!wantDisplay) {
          secretInput.disabled = readOnlyKey || busy;
          secretInput.placeholder = readOnlyKey ? hintText
            : stored && !d.pendingKeyRemoval ? t("settings.models.keyReplacementPlaceholder")
            : environment ? t("settings.models.keyPlaceholderFallback", {hint: environment})
            : t("settings.models.keyPlaceholder");
          if (typeof mountedKey === "function") {
            mountedKey();
            if (focusTarget === "input") queueMicrotask(() => secretInput.focus());
            return;
          }
        }

        keyEvents?.abort();
        keyEvents = new AbortController();
        const kListeners = { signal: keyEvents.signal };
        keyControlHost.replaceChildren();
        if (wantDisplay) {
          mountedKey = displayMode;
          keyLabelEl.removeAttribute("for");
          const displayRow = doc.createElement("div");
          displayRow.className = "rsi-models-key-display";
          const valSpan = doc.createElement("span");
          valSpan.className = "rsi-models-key-display-value";
          valSpan.textContent = SAVED_KEY_MASK;
          displayRow.append(valSpan);

          if (status?.editable) {
            const replaceBtn = doc.createElement("button");
            replaceBtn.type = "button";
            replaceBtn.className = "rsi-models-icon-btn";
            replaceBtn.dataset.action = "replace-credential";
            replaceBtn.setAttribute("aria-label", t("settings.models.keyReplace"));
            replaceBtn.title = t("settings.models.keyReplace");
            replaceBtn.disabled = busy;
            replaceBtn.append(icon(doc, "edit-outline"));
            replaceBtn.addEventListener("click", () => {
              d.keyEditMode = "editing";
              renderKeyWidget("input");
            }, kListeners);
            displayRow.append(replaceBtn);
            if (focusTarget === "replace") queueMicrotask(() => replaceBtn.focus());

            const clearBtn = doc.createElement("button");
            clearBtn.type = "button";
            clearBtn.className = "rsi-models-icon-btn is-danger";
            clearBtn.dataset.action = "unset-credential";
            clearBtn.setAttribute("aria-label", t("settings.models.keyClear"));
            clearBtn.title = t("settings.models.keyClear");
            clearBtn.disabled = busy;
            clearBtn.append(icon(doc, "trash"));
            clearBtn.addEventListener("click", () => {
              secretInput.value = "";
              d.keyRevealed = false;
              d.pendingKeyRemoval = true;
              d.keyEditMode = "editing";
              abortDiscovery();
              renderKeyWidget("input");
            }, kListeners);
            displayRow.append(clearBtn);
          }

          keyControlHost.append(displayRow);
          return;
        }

        keyLabelEl.htmlFor = "rsi-prov-secret";
        // Editable password input with inline reveal button
        const keyWrap = doc.createElement("div");
        keyWrap.className = "rsi-models-key-input";
        let renderedEyeIcon: "eye" | "eye-off" | null = null;
        const canReveal = () => secretInput.value.length > 0 && !secretInput.disabled;
        const syncSecretVisual = () => {
          const revealAvailable = canReveal();
          if (!revealAvailable) d.keyRevealed = false;
          const nextEyeIcon = d.keyRevealed ? "eye-off" : "eye";
          if (renderedEyeIcon === nextEyeIcon && toggleBtn.hidden === !revealAvailable) return;
          secretInput.type = d.keyRevealed ? "text" : "password";
          secretInput.className = revealAvailable
            ? "rsi-models-input is-key-filled"
            : "rsi-models-input";
          toggleBtn.hidden = !revealAvailable;
          toggleBtn.setAttribute("aria-label", t(d.keyRevealed ? "settings.models.keyHide" : "settings.models.keyReveal"));
          toggleBtn.setAttribute("aria-pressed", String(d.keyRevealed));
          if (renderedEyeIcon !== nextEyeIcon) {
            renderedEyeIcon = nextEyeIcon;
            toggleBtn.replaceChildren(icon(doc, nextEyeIcon));
          }
        };
        mountedKey = syncSecretVisual;

        const toggleBtn = doc.createElement("button");
        toggleBtn.type = "button";
        toggleBtn.className = "rsi-models-key-toggle";
        toggleBtn.dataset.action = "toggle-key-visibility";
        toggleBtn.addEventListener("mousedown", event => {
          event.preventDefault();
        }, kListeners);
        toggleBtn.addEventListener("click", () => {
          if (!canReveal()) return;
          d.keyRevealed = !d.keyRevealed;
          syncSecretVisual();
        }, kListeners);

        secretInput.addEventListener("input", () => {
          abortDiscovery();
          d.keyRevealed = false;
          const filled = Boolean(secretInput.value.trim());
          if (secretInput.hasAttribute("aria-invalid") || d.pendingKeyRemoval || hasDraftKey !== filled) {
            hasDraftKey = filled;
            secretInput.removeAttribute("aria-invalid");
            d.pendingKeyRemoval = false;
            renderKeyWidget();
          } else {
            syncSecretVisual();
          }
        }, kListeners);

        secretInput.addEventListener("keydown", event => {
          if (
            event.key !== "Enter" ||
            secretInput.hasAttribute("aria-invalid") ||
            event.isComposing ||
            event.ctrlKey ||
            event.metaKey ||
            event.altKey ||
            !hasStoredFileOrKeyringKey(currentKeyStatus()) ||
            d.pendingKeyRemoval
          ) {
            return;
          }
          event.preventDefault();
          d.keyRevealed = false;
          d.keyEditMode = "readOnly";
          renderKeyWidget("replace");
        }, kListeners);

        keyWrap.addEventListener("focusout", event => {
          if (secretInput.hasAttribute("aria-invalid") || d.pendingKeyRemoval || !hasStoredFileOrKeyringKey(currentKeyStatus())) return;
          if (typeof doc.hasFocus === "function" && !doc.hasFocus()) return;
          if (doc.querySelector("dialog.rsi-shortcuts[open]")) return;
          if (event.relatedTarget instanceof Node) {
            if (keyWrap.contains(event.relatedTarget)) return;
            const host = opts.dialogHost();
            if (host.tagName === "DIALOG" && !host.contains(event.relatedTarget)) return;
          }
          d.keyRevealed = false;
          d.keyEditMode = "readOnly";
          renderKeyWidget();
        }, kListeners);

        syncSecretVisual();
        keyWrap.append(secretInput, toggleBtn);
        keyControlHost.append(keyWrap);
        if (focusTarget === "input") queueMicrotask(() => secretInput.focus());
      };

      const readKey = () => {
        if (!slotError.hidden) {
          if (!isCustomAdd) advFold.setOpen(true);
          slotInput.focus();
          return;
        }
        const key = providerKey(secretInput.value);
        if (key === undefined) {
          d.keyRevealed = false;
          d.keyEditMode = "editing";
          secretInput.setAttribute("aria-invalid", "true");
          renderKeyWidget("input");
        }
        return key;
      };

      const checkKey = () => {
        if (!slotError.hidden || d.lookup || Object.hasOwn(setupSnap.credentialByKey, credentialMapKey(d.provider, d.slot))) return;
        const lookup: NonNullable<ProviderEditorDraft["lookup"]> = {controller:new AbortController()};
        d.lookup = lookup;
        void controller.setup.readCredentialStatus(d.provider, d.slot, lookup.controller.signal).then(status => {
          if (d.lookup !== lookup) return;
          lookup.status = status;
          if (liveEditor?.owner === d) liveEditor.renderKeyWidget();
        });
      };

      // Build shared field controls (placed differently for custom add vs catalog/edit)
      const makeFamilySelect = () => {
        const kindSelect = doc.createElement("select");
        kindSelect.className = "rsi-models-input rsi-models-select";
        kindSelect.disabled = busy;
        const familyChoices = isCustomAdd
          ? ([
              ["openai", t("settings.models.responses")],
              ["openai-compatible", t("settings.models.compatibleChat")],
              ["anthropic", "Anthropic Messages"],
              ["gemini", "Google Gemini"],
            ] as const)
          : PROVIDER_FAMILY_CHOICES;
        for (const [val, label] of familyChoices) {
          const opt = doc.createElement("option");
          opt.value = val;
          opt.textContent = label;
          opt.selected = d.provider === val;
          kindSelect.append(opt);
        }
        kindSelect.addEventListener("change", () => {
          switchProviderOnDraft(d, kindSelect.value as ProviderKind, config.replaceDraft);
        }, listeners);
        return kindSelect;
      };

      const depInput = doc.createElement("input");
      depInput.type = "text";
      depInput.className = "rsi-models-input";
      depInput.spellcheck = false;
      depInput.value = d.deployment;
      depInput.placeholder = isCustomAdd ? "acme-gateway" : d.provider;
      depInput.disabled = busy;
      depInput.addEventListener("input", () => {
        d.deployment = depInput.value;
      }, listeners);

      const epInput = doc.createElement("input");
      epInput.type = "url";
      epInput.className = "rsi-models-input";
      epInput.spellcheck = false;
      epInput.placeholder = isCustomAdd
        ? "https://api.example.com"
        : DEFAULT_ENDPOINT_BY_KIND[d.provider];
      epInput.value = d.endpoint;
      epInput.disabled = busy;
      epInput.addEventListener("input", () => {
        abortDiscovery();
        d.endpoint = epInput.value;
        updateDiscoverState?.();
      }, listeners);

      const slotInput = doc.createElement("input");
      slotInput.type = "text";
      slotInput.className = "rsi-models-input";
      slotInput.spellcheck = false;
      slotInput.autocomplete = "off";
      slotInput.value = d.slot;
      slotInput.placeholder = "default";
      slotInput.disabled = busy;
      const slotField = makeField(doc, "rsi-prov-slot", t("settings.models.slot"), slotInput);
      const slotError = doc.createElement("p");
      slotError.id = "rsi-prov-slot-error";
      slotError.className = "rsi-models-error";
      slotError.setAttribute("role", "alert");
      slotError.textContent = t("settings.models.slotInvalid");
      slotInput.setAttribute("aria-errormessage", slotError.id);
      slotField.append(slotError);
      const syncSlot = () => {
        slotError.hidden = /^[A-Za-z0-9._-]{1,256}$/.test(d.slot);
        if (slotError.hidden) slotInput.removeAttribute("aria-invalid");
        else slotInput.setAttribute("aria-invalid", "true");
        keyHelp.textContent = slotError.hidden ? t("settings.models.keyHelp", {slot:d.slot}) : slotError.textContent;
      };
      syncSlot();
      slotInput.addEventListener("input", () => {
        abortDiscovery();
        const nextSlot = slotInput.value.trim() || "default";
        if (nextSlot !== d.slot) {
          d.slot = nextSlot;
          syncSlot();
          d.pendingKeyRemoval = false;
          if (!secretInput.value) d.keyEditMode = "readOnly";
          forgetKeyLookup(d);
        }
        renderKeyWidget();
      }, listeners);
      slotInput.addEventListener("change", () => {
        slotInput.value = d.slot;
        checkKey();
      }, listeners);

      let protocolOrPathField: HTMLElement | undefined;
      const protoSelect = d.provider === "deepseek" ? doc.createElement("select") : undefined;
      if (protoSelect) {
        protoSelect.className = "rsi-models-input rsi-models-select";
        protoSelect.disabled = busy;
        for (const [val, label] of [
          ["responses", t("settings.models.responses")],
          ["chat-completions", "Chat Completions"],
        ] as const) {
          const opt = doc.createElement("option");
          opt.value = val;
          opt.textContent = label;
          opt.selected = d.deepseekProtocol === val;
          protoSelect.append(opt);
        }
        const pathNode = doc.createTextNode(
          d.deepseekProtocol === "responses" ? "/responses" : "/chat/completions",
        );
        protoSelect.addEventListener("change", () => {
          d.deepseekProtocol = protoSelect.value as ProviderEditorDraft["deepseekProtocol"];
          pathNode.data = d.deepseekProtocol === "responses" ? "/responses" : "/chat/completions";
        }, listeners);
        protocolOrPathField = makeField(doc, "rsi-prov-protocol", t("settings.models.protocol"), protoSelect, {
          suffix: pathNode,
        });
      } else if (d.provider === "openai" || d.provider === "openai-compatible") {
        const pathInput = doc.createElement("input");
        pathInput.type = "text";
        pathInput.className = "rsi-models-input";
        pathInput.spellcheck = false;
        pathInput.placeholder = d.provider === "openai" ? "/v1/responses" : "/v1/chat/completions";
        pathInput.value = d.requestPath;
        pathInput.disabled = busy;
        pathInput.addEventListener("input", () => {
          d.requestPath = pathInput.value;
        }, listeners);
        protocolOrPathField = makeField(
          doc,
          "rsi-prov-path",
          t(d.provider === "openai" ? "settings.models.responsesPath" : "settings.models.path"),
          pathInput,
        );
      }

      // Custom Add top fields match CustomProviderCard.tsx:
      // Pair 1: Provider ID + Key name
      // Pair 2: API protocol + Base URL
      if (isCustomAdd) {
        const pair1 = doc.createElement("div");
        pair1.className = "rsi-models-field-pair";
        pair1.append(
          makeField(doc, "rsi-prov-deployment", t("settings.models.customRoute"), depInput),
          slotField,
        );
        const pair2 = doc.createElement("div");
        pair2.className = "rsi-models-field-pair";
        pair2.append(
          makeField(doc, "rsi-prov-family", t("settings.models.customApi"), makeFamilySelect()),
          makeField(doc, "rsi-prov-endpoint", t("settings.models.baseUrl"), epInput),
        );
        editorEl.append(pair1, pair2);
      }

      // API Key field (primary first field for catalog/edit; third block for custom add)
      renderKeyWidget();
      if (!setupSnap.loading) checkKey();
      editorEl.append(keyFieldWrap);

      // Models FoldSection
      const discoverBtn = doc.createElement("button");
      discoverBtn.type = "button";
      discoverBtn.className = "rsi-models-btn-secondary is-sm";
      discoverBtn.dataset.action = "discover-models";

      const discoveryNotice = doc.createElement("p");
      discoveryNotice.className = "rsi-models-error";
      discoveryNotice.setAttribute("role", "status");
      discoveryNotice.hidden = true;

      const isFetchingThis = () => activeDiscovery?.owner === d && activeDiscovery.pending;
      updateDiscoverState = () => {
        const fetchingNow = isFetchingThis();
        const trimmedEndpoint = d.endpoint.trim();
        const hasEndpoint = trimmedEndpoint.length > 0;
        const hideOnUnconfiguredFirstRun = Boolean(
          config.firstRunSetup &&
          currentKeyStatus()?.availability.kind !== "configured" &&
          !secretInput.value.trim() &&
          trimmedEndpoint === DEFAULT_ENDPOINT_BY_KIND[d.provider],
        );
        discoverBtn.hidden = hideOnUnconfiguredFirstRun;
        discoverBtn.textContent = t(fetchingNow ? "settings.models.fetching" : "settings.models.discover");
        discoverBtn.disabled = busy || fetchingNow || !hasEndpoint;
        if (!hasEndpoint) discoverBtn.title = t("settings.models.fetchNeedsBaseUrl");
        else discoverBtn.removeAttribute("title");
        const noticeText = discoveryNoticeText?.owner === d ? discoveryNoticeText.text : "";
        discoveryNotice.textContent = noticeText;
        discoveryNotice.hidden = !noticeText;
      };
      updateDiscoverState();

      const modelsFold = createFoldSection(
        doc,
        {
          title: t("settings.models.modelsList"),
          open: isCustomAdd ? true : d.modelsOpen,
          collapsible: !isCustomAdd,
          actions: [discoverBtn],
          notice: discoveryNotice,
          onToggle: open => {
            d.modelsOpen = open;
          },
        },
        lifetime.signal,
      );

      const emptyModelsNote = doc.createElement("p");
      emptyModelsNote.className = "rsi-models-empty";
      emptyModelsNote.textContent = t("settings.models.modelsEmpty");

      const modelListEl = doc.createElement("div");
      modelListEl.className = "rsi-models-list";

      const addModelBtn = doc.createElement("button");
      addModelBtn.type = "button";
      addModelBtn.className = "rsi-models-add-model-btn";
      addModelBtn.dataset.action = "add-model-row";
      addModelBtn.disabled = busy;
      addModelBtn.append(icon(doc, "plus-sm"));
      addModelBtn.append(t("settings.models.addModelRow"));

      modelsFold.body.append(emptyModelsNote, modelListEl, addModelBtn);
      editorEl.append(modelsFold.section);

      // First-run setup implicitly selects the first conversation model.
      const defaultCb = config.firstRunSetup ? undefined : createStyledCheckbox(
        doc,
        {
          label: t("settings.models.setDefaultOnSave"),
          checked: d.setAsDefault,
          disabled: busy || d.rows.length === 0,
          id: "rsi-prov-set-default",
          onChange: checked => {
            d.setAsDefault = checked;
          },
        },
        lifetime.signal,
      );

      const dragState: { draggedIndex: number | null } = { draggedIndex: null };
      let rowsAbort: AbortController | undefined;
      lifetime.signal.addEventListener("abort", () => rowsAbort?.abort(), {once:true});
      const renderModelRows = (focusTarget?: { kind: "id" | "toggle"; index: number } | "add") => {
        rowsAbort?.abort();
        rowsAbort = new AbortController();
        modelListEl.replaceChildren();
        emptyModelsNote.hidden = d.rows.length > 0;
        if (defaultCb) {
          defaultCb.input.checked = d.setAsDefault;
          defaultCb.input.disabled = busy || d.rows.length === 0;
        }

        const allowEmptyModels = d.provider === "openai" && Boolean(d.baseDefinition?.config.image);
        d.rows.forEach((row, idx) => {
          const removable = d.rows.length > 1 || allowEmptyModels;
          const entryNode = mountModelRow(doc, d, row, idx, {
            disabled: busy,
            removable,
            signal: rowsAbort!.signal,
            protocolSelect: protoSelect,
            setupEndpoint: config.firstRunSetup && d.provider === "deepseek" ? epInput : undefined,
            onRemove: () => {
              d.rows.splice(idx, 1);
              if (!d.rows.length) d.setAsDefault = false;
              const nextIdx = Math.min(idx, d.rows.length - 1);
              if (nextIdx >= 0) {
                renderModelRows({ kind: d.rows[nextIdx]!.optionsOpen ? "id" : "toggle", index: nextIdx });
              } else {
                renderModelRows("add");
              }
            },
            onReorder: (from, to) => {
              const [moved] = d.rows.splice(from, 1);
              if (!moved) return;
              d.rows.splice(to, 0, moved);
              renderModelRows();
            },
            dragState,
          });
          modelListEl.append(entryNode);
        });

        if (focusTarget === "add") {
          addModelBtn.focus();
        } else if (focusTarget?.kind === "id") {
          modelListEl.querySelector<HTMLElement>(`#rsi-model-id-${focusTarget.index}`)?.focus();
        } else if (focusTarget?.kind === "toggle") {
          modelListEl.querySelector<HTMLElement>(`[data-action="toggle-model-row-${focusTarget.index}"]`)?.focus();
        }
      };

      addModelBtn.addEventListener("click", () => {
        d.rows.push(blankModelRow("", "128K", "8192", true));
        renderModelRows({ kind: "id", index: d.rows.length - 1 });
      }, listeners);

      discoverBtn.addEventListener("click", async () => {
        if (isFetchingThis() || busy || !d.endpoint.trim()) return;
        const transient = readKey();
        if (transient === undefined) return;
        abortDiscovery();
        discoveryNoticeText = null;
        const request = { provider: d.provider, endpoint: d.endpoint.trim(), slot: d.slot };
        const abort = new AbortController();
        const run = { owner: d, controller: abort, pending: true, dialog: undefined as HTMLDialogElement | undefined };
        activeDiscovery = run;
        liveAddModeSync?.();
        liveEditor?.syncDiscoveryUi();
        let found: DiscoveredModelWire[];
        try {
          found = await discoverModels(controller.setup, request, transient, abort.signal);
        } catch {
          if (!abort.signal.aborted && activeDiscovery === run) {
            discoveryNoticeText = { owner: d, text: t("settings.models.listFailed") };
          }
          return;
        } finally {
          run.pending = false;
          if (activeDiscovery === run) {
            liveAddModeSync?.();
            liveEditor?.syncDiscoveryUi();
          }
        }
        if (abort.signal.aborted || activeDiscovery !== run) return;
        if (!found.length) {
          discoveryNoticeText = { owner: d, text: t("settings.models.empty") };
          liveEditor?.syncDiscoveryUi();
          return;
        }
        run.dialog = openChooseModelsDialog(
          d,
          request,
          found,
          () => {
            if (liveEditor?.owner === d) liveEditor.renderModelRows();
            else opts.rerender();
          },
          () => (liveEditor?.owner === d ? liveEditor.discoverBtn : null),
        );
      }, listeners);

      liveEditor = {
        owner: d,
        renderKeyWidget,
        checkKey,
        renderModelRows: () => renderModelRows(),
        syncDiscoveryUi: () => updateDiscoverState?.(),
        discoverBtn,
      };
      renderModelRows();

      let retryMounted = false;
      const showRetry = () => {
        if (retryMounted) return;
        advFold.body.append(mountRetryPolicyEditor(doc, d, busy, lifetime.signal));
        retryMounted = true;
      };
      const advFold = createFoldSection(
        doc,
        {
          title: t("settings.models.advanced"),
          open: d.advancedOpen,
          collapsible: true,
          onToggle: open => {
            d.advancedOpen = open;
            if (open) showRetry();
          },
        },
        lifetime.signal,
      );

      if (isCustomAdd) {
        if (protocolOrPathField) advFold.body.append(protocolOrPathField);
      } else {
        const epPair = doc.createElement("div");
        epPair.className = "rsi-models-field-pair";
        epPair.append(makeField(doc, "rsi-prov-endpoint", t("settings.models.baseUrl"), epInput));
        if (protocolOrPathField) epPair.append(protocolOrPathField);
        advFold.body.append(epPair);

        if (config.providerInHeader) {
          const idPair = doc.createElement("div");
          idPair.className = "rsi-models-field-pair";
          idPair.append(
            makeField(doc, "rsi-prov-deployment", t("settings.models.deploymentName"), depInput),
            slotField,
          );
          advFold.body.append(idPair);
        } else {
          const idPair = doc.createElement("div");
          idPair.className = "rsi-models-field-pair";
          idPair.append(
            makeField(doc, "rsi-prov-family", t("settings.models.family"), makeFamilySelect()),
            makeField(doc, "rsi-prov-deployment", t("settings.models.deploymentName"), depInput),
          );
          advFold.body.append(idPair, slotField);
        }
      }

      if (d.advancedOpen) showRetry();
      editorEl.append(advFold.section);

      if (defaultCb) editorEl.append(defaultCb.label);

      // Sticky EditorFooter
      const footer = doc.createElement("div");
      footer.className = "rsi-models-editor-footer is-sticky";
      const notes = doc.createElement("div");
      notes.className = "rsi-models-editor-notes";
      if (errorText) {
        const err = doc.createElement("p");
        err.className = "rsi-models-error rsi-provider-error";
        err.setAttribute("role", "alert");
        err.tabIndex = -1;
        err.textContent = errorText;
        notes.append(err);
      }

      const actions = doc.createElement("div");
      actions.className = "rsi-models-editor-actions";
      const cancelBtn = doc.createElement("button");
      cancelBtn.type = "button";
      cancelBtn.className = "rsi-models-btn-secondary";
      cancelBtn.dataset.action = "cancel-provider";
      cancelBtn.disabled = busy;
      cancelBtn.textContent = t("settings.cancel");
      cancelBtn.addEventListener("click", config.onCancel, listeners);

      const submitBtn = doc.createElement("button");
      submitBtn.type = "button";
      submitBtn.className = "rsi-models-btn-primary";
      submitBtn.dataset.action = "save-provider";
      submitBtn.disabled = busy;
      submitBtn.textContent = t(savingDraft === d ? config.submitBusyLabelKey : config.submitLabelKey);

      submitBtn.addEventListener("click", () => {
        if (busy) return;
        const key = readKey();
        if (key === undefined) return;
        void (async () => {
          localValidationError = null;
          savedDeployment = null;
          const providers = controller.setup.store.getSnapshot().providersSnapshot;
          const built =
            providers?.desired_revision === d.openedAt
              ? buildValidatedProviderDefinition(d)
              : { error: t("settings.models.conflict") };
          if ("error" in built) {
            localValidationError = built.error;
            if ("section" in built) {
              if (built.section === "advanced" || built.section === "retry") d.advancedOpen = true;
              if (built.section === "models") {
                d.modelsOpen = true;
                if (typeof built.rowIndex === "number" && d.rows[built.rowIndex]) {
                  d.rows[built.rowIndex]!.optionsOpen = true;
                }
              }
              if (built.backoff) d.retry.backoffOpen = true;
            }
            opts.rerender();
            panel.querySelector<HTMLElement>(".rsi-provider-error")?.focus();
            return;
          }

          if (!key && !d.pendingKeyRemoval && !d.setAsDefault &&
              providers?.applied_revision === d.openedAt && !providers.applying && !providers.diagnostic &&
              sameConfigurationValue(d.baseDefinition, built.definition)) {
            config.onCancel();
            return;
          }
          abortDiscovery();
          savingDraft = d;
          const shouldClearKey = d.pendingKeyRemoval && !key;
          const slot = d.slot;
          const model = { deployment: built.definition.config.deployment, model: built.firstModelId };
          const setDefault = d.setAsDefault;
          secretInput.value = "";
          d.keyRevealed = false;
          opts.rerender();

          let completed = false;
          try {
            const saved = await saveProviderDeployment(
              controller.setup, built.definition,
              d.openedAt,
              d.baseDefinition?.config.deployment ?? null,
            );
            if (!saved) return;
            const stillCurrent = () => {
              const current = controller.setup.store.getSnapshot();
              if (!current.allowed) return;
              if (current.providersSnapshot?.desired_revision === saved.desired_revision) return current;
              if (activeDraft() === d) localValidationError = t("settings.models.conflict");
            };
            const applied = stillCurrent();
            if (!applied) return;
            d.openedAt = saved.desired_revision;
            d.baseDefinition = built.definition;

            if (key || shouldClearKey) {
              // A status read can finish while the deployment is being saved.
              const status = currentKeyStatus(applied);
              if (status?.editable === false) {
                controller.setup.pushReceipt(key ? "credential-set" : "credential-unset", "failed",
                  ["settings.models.keyBlocked", {slot: `${d.provider}/${slot}`}]);
                return;
              }
              if (key) {
                if (!await saveCredential(controller.setup, d.provider, slot, key)) return;
              } else if (status && !hasStoredFileOrKeyringKey(status)) {
                controller.setup.pushReceipt("credential-unset", "confirmed",
                  ["settings.models.keyAbsent", {slot: `${d.provider}/${slot}`}]);
              } else if (!await unsetCredential(controller.setup, d.provider, slot)) return;
              d.pendingKeyRemoval = false;
            }

            if (!stillCurrent() || saved.applying ||
                saved.applied_revision !== saved.desired_revision || saved.diagnostic) {
              return;
            }
            if (setDefault && built.firstModelId) {
              const current = controller.setup.store.getSnapshot().defaultModel;
              if (current?.deployment !== model.deployment || current.model !== model.model) {
                if (!(await controller.setup.setDefaultConversationModel(model, null))) return;
              }
            }

            completed = true;
            savingDraft = null;
            config.onSaved(built.definition.config.deployment);
          } finally {
            const wasSaving = savingDraft === d;
            if (wasSaving) savingDraft = null;
            if (wasSaving && !completed) {
              opts.rerender();
              if (activeDraft() === d) {
                livePanel?.querySelector<HTMLElement>(".rsi-provider-error")?.focus();
              }
            }
          }
        })();
      }, listeners);

      actions.append(cancelBtn, submitBtn);
      footer.append(notes, actions);
      editorEl.append(footer);
      return editorEl;
    };

    const makeEditorConfig = (options: {
      hideTitle: boolean;
      providerInHeader?: boolean;
      firstRunSetup?: boolean;
      customCreate?: boolean;
      close: () => void;
      onCancel: () => void;
      replaceDraft: (next: ProviderEditorDraft) => void;
    }) => ({
      hideTitle: options.hideTitle,
      providerInHeader: options.providerInHeader,
      firstRunSetup: options.firstRunSetup,
      submitLabelKey: (options.customCreate ? "settings.models.create" : "settings.models.apply") as
        | "settings.models.apply"
        | "settings.models.create",
      submitBusyLabelKey: (options.customCreate ? "settings.models.creating" : "settings.models.applying") as
        | "settings.models.applying"
        | "settings.models.creating",
      onCancel: options.onCancel,
      onSaved: (deployment: string) => {
        options.close();
        savedDeployment = deployment;
        opts.rerender();
      },
      replaceDraft: options.replaceDraft,
    });

    // Configured provider rows list
    const rowsList = doc.createElement("ul");
    rowsList.className = "rsi-models-rows";

    const cards: {
      card: HTMLElement;
      entry: ManagedProviderWire;
      identity: HTMLElement;
      key: string;
      availability?: CredentialStatusWire["availability"];
      badge?: HTMLElement;
      outlet?: SlotOutletController;
    }[] = [];

    if (showingFirstRunSetup && rowDraft) {
      const setupItem = doc.createElement("li");
      setupItem.className = "rsi-models-setup-card";
      const currentSetupDraft = rowDraft;
      setupItem.append(
        mountEditor(
          currentSetupDraft,
          makeEditorConfig({
            hideTitle: false,
            firstRunSetup: true,
            close: closeRowDraft,
            onCancel: () => {
              dismissedSetup = true;
              closeRowDraft();
              opts.rerender();
            },
            replaceDraft: next => {
              rowDraft = next;
            },
          }),
        ),
      );
      rowsList.append(setupItem);
    } else {
      for (const entry of deployments) {
        const depName = entry.config.deployment;
        const key = credentialMapKey(entry.provider, providerSlot(entry));
        const open =
          setupSnap.allowed &&
          !addOpen &&
          rowDraft !== null &&
          rowDraft.baseDefinition?.config.deployment === depName;

        const li = doc.createElement("li");
        li.className = open ? "rsi-models-row-card is-open" : "rsi-models-row-card";
        li.dataset.deployment = depName;

        const rowHead = doc.createElement("div");
        rowHead.className = "rsi-models-row-head";

        const identity = doc.createElement("span");
        identity.className = "rsi-models-row-identity";
        const nameEl = doc.createElement("span");
        nameEl.className = "rsi-models-row-name";
        nameEl.textContent = depName;
        identity.append(nameEl);

        if (open && depName !== entry.provider) {
          const routeEl = doc.createElement("span");
          routeEl.className = "rsi-models-editor-route";
          routeEl.textContent = entry.provider;
          identity.append(routeEl);
        } else if (entry.provider === "openai-compatible" || depName !== entry.provider) {
          const tagEl = doc.createElement("span");
          tagEl.className = "rsi-models-row-tag";
          tagEl.textContent = providerDisplayTag(entry.provider);
          identity.append(tagEl);
        }

        const endpointUrl = typeof entry.config.endpoint === "string" ? entry.config.endpoint.trim() : "";
        if (!open && endpointUrl) {
          const endpointEl = doc.createElement("span");
          endpointEl.className = "rsi-models-row-endpoint";
          endpointEl.textContent = endpointUrl;
          endpointEl.title = endpointUrl;
          identity.append(endpointEl);
        }

        const tail = doc.createElement("div");
        tail.className = "rsi-models-row-tail";

        if (setupSnap.allowed && revision !== undefined) {
          // Discreet balance check (inline, zero extra height until clicked)
          const quota = doc.createElement("div");
          quota.className = "rsi-provider-quota";
          const check = doc.createElement("button");
          check.type = "button";
          check.className = "rsi-models-btn-ghost is-sm";
          check.dataset.action = "check-quota";
          check.textContent = t("quota.check");
          const result = doc.createElement("span");
          result.className = "rsi-models-quota-status";
          result.setAttribute("role", "status");
          check.addEventListener("click", async () => {
            if (check.hasAttribute("aria-busy")) return;
            check.setAttribute("aria-busy", "true");
            result.textContent = t("quota.loading");
            try {
              const reading = await readProviderQuota(controller.setup, depName, revision, lifetime.signal);
              if (lifetime.signal.aborted) return;
              if (reading.status === "available") {
                const amount = reading.balances.map(b => `${b.remaining} ${b.unit}`).join(" · ");
                result.textContent = t(reading.sufficient ? "quota.available" : "quota.low", { amount });
              } else {
                result.textContent = t(`quota.${reading.status}`);
              }
            } catch {
              if (!lifetime.signal.aborted) result.textContent = t("quota.unavailable");
            } finally {
              check.removeAttribute("aria-busy");
            }
          }, listeners);
          quota.append(check, result);
          tail.append(quota);

          const actions = doc.createElement("span");
          actions.className = "rsi-models-row-actions";

          if (!open) {
            const editBtn = doc.createElement("button");
            editBtn.type = "button";
            editBtn.className = "rsi-models-btn-secondary";
            editBtn.dataset.action = `edit-provider-${depName}`;
            editBtn.setAttribute("aria-label", t("settings.models.editProvider", { provider: depName }));
            editBtn.disabled = Boolean(setupSnap.busyOperation);
            editBtn.textContent = t("settings.models.edit");
            editBtn.addEventListener("click", () => {
              savedDeployment = null;
              if (addOpen) closeAddCard();
              if (rowDraft) closeRowDraft();
              rowDraft = editProviderDraft(entry, revision);
              opts.rerender();
              const cardEl = panel.querySelector<HTMLElement>(
                `[data-deployment="${CSS.escape(depName)}"] [data-section="provider-editor"]`,
              );
              const firstControl = cardEl?.querySelector<HTMLElement>(
                '#rsi-prov-secret:not([disabled]), [data-action="replace-credential"]:not([disabled]), [data-action="discover-models"]:not([disabled])',
              );
              firstControl?.focus();
            }, listeners);
            actions.append(editBtn);
          }

          const delBtn = doc.createElement("button");
          delBtn.type = "button";
          delBtn.className = "rsi-models-btn-danger";
          delBtn.dataset.action = `remove-provider-${depName}`;
          delBtn.setAttribute("aria-label", t("settings.models.removeProvider", { provider: depName }));
          delBtn.disabled = Boolean(setupSnap.busyOperation);
          delBtn.textContent = t("settings.models.remove");
          delBtn.addEventListener("click", () => {
            savedDeployment = null;
            const status = setupSnap.credentialByKey[key];
            const removesCred = status?.editable === true && hasStoredFileOrKeyringKey(status) &&
              isExclusiveCredential(deployments, entry);
            openDeleteDialog(entry, revision, removesCred, delBtn);
          }, listeners);
          actions.append(delBtn);

          tail.append(actions);
        }

        rowHead.append(identity, tail);
        li.append(rowHead);

        cards.push({ card: li, entry, identity, key });

        if (open && rowDraft) {
          const activeRowDraft = rowDraft;
          li.append(
            mountEditor(
              activeRowDraft,
              makeEditorConfig({
                hideTitle: true,
                close: closeRowDraft,
                onCancel: () => {
                  closeRowDraft();
                  opts.rerender();
                  panel
                    .querySelector<HTMLElement>(`[data-action="${CSS.escape(`edit-provider-${depName}`)}"]`)
                    ?.focus();
                },
                replaceDraft: next => {
                  rowDraft = next;
                },
              }),
            ),
          );
        }

        rowsList.append(li);
      }
    }

    if (rowsList.childElementCount > 0) {
      section.append(rowsList);
    }

    // Plugin slot: settings.models.provider-card
    const extras = handles["settings.models.provider-card"];
    const focusCard = (card: HTMLElement) => {
      const target =
        card.querySelector<HTMLElement>('[data-action^="edit-provider-"]') ??
        card.querySelector<HTMLElement>('[data-action^="remove-provider-"]');
      if (target) target.focus();
      else opts.focusSelectedTab();
    };
    const syncCards = createSlotRefresh(() => {
      const items = extras && slots.contributionsFor(extras.name);
      for (const row of cards) {
        const { entry, card, outlet } = row;
        const availability = setupSnap.credentialByKey[row.key]?.availability;
        const keyConfigured = availability?.kind === "configured";
        const changed = keyConfigured !== (row.availability?.kind === "configured");
        if (row.availability !== availability) {
          row.availability = availability;
          row.badge?.remove();
          row.badge = credentialBadge(doc, availability);
          if (row.badge) row.identity.append(row.badge);
        }
        if (!extras) continue;
        const entryKey = PROVIDER_OWNER_BY_KIND[entry.provider];
        if (!items?.some(item => item.key === entryKey)) {
          if (!outlet) continue;
          if (outlet.element.contains(doc.activeElement)) focusCard(card);
          delete row.outlet;
          outlet.dispose();
          outlet.element.remove();
        } else if (!outlet || changed) {
          const props = {
            provider: { id: entry.config.deployment, kind: entry.provider },
            configured: true,
            keyConfigured,
          };
          if (outlet) {
            outlet.update({props});
            continue;
          }
          const area = doc.createElement("div");
          const editorChild = card.querySelector('[data-section="provider-editor"]');
          if (editorChild) editorChild.before(area);
          else card.append(area);
          row.outlet = extras.mountOutlet(area, {
            entryKey,
            focusOnRemoval: () => focusCard(card),
            props,
          });
        }
      }
    });
    const unsubscribeCards = cards.length && extras ? slots.subscribe(extras.name, syncCards) : undefined;
    if (cards.length) syncCards();

    // Add provider block (full-width dashed button or dual-mode SegmentedControl card)
    if (setupSnap.allowed && revision !== undefined) {
      const addBlock = doc.createElement("div");
      addBlock.className = "rsi-models-add-block";

      if (addOpen) {
        const addCard = doc.createElement("div");
        addCard.className = "rsi-models-add-card";

        const addModes = doc.createElement("div");
        addModes.className = "rsi-models-add-modes";

        const seg = doc.createElement("div");
        seg.className = "rsi-segmented-control";
        seg.setAttribute("role", "tablist");
        seg.setAttribute("aria-label", t("settings.models.addMode"));
        seg.style.setProperty("--rsi-segment-count", "2");
        seg.style.setProperty("--rsi-segment-index", addMode === "catalog" ? "0" : "1");

        const indicator = doc.createElement("span");
        indicator.className = "rsi-segmented-indicator";
        indicator.setAttribute("aria-hidden", "true");
        seg.append(indicator);

        const makeModeTab = (mode: AddMode, labelKey: string, extraAction?: string) => {
          const tab = doc.createElement("button");
          tab.type = "button";
          tab.className = "rsi-segmented-tab";
          tab.setAttribute("role", "tab");
          tab.id = `rsi-add-mode-${mode}`;
          tab.setAttribute("aria-selected", String(addMode === mode));
          tab.setAttribute("aria-controls", `rsi-add-mode-${mode}-panel`);
          tab.tabIndex = addMode === mode ? 0 : -1;
          tab.dataset.addMode = mode;
          if (extraAction) tab.dataset.action = extraAction;
          tab.textContent = t(labelKey);
          tab.addEventListener("click", () => {
            if (tab.disabled || addMode === mode) return;
            localValidationError = null;
            addMode = mode;
            if (mode === "catalog" && !catalogDraft) {
              catalogDraft = newProviderDraft("deepseek", revision, deployments, firstSetup);
            } else if (mode === "custom" && !customDraft) {
              customDraft = newProviderDraft("openai", revision, deployments, firstSetup, {
                customRoute: true,
              });
            }
            opts.rerender();
          }, listeners);
          return tab;
        };

        const catalogTab = makeModeTab("catalog", "settings.models.addCatalog");
        const customTab = makeModeTab("custom", "settings.models.addCustom", "add-custom-route");
        seg.append(catalogTab, customTab);

        seg.addEventListener("keydown", event => {
          if (catalogTab.disabled) return;
          if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
          event.preventDefault();
          const nextMode: AddMode =
            event.key === "Home"
              ? "catalog"
              : event.key === "End"
                ? "custom"
                : addMode === "catalog"
                  ? "custom"
                  : "catalog";
          if (nextMode !== addMode) {
            const targetTab = nextMode === "catalog" ? catalogTab : customTab;
            targetTab.click();
            queueMicrotask(() => {
              panel.querySelector<HTMLElement>(`#rsi-add-mode-${nextMode}`)?.focus();
            });
          }
        }, listeners);

        const modeHint = doc.createElement("p");
        modeHint.className = "rsi-models-hint";
        modeHint.textContent = t(
          addMode === "catalog" ? "settings.models.addCatalogHint" : "settings.models.addCustomHint",
        );

        addModes.append(seg, modeHint);
        addCard.append(addModes);

        let providerSelectEl: HTMLSelectElement | undefined;
        const syncAddModeLock = () => {
          const locked = Boolean(controller.setup.store.getSnapshot().busyOperation || savingDraft || activeDiscovery?.pending);
          catalogTab.disabled = locked;
          customTab.disabled = locked;
          if (providerSelectEl) providerSelectEl.disabled = locked;
        };
        liveAddModeSync = syncAddModeLock;

        // Catalog panel (role="tabpanel")
        const catalogPanel = doc.createElement("div");
        catalogPanel.id = "rsi-add-mode-catalog-panel";
        catalogPanel.className = "rsi-models-add-panel";
        catalogPanel.setAttribute("role", "tabpanel");
        catalogPanel.setAttribute("aria-labelledby", "rsi-add-mode-catalog");
        catalogPanel.hidden = addMode !== "catalog";

        if (addMode === "catalog") {
          catalogDraft ??= newProviderDraft("deepseek", revision, deployments, firstSetup);
          const activeCatalogDraft = catalogDraft;

          const providerSelect = doc.createElement("select");
          providerSelectEl = providerSelect;
          providerSelect.className = "rsi-models-input rsi-models-select";
          for (const [val, label] of PROVIDER_FAMILY_CHOICES) {
            const opt = doc.createElement("option");
            opt.value = val;
            opt.textContent = label;
            opt.selected = activeCatalogDraft.provider === val;
            providerSelect.append(opt);
          }
          providerSelect.addEventListener("change", () => {
            switchProviderOnDraft(activeCatalogDraft, providerSelect.value as ProviderKind, next => {
              catalogDraft = next;
            });
          }, listeners);

          catalogPanel.append(
            makeField(doc, "rsi-prov-family", t("settings.models.provider"), providerSelect),
            mountEditor(
              activeCatalogDraft,
              makeEditorConfig({
                hideTitle: true,
                providerInHeader: true,
                close: closeAddCard,
                onCancel: () => {
                  closeAddCard();
                  opts.rerender();
                  panel.querySelector<HTMLElement>('[data-action="add-provider"]')?.focus();
                },
                replaceDraft: next => {
                  catalogDraft = next;
                },
              }),
            ),
          );
        }

        // Custom panel (role="tabpanel")
        const customPanel = doc.createElement("div");
        customPanel.id = "rsi-add-mode-custom-panel";
        customPanel.className = "rsi-models-add-panel";
        customPanel.setAttribute("role", "tabpanel");
        customPanel.setAttribute("aria-labelledby", "rsi-add-mode-custom");
        customPanel.hidden = addMode !== "custom";

        if (addMode === "custom") {
          customDraft ??= newProviderDraft("openai", revision, deployments, firstSetup, {
            customRoute: true,
          });
          const activeCustomDraft = customDraft;
          customPanel.append(
            mountEditor(
              activeCustomDraft,
              makeEditorConfig({
                hideTitle: true,
                customCreate: true,
                close: closeAddCard,
                onCancel: () => {
                  closeAddCard();
                  opts.rerender();
                  panel.querySelector<HTMLElement>('[data-action="add-provider"]')?.focus();
                },
                replaceDraft: next => {
                  customDraft = next;
                },
              }),
            ),
          );
        }

        syncAddModeLock();
        addCard.append(catalogPanel, customPanel);
        addBlock.append(addCard);
      } else {
        const addActions = doc.createElement("div");
        addActions.className = "rsi-models-add-actions";
        const addBtn = doc.createElement("button");
        addBtn.type = "button";
        addBtn.className = "rsi-models-add-btn";
        addBtn.dataset.action = "add-provider";
        addBtn.disabled = Boolean(setupSnap.busyOperation);
        addBtn.append(icon(doc, "plus-sm"));
        addBtn.append(t("settings.models.addProvider"));
        addBtn.addEventListener("click", () => {
          savedDeployment = null;
          if (rowDraft) closeRowDraft();
          addOpen = true;
          addMode = "catalog";
          catalogDraft = newProviderDraft("deepseek", revision, deployments, firstSetup);
          customDraft = null;
          opts.rerender();
          panel.querySelector<HTMLElement>("#rsi-add-mode-catalog")?.focus();
        }, listeners);
        addActions.append(addBtn);
        addBlock.append(addActions);
      }

      section.append(addBlock);
    }

    // Operation receipts (compact caption lines preserving localization visibility)
    if (setupSnap.receipts.length > 0) {
      const recBox = doc.createElement("div");
      recBox.className = "rsi-receipt-list rsi-models-receipts";
      for (const rec of setupSnap.receipts) {
        const item = doc.createElement("div");
        item.className = `rsi-receipt is-${rec.outcome}`;
        item.textContent =
          typeof rec.message === "string"
            ? `${t(`settings.operation.${rec.operation}`)} · ${rec.message}`
            : setupMessage(rec.message);
        recBox.append(item);
      }
      section.append(recBox);
    }

    panel.append(section);

    const stopSetup = controller.setup.store.subscribe(() => {
      if (lifetime.signal.aborted) return;
      const next = controller.setup.store.getSnapshot();
      if (next.allowed !== setupSnap.allowed || (!next.allowed && next.loading !== setupSnap.loading) ||
          next.busyOperation !== setupSnap.busyOperation || next.lastDiagnostic !== setupSnap.lastDiagnostic ||
          !sameProviderPage(next.providersSnapshot, setupSnap.providersSnapshot) ||
          next.receipts !== setupSnap.receipts ||
          firstSetup !== (deployments.length === 0 && !next.defaultModel)) {
        return opts.rerender();
      }
      const previous = setupSnap;
      setupSnap = next;
      syncDefault(next);
      if (previous.credentialByKey !== next.credentialByKey) {
        syncCards();
        liveEditor?.renderKeyWidget();
      }
      if (previous.loading && !next.loading) liveEditor?.checkKey();
    });

    return (leaving: boolean) => {
      stopSetup();
      livePanel = null;
      liveEditor = null;
      liveAddModeSync = null;
      lifetime.abort();
      unsubscribeCards?.();
      for (const row of cards) row.outlet?.dispose();

      if (leaving || !controller.setup.store.getSnapshot().allowed) {
        abortDiscovery();
        closeDeleteDialog(false);
        wipeDraftSecret(rowDraft);
        wipeDraftSecret(catalogDraft);
        wipeDraftSecret(customDraft);
      } else if (activeDiscovery && activeDiscovery.owner !== activeDraft()) {
        abortDiscovery();
      }
    };
  }

  return {
    render,
    mountAuxiliary(panel) { return mountAuxiliaryModels(panel,controller); },
    resetOnClose() {
      abortDiscovery();
      closeDeleteDialog(false);
      wipeDraftSecret(rowDraft);
      rowDraft = null;
      closeAddCard();
      dismissedSetup = false;
      localValidationError = null;
      savedDeployment = null;
      savingDraft = null;
    },
    clearValidation() {
      localValidationError = null;
    },
    hasOpenSubModal() {
      return Boolean(
        (deleteModal && deleteModal.dialog.open) ||
        (activeDiscovery?.dialog && activeDiscovery.dialog.open),
      );
    },
    closeTopSubModal() {
      if (deleteModal && deleteModal.dialog.open) {
        if (!deleteModal.deleting) closeDeleteDialog(true);
        return true;
      }
      if (activeDiscovery?.dialog && activeDiscovery.dialog.open) {
        abortDiscovery();
        liveEditor?.discoverBtn.focus();
        return true;
      }
      return false;
    },
  };
}
