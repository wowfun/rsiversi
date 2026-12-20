import { t } from "../kernel/i18n.ts";
import {
  DEFAULT_ENDPOINT_BY_KIND,
  PROVIDER_OWNER_BY_KIND,
  formatCapacity,
  parseCapacity,
  providerSlot,
  supplementDiscoveredModel,
  type CredentialStatusWire,
  type DiscoveredModelWire,
  type EffortValuesWire,
  type LanguageModelLimitsWire,
  type ManagedProviderWire,
  type ProviderKind,
  type ReasoningEffortProfileWire,
  type RetryPolicyWire,
} from "../models/setup-store.ts";

export type ImageInputDraft = "inherit" | "enabled" | "disabled";
export type ReasoningModeDraft = "inherit" | "none" | "custom";
export type RetryModeDraft = "inherit" | "disabled" | "custom";

export interface ReasoningLevelDraft {
  level: string;
  apiValue: string;
  useProtocolDisable: boolean;
}

export interface ModelReasoningDraft {
  mode: ReasoningModeDraft;
  levels: ReasoningLevelDraft[];
  defaultLevel: string | null;
}

export interface ModelRowDraft {
  sourceId: string | null;
  id: string;
  contextText: string;
  outputText: string;
  imageInput: ImageInputDraft;
  reasoning: ModelReasoningDraft;
  defaultOutputTokens?: number;
  optionsOpen: boolean;
}

export interface RetryDraft {
  mode: RetryModeDraft;
  maxRetriesText: string;
  initialDelayText: string;
  maxDelayText: string;
  jitterText: string;
  allowRegeneration: boolean;
  kinds: string[];
  open: boolean;
}

export interface ProviderEditorDraft {
  openedAt: string;
  keyField?: HTMLInputElement;
  lookup?: { slot: string; status: CredentialStatusWire | undefined };
  baseDefinition: ManagedProviderWire | null;
  provider: ProviderKind;
  customRoute: boolean;
  deployment: string;
  endpoint: string;
  slot: string;
  deepseekProtocol: "chat-completions" | "responses";
  requestPath: string;
  rows: ModelRowDraft[];
  retry: RetryDraft;
  setAsDefault: boolean;
}

export const DEEPSEEK_LEVELS = ["off", "low", "high", "max"] as const;
export const CONFIGURABLE_LEVELS = ["off", "minimal", "low", "medium", "high", "xhigh", "max"] as const;
export const RETRY_KINDS = [
  "rate_limited",
  "server",
  "timeout",
  "transport",
  "empty_response",
  "output_validation",
  "protocol",
  "dispatch_uncertain",
  "quota",
] as const;

const DEEPSEEK_DEFAULT_RETRY: RetryPolicyWire = {
  max_retries: 5,
  retryable_kinds: ["rate_limited", "server", "timeout", "transport", "empty_response"],
  initial_delay_ms: 500,
  max_delay_ms: 10_000,
  jitter_per_mille: 100,
  allow_language_regeneration: true,
};

const GENERIC_DEFAULT_RETRY: RetryPolicyWire = {
  max_retries: 2,
  retryable_kinds: ["rate_limited", "server", "timeout", "transport", "output_validation"],
  initial_delay_ms: 500,
  max_delay_ms: 10_000,
  jitter_per_mille: 100,
  allow_language_regeneration: false,
};

const EFFORT_ID_PATTERN = /^[A-Za-z0-9_-]{1,32}$/;
const WIRE_ID_PATTERN = /^[!-~]{1,248}$/;
const STRICT_INT_PATTERN = /^\d+$/;

export function defaultRetryPolicy(provider: ProviderKind): RetryPolicyWire {
  return provider === "deepseek" ? DEEPSEEK_DEFAULT_RETRY : GENERIC_DEFAULT_RETRY;
}

export function isValidRequestPath(path: string, endpoint: string): boolean {
  if (!path.startsWith("/") || path.length > 1_024 || path.includes("?") || path.includes("#")) return false;
  if (!/^[\x21-\x7e]+$/.test(path)) return false;
  try {
    new URL(path, endpoint);
    return true;
  } catch {
    return false;
  }
}

export function inheritedImagesForModel(
  provider: ProviderKind,
  modelId: string,
  baseCfg?: ManagedProviderWire["config"],
): boolean {
  if (provider === "deepseek") return modelId.trim() === "deepseek-flash";
  if (provider === "openai") return true;
  return baseCfg?.allow_image_input === true;
}

export function deepseekFixedMapping(
  protocol: "chat-completions" | "responses",
  level: string,
): string {
  if (level !== "off") return level;
  return protocol === "responses" ? "none" : t("settings.models.reasoningOmitted");
}

function emptyReasoningDraft(): ModelReasoningDraft {
  return { mode: "inherit", levels: [], defaultLevel: null };
}

function emptyRetryDraft(provider: ProviderKind): RetryDraft {
  const base = defaultRetryPolicy(provider);
  return {
    mode: "inherit",
    maxRetriesText: String(base.max_retries),
    initialDelayText: String(base.initial_delay_ms),
    maxDelayText: String(base.max_delay_ms),
    jitterText: String(base.jitter_per_mille),
    allowRegeneration: base.allow_language_regeneration,
    kinds: [...base.retryable_kinds],
    open: false,
  };
}

function readRetryDraft(provider: ProviderKind, raw: unknown): RetryDraft {
  const base = emptyRetryDraft(provider);
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return base;
  const policy = raw as Partial<RetryPolicyWire>;
  const kinds = Array.isArray(policy.retryable_kinds)
    ? policy.retryable_kinds.filter((item): item is string => typeof item === "string")
    : base.kinds;
  const maxRetries = typeof policy.max_retries === "number" && Number.isInteger(policy.max_retries)
    ? policy.max_retries : defaultRetryPolicy(provider).max_retries;
  return {
    mode: maxRetries === 0 ? "disabled" : "custom",
    maxRetriesText: String(maxRetries === 0 ? defaultRetryPolicy(provider).max_retries : maxRetries),
    initialDelayText: String(policy.initial_delay_ms ?? base.initialDelayText),
    maxDelayText: String(policy.max_delay_ms ?? base.maxDelayText),
    jitterText: String(policy.jitter_per_mille ?? base.jitterText),
    allowRegeneration: policy.allow_language_regeneration === true,
    kinds: kinds.length > 0 ? [...new Set(kinds)] : base.kinds,
    open: false,
  };
}

function readModelReasoning(
  provider: ProviderKind,
  profile: ReasoningEffortProfileWire | undefined,
  wireMap: Record<string, string | null> | undefined,
): ModelReasoningDraft {
  if (!profile) return emptyReasoningDraft();
  const supported = Array.isArray(profile.supported)
    ? profile.supported.filter((level): level is string => typeof level === "string")
    : [];
  if (supported.length === 0) {
    return { mode: "none", levels: [], defaultLevel: null };
  }
  const configurable = provider !== "deepseek";
  const levels: ReasoningLevelDraft[] = supported.map(level => {
    const hasWire = configurable && wireMap !== undefined && Object.hasOwn(wireMap, level);
    const rawWire = hasWire ? wireMap[level] : undefined;
    if (level === "off") {
      if (hasWire && rawWire === null) {
        return { level, apiValue: "", useProtocolDisable: true };
      }
      if (hasWire && typeof rawWire === "string") {
        return { level, apiValue: rawWire, useProtocolDisable: false };
      }
      // On generic routes, absent reasoning_values.off sends literal "off".
      return { level, apiValue: "off", useProtocolDisable: false };
    }
    return {
      level,
      apiValue: hasWire && typeof rawWire === "string" ? rawWire : "",
      useProtocolDisable: false,
    };
  });
  const defaultLevel = typeof profile.default === "string" && supported.includes(profile.default)
    ? profile.default : null;
  return { mode: "custom", levels, defaultLevel };
}

export function blankModelRow(id = "", contextText = "128K", outputText = "8192"): ModelRowDraft {
  return {
    sourceId: null,
    id,
    contextText,
    outputText,
    imageInput: "inherit",
    reasoning: emptyReasoningDraft(),
    optionsOpen: false,
  };
}

export function discoveredModelRow(model: DiscoveredModelWire): ModelRowDraft {
  const context = model.context_window_tokens ?? 128_000;
  const output = model.max_output_tokens ?? 8_192;
  return blankModelRow(
    model.id,
    formatCapacity(context),
    formatCapacity(output < context ? output : Math.min(4_096, context - 1)),
  );
}

export function editProviderDraft(entry: ManagedProviderWire, openedAt: string): ProviderEditorDraft {
  const cfg = entry.config;
  const models = (cfg.language_models ?? {}) as Record<string, LanguageModelLimitsWire>;
  const efforts = (cfg.reasoning_efforts ?? {}) as Record<string, ReasoningEffortProfileWire>;
  const images = (cfg.image_input ?? {}) as Record<string, boolean>;
  const values = (cfg.reasoning_values ?? {}) as EffortValuesWire;
  const defaultOutputs = (cfg.default_output_tokens ?? {}) as Record<string, number>;
  const requestPath = entry.provider === "openai-compatible"
    ? (typeof cfg.path === "string" ? cfg.path : "/v1/chat/completions")
    : entry.provider === "openai"
      ? (typeof cfg.path === "string" ? cfg.path : "")
      : "";
  return {
    openedAt,
    baseDefinition: entry,
    provider: entry.provider,
    customRoute: false,
    deployment: cfg.deployment,
    endpoint: String(cfg.endpoint),
    slot: providerSlot(entry),
    deepseekProtocol: cfg.protocol === "chat-completions" ? "chat-completions" : "responses",
    requestPath,
    rows: Object.entries(models).map(([id, limits]) => {
      const hasImage = Object.hasOwn(images, id);
      const imageInput: ImageInputDraft = !hasImage ? "inherit" : images[id] ? "enabled" : "disabled";
      const hasEffort = Object.hasOwn(efforts, id);
      const hasDefaultOut = Object.hasOwn(defaultOutputs, id) && typeof defaultOutputs[id] === "number";
      return {
        sourceId: id,
        id,
        contextText: formatCapacity(limits.context_window_tokens),
        outputText: formatCapacity(limits.max_output_reserve_tokens),
        imageInput,
        reasoning: readModelReasoning(
          entry.provider,
          hasEffort ? efforts[id] : undefined,
          Object.hasOwn(values, id) ? values[id] : undefined,
        ),
        ...(hasDefaultOut ? { defaultOutputTokens: defaultOutputs[id] } : {}),
        optionsOpen: false,
      };
    }),
    retry: readRetryDraft(entry.provider, cfg.retry_policy),
    setAsDefault: false,
  };
}

export function newProviderDraft(
  provider: ProviderKind,
  openedAt: string,
  deployments: ManagedProviderWire[],
  setAsDefault: boolean,
  options?: { customRoute?: boolean },
): ProviderEditorDraft {
  const customRoute = options?.customRoute === true;
  const stem = customRoute ? "custom" : provider === "openai-compatible" ? "compatible" : provider;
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
  const row = customRoute
    ? blankModelRow("", "128K", "8192")
    : provider === "deepseek"
      ? blankModelRow("deepseek-flash", "1M", "384K")
      : provider === "openai"
        ? blankModelRow("gpt-5-mini", "400K", "128K")
        : blankModelRow("", "128K", "8192");
  return {
    openedAt,
    provider,
    customRoute,
    deployment,
    setAsDefault,
    baseDefinition: null,
    slot: sameFamily || customRoute ? deployment : "default",
    endpoint: customRoute ? "" : DEFAULT_ENDPOINT_BY_KIND[provider],
    deepseekProtocol: "responses",
    requestPath: provider === "openai-compatible" ? "/v1/chat/completions" : "",
    rows: [row],
    retry: emptyRetryDraft(provider),
  };
}

export function switchCustomRouteProtocol(
  prior: ProviderEditorDraft,
  nextProvider: "openai" | "openai-compatible",
): ProviderEditorDraft {
  const pathTrim = prior.requestPath.trim();
  const nextPath = nextProvider === "openai-compatible"
    ? (!pathTrim || pathTrim === "/v1/responses" ? "/v1/chat/completions" : prior.requestPath)
    : (pathTrim === "/v1/chat/completions" ? "" : prior.requestPath);
  return {
    ...prior,
    provider: nextProvider,
    requestPath: nextPath,
    keyField: prior.keyField,
    lookup: undefined,
  };
}

function parseStrictInt(text: string): number {
  const trimmed = text.trim();
  if (!STRICT_INT_PATTERN.test(trimmed)) return Number.NaN;
  const value = Number(trimmed);
  return Number.isSafeInteger(value) ? value : Number.NaN;
}

export function buildValidatedProviderDefinition(
  d: ProviderEditorDraft,
): { definition: ManagedProviderWire; firstModelId: string } | { error: string } {
  const deployment = d.deployment.trim();
  if (!WIRE_ID_PATTERN.test(deployment)) {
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

  let validatedPath: string | undefined;
  if (d.provider === "openai") {
    const trimmedPath = d.requestPath.trim();
    if (trimmedPath) {
      if (!isValidRequestPath(trimmedPath, endpoint)) {
        return { error: t("settings.models.pathInvalid") };
      }
      validatedPath = trimmedPath;
    }
  } else if (d.provider === "openai-compatible") {
    const trimmedPath = d.requestPath.trim() || "/v1/chat/completions";
    if (!isValidRequestPath(trimmedPath, endpoint)) {
      return { error: t("settings.models.pathInvalid") };
    }
    validatedPath = trimmedPath;
  }

  const slot = d.slot;
  const languageModels: Record<string, LanguageModelLimitsWire> = Object.create(null);
  const reasoningEfforts: Record<string, ReasoningEffortProfileWire> = Object.create(null);
  const imageInput: Record<string, boolean> = Object.create(null);
  const reasoningValues: EffortValuesWire = Object.create(null);
  const defaultOutputTokens: Record<string, number> = Object.create(null);
  let firstModelId = "";

  const baseCfg = d.baseDefinition?.provider === d.provider ? d.baseDefinition.config : undefined;
  const baseModels = (baseCfg?.language_models ?? {}) as Record<string, Partial<LanguageModelLimitsWire>>;
  const deepseekAllowed = new Set<string>(DEEPSEEK_LEVELS);

  for (const row of d.rows) {
    const id = row.id.trim();
    if (!id) continue;
    if (!/^[!-~]{1,255}$/.test(id)) {
      return { error: t("settings.models.modelInvalid") };
    }
    if (Object.hasOwn(languageModels, id)) {
      return { error: t("settings.models.modelDuplicate", { id }) };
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
      return { error: t("settings.models.contextInvalid", { id }) };
    }
    if (typeof out !== "number" || !Number.isInteger(out) || out < 1 || out >= ctx) {
      return { error: t("settings.models.outputInvalid", { id, context: formatCapacity(ctx) }) };
    }

    const baseKey = row.sourceId && Object.hasOwn(baseModels, row.sourceId)
      ? row.sourceId
      : Object.hasOwn(baseModels, id) ? id : null;
    const prevModel = baseKey ? baseModels[baseKey] : undefined;
    const prevReserve = prevModel?.default_output_reserve_tokens;
    const preservedReserve =
      typeof prevReserve === "number" && Number.isInteger(prevReserve) && prevReserve >= 1
        ? Math.min(prevReserve, out)
        : Math.min(4_096, out);
    languageModels[id] = {
      ...prevModel,
      context_window_tokens: ctx,
      default_output_reserve_tokens: preservedReserve,
      max_output_reserve_tokens: out,
    };

    if (row.defaultOutputTokens !== undefined && d.provider === "deepseek") {
      defaultOutputTokens[id] = row.defaultOutputTokens;
    }

    if (row.imageInput !== "inherit") {
      imageInput[id] = row.imageInput === "enabled";
    }

    if (row.reasoning.mode === "none") {
      reasoningEfforts[id] = { supported: [] };
    } else if (row.reasoning.mode === "custom") {
      if (row.reasoning.levels.length === 0 || row.reasoning.levels.length > 16) {
        return { error: t("settings.models.reasoningLevelsRequired", { id }) };
      }
      const supported: string[] = [];
      const seenLevels = new Set<string>();
      const valuesForModel: Record<string, string | null> = Object.create(null);
      let hasValues = false;
      for (const entry of row.reasoning.levels) {
        const level = entry.level.trim();
        if (!EFFORT_ID_PATTERN.test(level)) {
          return { error: t("settings.models.reasoningLevelInvalid", { id, level: level || "?" }) };
        }
        if (d.provider === "deepseek" && !deepseekAllowed.has(level)) {
          return { error: t("settings.models.reasoningLevelDeepSeek", { id }) };
        }
        if (seenLevels.has(level)) {
          return { error: t("settings.models.reasoningLevelDuplicate", { id, level }) };
        }
        seenLevels.add(level);
        supported.push(level);

        if (d.provider !== "deepseek") {
          const trimmedWire = entry.apiValue.trim();
          if (level === "off") {
            if (entry.useProtocolDisable || !trimmedWire) {
              valuesForModel.off = null;
              hasValues = true;
            } else {
              if (!WIRE_ID_PATTERN.test(trimmedWire)) {
                return { error: t("settings.models.reasoningApiValueInvalid", { id, level }) };
              }
              if (trimmedWire !== "off") {
                valuesForModel.off = trimmedWire;
                hasValues = true;
              }
            }
          } else if (trimmedWire && trimmedWire !== level) {
            if (!WIRE_ID_PATTERN.test(trimmedWire)) {
              return { error: t("settings.models.reasoningApiValueInvalid", { id, level }) };
            }
            valuesForModel[level] = trimmedWire;
            hasValues = true;
          }
        }
      }
      const defaultLevel = row.reasoning.defaultLevel;
      if (defaultLevel !== null && !seenLevels.has(defaultLevel)) {
        return { error: t("settings.models.reasoningDefaultInvalid", { id }) };
      }
      reasoningEfforts[id] = defaultLevel !== null
        ? { supported, default: defaultLevel }
        : { supported };
      if (hasValues) {
        reasoningValues[id] = valuesForModel;
      }
    }
  }

  if (!firstModelId && (d.provider !== "openai" || !baseCfg?.image || d.setAsDefault)) {
    return { error: t("settings.models.modelsRequired") };
  }

  let retryPolicy: RetryPolicyWire | undefined;
  if (d.retry.mode === "disabled") {
    const base = defaultRetryPolicy(d.provider);
    retryPolicy = {
      max_retries: 0,
      retryable_kinds: [...base.retryable_kinds],
      initial_delay_ms: base.initial_delay_ms,
      max_delay_ms: base.max_delay_ms,
      jitter_per_mille: base.jitter_per_mille,
      allow_language_regeneration: false,
    };
  } else if (d.retry.mode === "custom") {
    const maxRetries = parseStrictInt(d.retry.maxRetriesText);
    if (!Number.isInteger(maxRetries) || maxRetries < 1 || maxRetries > 16) {
      return { error: t("settings.models.retryMaxInvalid") };
    }
    const initialDelay = parseStrictInt(d.retry.initialDelayText);
    const maxDelay = parseStrictInt(d.retry.maxDelayText);
    if (
      !Number.isInteger(initialDelay) || initialDelay < 1 || initialDelay > 60_000 ||
      !Number.isInteger(maxDelay) || maxDelay < 1 || maxDelay > 60_000 ||
      initialDelay > maxDelay
    ) {
      return { error: t("settings.models.retryDelayInvalid") };
    }
    const jitter = parseStrictInt(d.retry.jitterText);
    if (!Number.isInteger(jitter) || jitter < 0 || jitter > 1_000) {
      return { error: t("settings.models.retryJitterInvalid") };
    }
    const kinds = [...new Set(d.retry.kinds)].slice(0, 16);
    if (kinds.length === 0) {
      return { error: t("settings.models.retryKindsRequired") };
    }
    retryPolicy = {
      max_retries: maxRetries,
      retryable_kinds: kinds,
      initial_delay_ms: initialDelay,
      max_delay_ms: maxDelay,
      jitter_per_mille: jitter,
      allow_language_regeneration: d.retry.allowRegeneration,
    };
  }

  const config: ManagedProviderWire["config"] = { ...baseCfg, deployment, endpoint };
  config.credential = {
    owner: PROVIDER_OWNER_BY_KIND[d.provider],
    slot,
  };
  config.language_models = languageModels;

  const assignOrDelete = (key: string, map: Record<string, unknown>) => {
    if (Object.keys(map).length > 0) config[key] = map;
    else delete config[key];
  };
  assignOrDelete("reasoning_efforts", reasoningEfforts);
  assignOrDelete("image_input", imageInput);
  assignOrDelete("default_output_tokens", defaultOutputTokens);
  if (d.provider === "deepseek") delete config.reasoning_values;
  else assignOrDelete("reasoning_values", reasoningValues);

  if (retryPolicy) config.retry_policy = retryPolicy;
  else delete config.retry_policy;

  if (d.provider === "deepseek") {
    config.protocol = d.deepseekProtocol;
    delete config.path;
  } else if (d.provider === "openai") {
    config.language = Boolean(firstModelId);
    config.image ??= false;
    if (validatedPath !== undefined) config.path = validatedPath;
    else delete config.path;
  } else {
    config.path = validatedPath!;
    config.allow_image_input ??= false;
  }

  return {
    definition: { provider: d.provider, config },
    firstModelId,
  };
}

function modelOptionsSummary(row: ModelRowDraft): string {
  const parts: string[] = [];
  if (row.imageInput !== "inherit") {
    parts.push(t(row.imageInput === "enabled" ? "settings.models.imageEnabled" : "settings.models.imageDisabled"));
  }
  if (row.reasoning.mode === "none") {
    parts.push(t("settings.models.reasoningNone"));
  } else if (row.reasoning.mode === "custom") {
    parts.push(`${t("settings.models.reasoning")} (${row.reasoning.levels.length})`);
  }
  return parts.length > 0 ? parts.join(" · ") : t("settings.models.optionsInherited");
}

function retrySummary(retry: RetryDraft): string {
  if (retry.mode === "disabled") return t("settings.models.retryDisabled");
  if (retry.mode === "custom") {
    return t("settings.models.retrySummaryCustom", { count: retry.maxRetriesText.trim() || "0" });
  }
  return t("settings.models.optionsInherited");
}

function makeLabeledField(doc: Document, id: string, labelText: string, control: HTMLElement): HTMLElement {
  const wrap = doc.createElement("div");
  wrap.className = "rsi-field";
  const lbl = doc.createElement("label");
  lbl.htmlFor = id;
  lbl.textContent = labelText;
  control.id = id;
  wrap.append(lbl, control);
  return wrap;
}

export function mountModelOptionsDisclosure(
  doc: Document,
  d: ProviderEditorDraft,
  row: ModelRowDraft,
  idx: number,
  disabled: boolean,
  signal: AbortSignal,
  registerProtocolSync: (fn: () => void) => void,
): HTMLDetailsElement {
  const details = doc.createElement("details");
  details.className = "rsi-model-advanced";
  details.dataset.modelOptionsRow = String(idx);
  details.open = row.optionsOpen;

  const summary = doc.createElement("summary");
  summary.className = "rsi-model-advanced-summary";
  const titleSpan = doc.createElement("span");
  titleSpan.textContent = t("settings.models.modelOptionsRow", { row: idx + 1 });
  const badge = doc.createElement("span");
  badge.className = "rsi-pill";
  const updateSummary = () => {
    badge.textContent = modelOptionsSummary(row);
    const customized = row.imageInput !== "inherit" || row.reasoning.mode !== "inherit";
    badge.className = customized ? "rsi-pill is-ok" : "rsi-pill";
  };
  updateSummary();
  summary.append(titleSpan, badge);
  details.append(summary);

  const body = doc.createElement("div");
  body.className = "rsi-model-advanced-body";
  let bodyAbort: AbortController | undefined;
  signal.addEventListener("abort", () => bodyAbort?.abort(), { once: true });

  const renderBody = () => {
    bodyAbort?.abort();
    bodyAbort = new AbortController();
    const listeners = { signal: bodyAbort.signal };
    body.replaceChildren();
    if (!details.open) return;

    const baseCfg = d.baseDefinition?.provider === d.provider ? d.baseDefinition.config : undefined;
    const inheritedImages = inheritedImagesForModel(d.provider, row.id, baseCfg);

    // Input types: Text is always enabled; Image input can inherit/enable/disable.
    const inputsBox = doc.createElement("div");
    inputsBox.className = "rsi-model-subgrid";
    const textBadge = doc.createElement("span");
    textBadge.className = "rsi-pill";
    textBadge.textContent = t("settings.models.inputTextAlways");

    const imageSelect = doc.createElement("select");
    imageSelect.className = "rsi-select";
    imageSelect.dataset.modelImage = String(idx);
    imageSelect.disabled = disabled;
    for (const [val, label] of [
      ["inherit", t(inheritedImages ? "settings.models.imageInheritYes" : "settings.models.imageInheritNo")],
      ["enabled", t("settings.models.imageEnabled")],
      ["disabled", t("settings.models.imageDisabled")],
    ] as const) {
      const opt = doc.createElement("option");
      opt.value = val;
      opt.textContent = label;
      opt.selected = row.imageInput === val;
      imageSelect.append(opt);
    }
    imageSelect.addEventListener("change", () => {
      row.imageInput = imageSelect.value as ImageInputDraft;
      updateSummary();
    }, listeners);
    inputsBox.append(
      makeLabeledField(doc, `rsi-model-img-${idx}`, t("settings.models.imageInput"), imageSelect),
      textBadge,
    );
    body.append(inputsBox);

    // Reasoning mode
    const modeSelect = doc.createElement("select");
    modeSelect.className = "rsi-select";
    modeSelect.dataset.modelReasoningMode = String(idx);
    modeSelect.disabled = disabled;
    for (const [val, label] of [
      ["inherit", t("settings.models.reasoningInherit")],
      ["none", t("settings.models.reasoningNone")],
      ["custom", t("settings.models.reasoningCustom")],
    ] as const) {
      const opt = doc.createElement("option");
      opt.value = val;
      opt.textContent = label;
      opt.selected = row.reasoning.mode === val;
      modeSelect.append(opt);
    }
    modeSelect.addEventListener("change", () => {
      const nextMode = modeSelect.value as ReasoningModeDraft;
      row.reasoning.mode = nextMode;
      if (nextMode === "custom" && row.reasoning.levels.length === 0) {
        const defaults = d.provider === "deepseek" ? ["off", "low", "high", "max"] : ["low", "medium", "high"];
        row.reasoning.levels = defaults.map(level => ({
          level,
          apiValue: "",
          useProtocolDisable: level === "off",
        }));
        row.reasoning.defaultLevel = d.provider === "deepseek" ? "high" : null;
      }
      updateSummary();
      renderBody();
      details.querySelector<HTMLElement>(`#rsi-model-reason-mode-${idx}`)?.focus();
    }, listeners);
    body.append(makeLabeledField(doc, `rsi-model-reason-mode-${idx}`, t("settings.models.reasoning"), modeSelect));

    if (row.reasoning.mode === "custom") {
      const offered: readonly string[] = d.provider === "deepseek" ? DEEPSEEK_LEVELS : CONFIGURABLE_LEVELS;
      const used = new Set(row.reasoning.levels.map(item => item.level));
      const levelsBox = doc.createElement("div");
      levelsBox.className = "rsi-reasoning-list";

      if (d.provider !== "deepseek") {
        const hint = doc.createElement("p");
        hint.className = "rsi-muted-note";
        hint.textContent = t("settings.models.reasoningOffHint");
        levelsBox.append(hint);
      }

      row.reasoning.levels.forEach((entry, levelIdx) => {
        const line = doc.createElement("div");
        line.className = "rsi-reasoning-row";
        line.dataset.reasoningLevelIndex = String(levelIdx);

        const levelSelect = doc.createElement("select");
        levelSelect.className = "rsi-select";
        levelSelect.disabled = disabled;
        levelSelect.setAttribute("aria-label", `${t("settings.models.reasoningLevel")} ${levelIdx + 1}`);
        const choices = offered.includes(entry.level) ? offered : [entry.level, ...offered];
        for (const choice of choices) {
          if (choice !== entry.level && used.has(choice)) continue;
          const opt = doc.createElement("option");
          opt.value = choice;
          opt.textContent = choice;
          opt.selected = choice === entry.level;
          levelSelect.append(opt);
        }
        levelSelect.addEventListener("change", () => {
          const prev = entry.level;
          const next = levelSelect.value;
          if (row.reasoning.defaultLevel === prev) row.reasoning.defaultLevel = next;
          entry.level = next;
          if (next === "off") {
            entry.apiValue = "";
            entry.useProtocolDisable = true;
          } else if (prev === "off") {
            entry.apiValue = "";
            entry.useProtocolDisable = false;
          }
          renderBody();
        }, listeners);
        line.append(levelSelect);

        if (d.provider === "deepseek") {
          const mapping = doc.createElement("span");
          mapping.className = "rsi-pill rsi-reasoning-fixed";
          mapping.dataset.deepseekFixedMapping = entry.level;
          const refreshMapping = () => {
            const protoName = d.deepseekProtocol === "responses" ? "/responses" : "/chat/completions";
            mapping.textContent = `${deepseekFixedMapping(d.deepseekProtocol, entry.level)} · ${protoName}`;
          };
          refreshMapping();
          registerProtocolSync(() => {
            if (mapping.isConnected) refreshMapping();
          });
          line.append(mapping);
        } else {
          const wireInput = doc.createElement("input");
          wireInput.type = "text";
          wireInput.className = "rsi-input";
          wireInput.spellcheck = false;
          wireInput.disabled = disabled;
          wireInput.dataset.reasoningApiValue = entry.level;
          wireInput.value = entry.level === "off" && entry.useProtocolDisable ? "" : entry.apiValue;
          wireInput.placeholder = entry.level === "off"
            ? t("settings.models.reasoningOffPlaceholder")
            : entry.level;
          wireInput.setAttribute("aria-label", `${entry.level} ${t("settings.models.reasoningApiValue")}`);
          wireInput.addEventListener("input", () => {
            entry.apiValue = wireInput.value;
            if (entry.level === "off") {
              entry.useProtocolDisable = wireInput.value.trim() === "";
            }
          }, listeners);
          line.append(wireInput);
        }

        const actions = doc.createElement("div");
        actions.className = "rsi-inline-row";
        if (row.reasoning.levels.length > 1) {
          const upBtn = doc.createElement("button");
          upBtn.type = "button";
          upBtn.className = "rsi-btn-ghost";
          upBtn.textContent = "↑";
          upBtn.disabled = disabled || levelIdx === 0;
          upBtn.setAttribute("aria-label", t("settings.models.reasoningMoveUp", { level: entry.level }));
          upBtn.addEventListener("click", () => {
            const prev = row.reasoning.levels[levelIdx - 1]!;
            row.reasoning.levels[levelIdx - 1] = entry;
            row.reasoning.levels[levelIdx] = prev;
            renderBody();
          }, listeners);

          const downBtn = doc.createElement("button");
          downBtn.type = "button";
          downBtn.className = "rsi-btn-ghost";
          downBtn.textContent = "↓";
          downBtn.disabled = disabled || levelIdx === row.reasoning.levels.length - 1;
          downBtn.setAttribute("aria-label", t("settings.models.reasoningMoveDown", { level: entry.level }));
          downBtn.addEventListener("click", () => {
            const next = row.reasoning.levels[levelIdx + 1]!;
            row.reasoning.levels[levelIdx + 1] = entry;
            row.reasoning.levels[levelIdx] = next;
            renderBody();
          }, listeners);
          actions.append(upBtn, downBtn);
        }

        const rmBtn = doc.createElement("button");
        rmBtn.type = "button";
        rmBtn.className = "rsi-btn-ghost";
        rmBtn.textContent = "✕";
        rmBtn.disabled = disabled;
        rmBtn.dataset.action = `remove-reasoning-level-${idx}-${levelIdx}`;
        rmBtn.setAttribute("aria-label", t("settings.models.reasoningRemoveLevel", { level: entry.level }));
        rmBtn.addEventListener("click", () => {
          row.reasoning.levels.splice(levelIdx, 1);
          if (row.reasoning.defaultLevel === entry.level) row.reasoning.defaultLevel = null;
          updateSummary();
          renderBody();
        }, listeners);
        actions.append(rmBtn);
        line.append(actions);
        levelsBox.append(line);
      });

      const nextUnused = offered.find(choice => !used.has(choice));
      const addLevelBtn = doc.createElement("button");
      addLevelBtn.type = "button";
      addLevelBtn.className = "rsi-btn-ghost";
      addLevelBtn.dataset.action = `add-reasoning-level-${idx}`;
      addLevelBtn.textContent = `+ ${t("settings.models.reasoningAddLevel")}`;
      addLevelBtn.disabled = disabled || !nextUnused || row.reasoning.levels.length >= 16;
      addLevelBtn.addEventListener("click", () => {
        if (!nextUnused) return;
        row.reasoning.levels.push({
          level: nextUnused,
          apiValue: "",
          useProtocolDisable: nextUnused === "off",
        });
        updateSummary();
        renderBody();
      }, listeners);

      const defaultSelect = doc.createElement("select");
      defaultSelect.className = "rsi-select";
      defaultSelect.dataset.modelReasoningDefault = String(idx);
      defaultSelect.disabled = disabled || row.reasoning.levels.length === 0;
      const noneOpt = doc.createElement("option");
      noneOpt.value = "";
      noneOpt.textContent = t("settings.models.reasoningDefaultNone");
      noneOpt.selected = row.reasoning.defaultLevel === null;
      defaultSelect.append(noneOpt);
      for (const entry of row.reasoning.levels) {
        const opt = doc.createElement("option");
        opt.value = entry.level;
        opt.textContent = entry.level;
        opt.selected = row.reasoning.defaultLevel === entry.level;
        defaultSelect.append(opt);
      }
      defaultSelect.addEventListener("change", () => {
        row.reasoning.defaultLevel = defaultSelect.value || null;
      }, listeners);

      levelsBox.append(
        addLevelBtn,
        makeLabeledField(doc, `rsi-model-reason-def-${idx}`, t("settings.models.reasoningDefault"), defaultSelect),
      );
      body.append(levelsBox);
    }

    if (row.imageInput !== "inherit" || row.reasoning.mode !== "inherit") {
      const resetBtn = doc.createElement("button");
      resetBtn.type = "button";
      resetBtn.className = "rsi-btn-ghost";
      resetBtn.dataset.action = `reset-model-options-${idx}`;
      resetBtn.textContent = t("settings.models.resetModelOptions");
      resetBtn.disabled = disabled;
      resetBtn.addEventListener("click", () => {
        row.imageInput = "inherit";
        row.reasoning = emptyReasoningDraft();
        updateSummary();
        renderBody();
      }, listeners);
      body.append(resetBtn);
    }
  };

  details.append(body);
  if (details.open) renderBody();
  details.addEventListener("toggle", () => {
    row.optionsOpen = details.open;
    renderBody();
  }, { signal });
  return details;
}

export function mountRetryPolicyEditor(
  doc: Document,
  d: ProviderEditorDraft,
  disabled: boolean,
  signal: AbortSignal,
): HTMLDetailsElement {
  const details = doc.createElement("details");
  details.className = "rsi-retry-section";
  details.dataset.section = "retry-policy";
  details.open = d.retry.open;

  const summary = doc.createElement("summary");
  summary.className = "rsi-model-advanced-summary";
  const titleSpan = doc.createElement("span");
  titleSpan.textContent = t("settings.models.retryHeading");
  const badge = doc.createElement("span");
  const updateSummary = () => {
    badge.textContent = retrySummary(d.retry);
    badge.className = d.retry.mode === "inherit" ? "rsi-pill" : "rsi-pill is-ok";
  };
  updateSummary();
  summary.append(titleSpan, badge);
  details.append(summary);

  const body = doc.createElement("div");
  body.className = "rsi-model-advanced-body";
  let bodyAbort: AbortController | undefined;
  signal.addEventListener("abort", () => bodyAbort?.abort(), { once: true });

  const renderBody = () => {
    bodyAbort?.abort();
    bodyAbort = new AbortController();
    const listeners = { signal: bodyAbort.signal };
    body.replaceChildren();
    if (!details.open) return;

    const modeSelect = doc.createElement("select");
    modeSelect.className = "rsi-select";
    modeSelect.dataset.retryMode = "true";
    modeSelect.disabled = disabled;
    for (const [val, label] of [
      ["inherit", t("settings.models.retryInherit")],
      ["disabled", t("settings.models.retryDisabled")],
      ["custom", t("settings.models.retryCustom")],
    ] as const) {
      const opt = doc.createElement("option");
      opt.value = val;
      opt.textContent = label;
      opt.selected = d.retry.mode === val;
      modeSelect.append(opt);
    }
    modeSelect.addEventListener("change", () => {
      d.retry.mode = modeSelect.value as RetryModeDraft;
      updateSummary();
      renderBody();
      details.querySelector<HTMLElement>("#rsi-retry-mode")?.focus();
    }, listeners);
    body.append(makeLabeledField(doc, "rsi-retry-mode", t("settings.models.retryMode"), modeSelect));

    if (d.retry.mode === "custom") {
      const numGrid = doc.createElement("div");
      numGrid.className = "rsi-grid-2";

      const makeNumInput = (
        id: string,
        labelKey: string,
        value: string,
        onInput: (val: string) => void,
      ) => {
        const input = doc.createElement("input");
        input.type = "text";
        input.inputMode = "numeric";
        input.className = "rsi-input";
        input.value = value;
        input.disabled = disabled;
        input.addEventListener("input", () => {
          onInput(input.value);
          updateSummary();
        }, listeners);
        return makeLabeledField(doc, id, t(labelKey), input);
      };

      numGrid.append(
        makeNumInput("rsi-retry-max", "settings.models.retryMaxRetries", d.retry.maxRetriesText, v => {
          d.retry.maxRetriesText = v;
        }),
        makeNumInput("rsi-retry-jitter", "settings.models.retryJitter", d.retry.jitterText, v => {
          d.retry.jitterText = v;
        }),
        makeNumInput("rsi-retry-initial-delay", "settings.models.retryInitialDelay", d.retry.initialDelayText, v => {
          d.retry.initialDelayText = v;
        }),
        makeNumInput("rsi-retry-max-delay", "settings.models.retryMaxDelay", d.retry.maxDelayText, v => {
          d.retry.maxDelayText = v;
        }),
      );
      body.append(numGrid);

      const regenLabel = doc.createElement("label");
      regenLabel.className = "rsi-leaf-toggle";
      const regenCb = doc.createElement("input");
      regenCb.type = "checkbox";
      regenCb.id = "rsi-retry-regen";
      regenCb.checked = d.retry.allowRegeneration;
      regenCb.disabled = disabled;
      regenCb.addEventListener("change", () => {
        d.retry.allowRegeneration = regenCb.checked;
      }, listeners);
      const regenSpan = doc.createElement("span");
      regenSpan.textContent = t("settings.models.retryRegenerate");
      regenLabel.append(regenCb, regenSpan);

      const regenWarn = doc.createElement("p");
      regenWarn.className = "rsi-muted-note rsi-retry-warn";
      regenWarn.textContent = t("settings.models.retryRegenerateWarn");
      body.append(regenLabel, regenWarn);

      const kindsFieldset = doc.createElement("fieldset");
      kindsFieldset.className = "rsi-retry-kinds";
      const legend = doc.createElement("legend");
      legend.textContent = t("settings.models.retryKinds");
      kindsFieldset.append(legend);
      const kindsGrid = doc.createElement("div");
      kindsGrid.className = "rsi-retry-kinds-grid";
      const allKinds = [...new Set([...RETRY_KINDS, ...d.retry.kinds])];
      for (const kind of allKinds) {
        const lbl = doc.createElement("label");
        lbl.className = "rsi-retry-kind";
        const cb = doc.createElement("input");
        cb.type = "checkbox";
        cb.dataset.retryKind = kind;
        cb.checked = d.retry.kinds.includes(kind);
        cb.disabled = disabled;
        cb.addEventListener("change", () => {
          if (cb.checked) {
            if (!d.retry.kinds.includes(kind)) d.retry.kinds.push(kind);
          } else {
            d.retry.kinds = d.retry.kinds.filter(item => item !== kind);
          }
        }, listeners);
        const span = doc.createElement("span");
        const key = `settings.models.retryKind.${kind}`;
        const translated = t(key);
        span.textContent = translated === key ? kind : translated;
        lbl.append(cb, span);
        kindsGrid.append(lbl);
      }
      kindsFieldset.append(kindsGrid);
      body.append(kindsFieldset);
    }

    if (d.retry.mode !== "inherit") {
      const resetBtn = doc.createElement("button");
      resetBtn.type = "button";
      resetBtn.className = "rsi-btn-ghost";
      resetBtn.dataset.action = "reset-retry-policy";
      resetBtn.textContent = t("settings.models.retryReset");
      resetBtn.disabled = disabled;
      resetBtn.addEventListener("click", () => {
        d.retry = { ...emptyRetryDraft(d.provider), open: true };
        updateSummary();
        renderBody();
      }, listeners);
      body.append(resetBtn);
    }
  };

  details.append(body);
  if (details.open) renderBody();
  details.addEventListener("toggle", () => {
    d.retry.open = details.open;
    renderBody();
  }, { signal });
  return details;
}
