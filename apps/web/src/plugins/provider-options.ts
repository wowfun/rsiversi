import { t } from "../kernel/i18n.ts";
import { isTokenCapacity } from "../models/provider-actions.ts";
import { icon } from "../primitives/icon.ts";
import {
  isManagedDeploymentName,
  isModelDisplayName,
  isModelIdentifier,
  providerSlot,
  type DiscoveryRequestWire,
  type CredentialStatusWire,
  type DiscoveredModelWire,
  type EffortValuesWire,
  type LanguageModelLimitsWire,
  type ManagedProviderWire,
  type ProviderKind,
  type ReasoningEffortProfileWire,
  type RetryPolicyWire,
} from "../models/setup-store.ts";

export const PROVIDER_OWNER_BY_KIND: Record<ProviderKind, string> = {
  deepseek: "rsi.ai.provider.deepseek",
  openai: "rsi.ai.provider.openai",
  "openai-compatible": "rsi.ai.provider.openai-compatible",
  anthropic: "rsi.ai.provider.anthropic",
  gemini: "rsi.ai.provider.gemini",
};

export const DEFAULT_ENDPOINT_BY_KIND: Record<ProviderKind, string> = {
  deepseek: "https://api.deepseek.com",
  openai: "https://api.openai.com",
  "openai-compatible": "",
  anthropic: "https://api.anthropic.com",
  gemini: "https://generativelanguage.googleapis.com",
};

const DEEPSEEK_CATALOG_NAMES = new Map([
  ["deepseek-flash", "DeepSeek-V4.1-Flash"],
  ["deepseek-v4-pro", "DeepSeek-V4-Pro"],
]);

const CAPACITY_PATTERN = /^(\d+(?:\.\d+)?)([km])?$/i;
const CAPACITY_SCALE: Record<string, number> = { k: 1_000, m: 1_000_000 };

export function parseCapacity(text: string): number | null {
  const trimmed = text.trim();
  if (!trimmed) return null;
  const match = CAPACITY_PATTERN.exec(trimmed);
  if (!match) return Number.NaN;
  const suffix = match[2]?.toLowerCase();
  const scale = suffix ? (CAPACITY_SCALE[suffix] ?? 1) : 1;
  const scaled = Number(match[1]) * scale;
  const rounded = Math.round(scaled);
  const value = Math.abs(scaled - rounded) < 1e-6 ? rounded : scaled;
  return isTokenCapacity(value) ? value : Number.NaN;
}

export function formatCapacity(value: number | null | undefined): string {
  if (typeof value !== "number" || !Number.isInteger(value) || value <= 0) return "";
  if (value % 1_000_000 === 0) return `${value / 1_000_000}M`;
  if (value % 1_000 === 0) return `${value / 1_000}K`;
  return String(value);
}

/**
 * Supplements missing official model capacities without overriding online-reported values
 * or matching custom non-official endpoints.
 */
export function supplementDiscoveredModel(
  request: DiscoveryRequestWire,
  model: DiscoveredModelWire,
): DiscoveredModelWire {
  const endpoint = request.endpoint.replace(/\/+$/, "");
  let known: [number, number] | null = null;
  if (
    request.provider === "openai" &&
    (endpoint === "https://api.openai.com" || endpoint === "https://api.openai.com/v1") &&
    (model.id === "gpt-5" || model.id === "gpt-5-mini")
  ) {
    known = [400_000, 128_000];
  } else if (request.provider === "deepseek" && endpoint === DEFAULT_ENDPOINT_BY_KIND.deepseek) {
    if (DEEPSEEK_CATALOG_NAMES.has(model.id)) {
      known = [1_000_000, 384_000];
    } else if (model.id === "deepseek-chat") {
      known = [128_000, 8_192];
    } else if (model.id === "deepseek-reasoner") {
      known = [128_000, 65_536];
    }
  }
  if (!known) return model;
  return {
    ...model,
    context_window_tokens: model.context_window_tokens ?? known[0],
    max_output_tokens: model.max_output_tokens ?? known[1],
  };
}

/** Empty keeps the saved key. A rejected paste must never start a provider write. */
export function providerKey(draft: string): string | undefined {
  if (!draft) return "";
  const key = draft.trim();
  if (key.length > 65_536 || !/^[\x21-\x7e]+$/.test(key) ||
      /^[A-Z][A-Z0-9_]*=[^=]/.test(key) || /^(['"`]).*\1$/.test(key)) return;
  return key;
}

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
  key: number;
  sourceId: string | null;
  id: string;
  name: string;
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
  codes: Map<string, boolean>;
  codeText: string;
  backoffOpen: boolean;
}

export interface ProviderEditorDraft {
  openedAt: string;
  keyField?: HTMLInputElement;
  lookup?: { controller: AbortController; status?: CredentialStatusWire };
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
  modelsOpen: boolean;
  advancedOpen: boolean;
  keyEditMode: "readOnly" | "editing";
  keyRevealed: boolean;
  pendingKeyRemoval: boolean;
}

export type ValidationFailure = {
  error: string;
  section?: "models" | "advanced" | "retry";
  rowIndex?: number;
  backoff?: boolean;
};

const FIXED_LEVELS: Partial<Record<ProviderKind, readonly string[]>> = {
  deepseek: ["off", "low", "high", "max"],
  gemini: ["minimal", "low", "medium", "high", "xhigh"],
};
const CONFIGURABLE_LEVELS = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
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
const STRICT_INT_PATTERN = /^\d+$/;

let nextRowKey = 1;
function allocateRowKey(): number {
  return nextRowKey++;
}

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

function readRetryDraft(provider: ProviderKind, policy?: RetryPolicyWire): RetryDraft {
  const defaults = defaultRetryPolicy(provider);
  const value = policy ?? defaults;
  return {
    mode: !policy ? "inherit" : policy.max_retries === 0 ? "disabled" : "custom",
    maxRetriesText: String(value.max_retries || defaults.max_retries),
    initialDelayText: String(value.initial_delay_ms),
    maxDelayText: String(value.max_delay_ms),
    jitterText: String(value.jitter_per_mille),
    allowRegeneration: value.allow_language_regeneration ?? false,
    kinds: [...value.retryable_kinds],
    codes: new Map(value.retryable_codes?.map(code => [code, true])),
    codeText: "",
    backoffOpen: value.initial_delay_ms !== defaults.initial_delay_ms ||
      value.max_delay_ms !== defaults.max_delay_ms || value.jitter_per_mille !== defaults.jitter_per_mille,
  };
}

// Saving while the last code is still in the field includes it, just like Add.
function retryCodes(retry: RetryDraft): string[] | string {
  const selected: string[] = [];
  for (const [code, enabled] of retry.codes) if (enabled) selected.push(code);
  if (retry.codeText) {
    const code = retry.codeText.trim();
    if (!/^[!-~]{1,255}$/.test(code)) return t("settings.models.retryCodeInvalid");
    if (retry.codes.get(code)) return t("settings.models.retryCodeDuplicate");
    selected.push(code);
  }
  return selected.length > 16 ? t("settings.models.retryCodeLimit") : selected;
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
  const configurable = !FIXED_LEVELS[provider];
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

export function blankModelRow(
  id = "",
  contextText = "128K",
  outputText = "8192",
  expanded?: boolean,
  name = "",
): ModelRowDraft {
  return {
    key: allocateRowKey(),
    sourceId: null,
    id,
    name,
    contextText,
    outputText,
    imageInput: "inherit",
    reasoning: emptyReasoningDraft(),
    optionsOpen: expanded ?? id.trim().length === 0,
  };
}

export function discoveredModelRow(model: DiscoveredModelWire): ModelRowDraft {
  const context = model.context_window_tokens ?? 128_000;
  const output = model.max_output_tokens ?? 8_192;
  const rawName = typeof model.name === "string" ? model.name.trim() : "";
  const displayName = rawName && rawName !== model.id ? rawName : "";
  return blankModelRow(
    model.id,
    formatCapacity(context),
    formatCapacity(output < context ? output : Math.min(4_096, context - 1)),
    false,
    displayName,
  );
}

export function editProviderDraft(entry: ManagedProviderWire, openedAt: string): ProviderEditorDraft {
  const cfg = entry.config;
  const models = (cfg.language_models ?? {}) as Record<string, LanguageModelLimitsWire>;
  const modelNames = (cfg.model_names ?? {}) as Record<string, string>;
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
      const displayName = Object.hasOwn(modelNames, id) && typeof modelNames[id] === "string"
        ? modelNames[id]!
        : "";
      return {
        key: allocateRowKey(),
        sourceId: id,
        id,
        name: displayName,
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
    modelsOpen: true,
    advancedOpen: false,
    keyEditMode: "readOnly",
    keyRevealed: false,
    pendingKeyRemoval: false,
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
    ? blankModelRow("", "128K", "8192", true)
    : provider === "deepseek"
      ? blankModelRow("deepseek-flash", "1M", "384K", false)
      : provider === "openai"
        ? blankModelRow("gpt-5-mini", "400K", "128K", false)
        : blankModelRow("", "128K", "8192", true);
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
    retry: readRetryDraft(provider),
    modelsOpen: true,
    advancedOpen: false,
    keyEditMode: "readOnly",
    keyRevealed: false,
    pendingKeyRemoval: false,
  };
}

export function switchCustomRouteProtocol(
  prior: ProviderEditorDraft,
  nextProvider: ProviderKind,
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
): { definition: ManagedProviderWire; firstModelId: string } | ValidationFailure {
  const deployment = d.deployment.trim();
  if (!isManagedDeploymentName(deployment)) {
    return { error: t("settings.models.nameInvalid"), section: "advanced" };
  }
  const endpoint = d.endpoint.trim();
  try {
    const parsed = new URL(endpoint);
    if ((parsed.protocol !== "http:" && parsed.protocol !== "https:") ||
        ((d.provider === "anthropic" || d.provider === "gemini") && (parsed.search || parsed.hash))) {
      return { error: t("settings.models.endpointInvalid"), section: "advanced" };
    }
  } catch {
    return { error: t("settings.models.endpointInvalid"), section: "advanced" };
  }

  let validatedPath: string | undefined;
  if (d.provider === "openai") {
    const trimmedPath = d.requestPath.trim();
    if (trimmedPath) {
      if (!isValidRequestPath(trimmedPath, endpoint)) {
        return { error: t("settings.models.pathInvalid"), section: "advanced" };
      }
      validatedPath = trimmedPath;
    }
  } else if (d.provider === "openai-compatible") {
    const trimmedPath = d.requestPath.trim() || "/v1/chat/completions";
    if (!isValidRequestPath(trimmedPath, endpoint)) {
      return { error: t("settings.models.pathInvalid"), section: "advanced" };
    }
    validatedPath = trimmedPath;
  }

  const slot = d.slot;
  const languageModels: Record<string, LanguageModelLimitsWire> = Object.create(null);
  const modelNames: Record<string, string> = Object.create(null);
  const reasoningEfforts: Record<string, ReasoningEffortProfileWire> = Object.create(null);
  const imageInput: Record<string, boolean> = Object.create(null);
  const reasoningValues: EffortValuesWire = Object.create(null);
  const defaultOutputTokens: Record<string, number> = Object.create(null);
  let firstModelId = "";

  const baseCfg = d.baseDefinition?.provider === d.provider ? d.baseDefinition.config : undefined;
  const baseModels = (baseCfg?.language_models ?? {}) as Record<string, Partial<LanguageModelLimitsWire>>;
  const fixedLevels = FIXED_LEVELS[d.provider];

  for (let idx = 0; idx < d.rows.length; idx++) {
    const row = d.rows[idx]!;
    const id = row.id.trim();
    if (!id) continue;
    if (!isModelIdentifier(id)) {
      return { error: t("settings.models.modelInvalid"), section: "models", rowIndex: idx };
    }
    if (Object.hasOwn(languageModels, id)) {
      return { error: t("settings.models.modelDuplicate", { id }), section: "models", rowIndex: idx };
    }
    if (!firstModelId) firstModelId = id;

    const displayName = row.name.trim();
    if (displayName) {
      if (!isModelDisplayName(displayName)) {
        return { error: t("settings.models.modelNameInvalid"), section: "models", rowIndex: idx };
      }
      modelNames[id] = displayName;
    }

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
      return { error: t("settings.models.contextInvalid", { id }), section: "models", rowIndex: idx };
    }
    if (typeof out !== "number" || !Number.isInteger(out) || out < 1 || out >= ctx) {
      return { error: t("settings.models.outputInvalid", { id, context: formatCapacity(ctx) }), section: "models", rowIndex: idx };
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
        return { error: t("settings.models.reasoningLevelsRequired", { id }), section: "models", rowIndex: idx };
      }
      const supported: string[] = [];
      const seenLevels = new Set<string>();
      const valuesForModel: Record<string, string | null> = Object.create(null);
      let hasValues = false;
      for (const entry of row.reasoning.levels) {
        const level = entry.level.trim();
        if (!EFFORT_ID_PATTERN.test(level)) {
          return { error: t("settings.models.reasoningLevelInvalid", { id, level: level || "?" }), section: "models", rowIndex: idx };
        }
        if (fixedLevels && !fixedLevels.includes(level)) {
          return { error: t(d.provider === "gemini" ? "settings.models.reasoningLevelGemini" : "settings.models.reasoningLevelDeepSeek", { id }), section: "models", rowIndex: idx };
        }
        if (seenLevels.has(level)) {
          return { error: t("settings.models.reasoningLevelDuplicate", { id, level }), section: "models", rowIndex: idx };
        }
        seenLevels.add(level);
        supported.push(level);

        if (!fixedLevels) {
          const trimmedWire = entry.apiValue.trim();
          if (level === "off" && (entry.useProtocolDisable || !trimmedWire)) {
            valuesForModel.off = null;
            hasValues = true;
          } else if (trimmedWire && trimmedWire !== level) {
            if (!isModelIdentifier(trimmedWire)) {
              return { error: t("settings.models.reasoningApiValueInvalid", { id, level }), section: "models", rowIndex: idx };
            }
            valuesForModel[level] = trimmedWire;
            hasValues = true;
          }
        }
      }
      const defaultLevel = row.reasoning.defaultLevel;
      if (defaultLevel !== null && !seenLevels.has(defaultLevel)) {
        return { error: t("settings.models.reasoningDefaultInvalid", { id }), section: "models", rowIndex: idx };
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
    return { error: t("settings.models.modelsRequired"), section: "models" };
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
      return { error: t("settings.models.retryMaxInvalid"), section: "retry" };
    }
    const initialDelay = parseStrictInt(d.retry.initialDelayText);
    const maxDelay = parseStrictInt(d.retry.maxDelayText);
    if (
      !Number.isInteger(initialDelay) || initialDelay < 1 || initialDelay > 60_000 ||
      !Number.isInteger(maxDelay) || maxDelay < 1 || maxDelay > 60_000 ||
      initialDelay > maxDelay
    ) {
      return { error: t("settings.models.retryDelayInvalid"), section: "retry", backoff: true };
    }
    const jitter = parseStrictInt(d.retry.jitterText);
    if (!Number.isInteger(jitter) || jitter < 0 || jitter > 1_000) {
      return { error: t("settings.models.retryJitterInvalid"), section: "retry", backoff: true };
    }
    const kinds = [...new Set(d.retry.kinds)];
    if (kinds.length > 16) return { error: t("settings.models.retryKindLimit"), section: "retry" };
    const codes = retryCodes(d.retry);
    if (typeof codes === "string") return { error: codes, section: "retry" };
    if (!kinds.length && !codes.length) {
      return { error: t("settings.models.retryKindsRequired"), section: "retry" };
    }
    retryPolicy = {
      max_retries: maxRetries,
      retryable_kinds: kinds,
      ...(codes.length ? {retryable_codes: codes} : {}),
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
  assignOrDelete("model_names", modelNames);
  assignOrDelete("reasoning_efforts", reasoningEfforts);
  assignOrDelete("image_input", imageInput);
  assignOrDelete("default_output_tokens", defaultOutputTokens);
  if (fixedLevels) delete config.reasoning_values;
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
  } else if (d.provider === "openai-compatible") {
    config.path = validatedPath!;
    config.allow_image_input ??= false;
  }

  return {
    definition: { provider: d.provider, config },
    firstModelId,
  };
}

export function createStyledCheckbox(
  doc: Document,
  opts: {
    label: string;
    checked: boolean;
    disabled?: boolean;
    id?: string;
    dataset?: Record<string, string>;
    onChange?: (checked: boolean) => void;
  },
  signal?: AbortSignal,
): { label: HTMLLabelElement; input: HTMLInputElement } {
  const label = doc.createElement("label");
  label.className = "rsi-models-checkbox";
  const control = doc.createElement("span");
  control.className = "rsi-models-checkbox-control";
  const input = doc.createElement("input");
  input.type = "checkbox";
  input.checked = opts.checked;
  if (opts.disabled) input.disabled = true;
  if (opts.id) input.id = opts.id;
  if (opts.dataset) {
    for (const [k, v] of Object.entries(opts.dataset)) input.dataset[k] = v;
  }
  if (opts.onChange) {
    input.addEventListener("change", () => opts.onChange!(input.checked), signal ? { signal } : undefined);
  }
  const mark = doc.createElement("span");
  mark.className = "rsi-models-checkbox-mark";
  mark.setAttribute("aria-hidden", "true");
  mark.append(icon(doc, "check"));
  control.append(input, mark);
  const text = doc.createElement("span");
  text.textContent = opts.label;
  label.append(control, text);
  return { label, input };
}

export function createSwitchControl(
  doc: Document,
  opts: {
    label: string;
    checked: boolean;
    disabled?: boolean;
    dataset?: Record<string, string>;
    onChange: (checked: boolean) => void;
  },
  signal?: AbortSignal,
): HTMLButtonElement {
  const btn = doc.createElement("button");
  btn.type = "button";
  btn.className = "rsi-settings-switch";
  btn.setAttribute("role", "switch");
  btn.setAttribute("aria-checked", String(opts.checked));
  btn.setAttribute("aria-label", opts.label);
  if (opts.disabled) btn.disabled = true;
  if (opts.dataset) {
    for (const [k, v] of Object.entries(opts.dataset)) btn.dataset[k] = v;
  }
  btn.addEventListener("click", () => {
    if (btn.disabled) return;
    const next = btn.getAttribute("aria-checked") !== "true";
    btn.setAttribute("aria-checked", String(next));
    opts.onChange(next);
  }, signal ? { signal } : undefined);
  return btn;
}

export function appendModelHelp(row: HTMLElement, id: string, ariaLabel: string, text: string) {
  const doc = row.ownerDocument;
  const btn = doc.createElement("button");
  btn.type = "button";
  btn.className = "rsi-models-help-btn";
  btn.setAttribute("aria-label", ariaLabel);
  btn.setAttribute("aria-describedby", id);
  btn.textContent = "?";
  const tip = doc.createElement("span");
  tip.id = id;
  tip.popover = "auto";
  tip.className = "rsi-models-help";
  tip.setAttribute("role", "tooltip");
  tip.textContent = text;
  btn.popoverTargetElement = tip;
  let pinned = false;
  const show = () => {
    if (tip.isConnected && !tip.matches(":popover-open")) tip.showPopover({source: btn});
  };
  const hide = () => {
    if (tip.matches(":popover-open")) tip.hidePopover();
  };
  tip.onbeforetoggle = event => { if (event.newState === "closed") pinned = false; };
  btn.onfocus = () => { if (btn.matches(":focus-visible")) show(); };
  btn.onblur = hide;
  btn.onpointerenter = event => { if (event.pointerType === "mouse") show(); };
  btn.onpointerleave = () => { if (!pinned && !btn.matches(":focus-visible")) hide(); };
  btn.onclick = event => {
    // The first activation keeps a preview open. Later activation uses the native toggle.
    if (!pinned && tip.matches(":popover-open")) event.preventDefault();
    pinned = true;
  };
  row.append(btn, tip);
  return tip;
}

let foldCounter = 0;

export function createFoldSection(
  doc: Document,
  opts: {
    title: string;
    open: boolean;
    collapsible?: boolean;
    status?: HTMLElement[];
    actions?: HTMLElement[];
    notice?: HTMLElement;
    onToggle?: (open: boolean) => void;
  },
  signal?: AbortSignal,
): {
  section: HTMLElement;
  body: HTMLDivElement;
  notice: HTMLDivElement;
  setOpen(open: boolean): void;
} {
  const section = doc.createElement("section");
  section.className = "rsi-models-fold";
  section.setAttribute("aria-label", opts.title);

  const bodyId = `rsi-models-fold-body-${++foldCounter}`;
  const head = doc.createElement("div");
  head.className = "rsi-models-fold-head";

  const collapsible = opts.collapsible !== false;
  let open = collapsible ? opts.open : true;
  let toggleBtn: HTMLButtonElement | undefined;
  let chevronHost: HTMLSpanElement | undefined;

  if (collapsible) {
    toggleBtn = doc.createElement("button");
    toggleBtn.type = "button";
    toggleBtn.className = "rsi-models-fold-toggle";
    toggleBtn.setAttribute("aria-expanded", String(open));
    toggleBtn.setAttribute("aria-controls", bodyId);
    const titleSpan = doc.createElement("span");
    titleSpan.textContent = opts.title;
    chevronHost = doc.createElement("span");
    chevronHost.className = "rsi-models-fold-chevron";
    chevronHost.setAttribute("aria-hidden", "true");
    chevronHost.append(icon(doc, open ? "chevron-down" : "chevron-right"));
    toggleBtn.append(titleSpan, chevronHost);
    head.append(toggleBtn);
  } else {
    const titleSpan = doc.createElement("span");
    titleSpan.className = "rsi-models-fold-title";
    titleSpan.textContent = opts.title;
    head.append(titleSpan);
  }

  if (opts.status?.length) {
    for (const node of opts.status) head.append(node);
  }
  if (opts.actions?.length) {
    const actWrap = doc.createElement("span");
    actWrap.className = "rsi-models-fold-actions";
    for (const node of opts.actions) actWrap.append(node);
    head.append(actWrap);
  }

  const notice = doc.createElement("div");
  notice.className = "rsi-models-fold-notice";
  if (opts.notice) notice.append(opts.notice);

  const body = doc.createElement("div");
  body.id = bodyId;
  body.className = "rsi-models-fold-body";
  body.hidden = !open;

  const setOpen = (next: boolean) => {
    if (!collapsible) return;
    open = next;
    body.hidden = !open;
    toggleBtn?.setAttribute("aria-expanded", String(open));
    if (chevronHost) {
      chevronHost.replaceChildren(icon(doc, open ? "chevron-down" : "chevron-right"));
    }
  };

  if (toggleBtn) {
    toggleBtn.addEventListener("click", () => {
      const next = !open;
      setOpen(next);
      opts.onToggle?.(next);
    }, signal ? { signal } : undefined);
  }

  section.append(head, notice, body);
  return { section, body, notice, setOpen };
}

function makeLabeledField(
  doc: Document,
  id: string,
  labelText: string,
  control: HTMLElement,
  extraClass = "",
): HTMLElement {
  const wrap = doc.createElement("label");
  wrap.className = extraClass ? `rsi-models-model-field ${extraClass}` : "rsi-models-model-field";
  wrap.htmlFor = id;
  const lbl = doc.createElement("span");
  lbl.className = "rsi-models-model-field-label";
  lbl.textContent = labelText;
  control.id = id;
  wrap.append(lbl, control);
  return wrap;
}

export interface ModelRowMountHooks {
  disabled: boolean;
  removable: boolean;
  signal: AbortSignal;
  protocolSelect?: HTMLSelectElement;
  setupEndpoint?: HTMLInputElement;
  onRemove: () => void;
  onReorder?: (fromIndex: number, toIndex: number) => void;
  dragState?: { draggedIndex: number | null };
}

/**
 * Mount one expandable, reorderable model row aligned with `ModelRow.tsx`,
 * `ModelInputTypes.tsx`, and `ModelReasoningEfforts.tsx`.
 * Inner options mount lazily only while the row is expanded.
 */
export function mountModelRow(
  doc: Document,
  d: ProviderEditorDraft,
  row: ModelRowDraft,
  idx: number,
  hooks: ModelRowMountHooks,
): HTMLDivElement {
  const { disabled, removable, signal, protocolSelect, setupEndpoint, onRemove, onReorder, dragState } = hooks;
  const position = idx + 1;
  const entry = doc.createElement("div");
  entry.className = "rsi-models-entry";
  entry.dataset.modelOptionsRow = String(idx);
  entry.dataset.rowKey = String(row.key);

  const rowEl = doc.createElement("div");
  rowEl.className = "rsi-models-row";

  let rowAbort: AbortController | undefined;
  signal.addEventListener("abort", () => rowAbort?.abort(), { once: true });

  const renderEntry = () => {
    rowAbort?.abort();
    rowAbort = new AbortController();
    const listeners = { signal: rowAbort.signal };
    const expanded = row.optionsOpen;
    entry.replaceChildren();
    rowEl.replaceChildren();
    if (expanded) rowEl.dataset.expanded = "true";
    else delete rowEl.dataset.expanded;

    const draggable = !expanded && !disabled && Boolean(onReorder && dragState);
    if (draggable) {
      entry.draggable = true;
      const grip = doc.createElement("span");
      grip.className = "rsi-models-grip";
      grip.setAttribute("aria-hidden", "true");
      grip.append(icon(doc, "drag-dots"));
      entry.append(grip);
    } else {
      entry.draggable = false;
    }

    if (onReorder && dragState) {
      const rowHalf = (event: DragEvent): "before" | "after" => {
        const rect = entry.getBoundingClientRect();
        return event.clientY < rect.top + rect.height / 2 ? "before" : "after";
      };
      if (draggable) {
        entry.addEventListener("dragstart", event => {
          dragState.draggedIndex = idx;
          entry.dataset.dragging = "true";
          if (event.dataTransfer) {
            event.dataTransfer.effectAllowed = "move";
            event.dataTransfer.setData("application/x-rsi-model-order", String(position));
          }
        }, listeners);
        entry.addEventListener("dragend", () => {
          dragState.draggedIndex = null;
          delete entry.dataset.dragging;
          delete entry.dataset.dropTarget;
        }, listeners);
      }
      entry.addEventListener("dragover", event => {
        if (disabled || dragState.draggedIndex === null || dragState.draggedIndex === idx) return;
        event.preventDefault();
        if (event.dataTransfer) event.dataTransfer.dropEffect = "move";
        entry.dataset.dropTarget = rowHalf(event);
      }, listeners);
      entry.addEventListener("dragleave", event => {
        if (event.relatedTarget instanceof Node && entry.contains(event.relatedTarget)) return;
        delete entry.dataset.dropTarget;
      }, listeners);
      entry.addEventListener("drop", event => {
        if (disabled || dragState.draggedIndex === null) return;
        event.preventDefault();
        const from = dragState.draggedIndex;
        const half = rowHalf(event);
        dragState.draggedIndex = null;
        delete entry.dataset.dropTarget;
        const insertion = idx + (half === "after" ? 1 : 0);
        const to = insertion > from ? insertion - 1 : insertion;
        if (from !== to) onReorder(from, to);
      }, listeners);
    }

    const modelLabel = t("settings.models.modelId");
    const nameLabel = t("settings.models.modelName");
    const contextLabel = t("settings.models.contextWindow");
    const outputLabel = t("settings.models.maxOutput");

    let ctxInput: HTMLInputElement | undefined;
    let outInput: HTMLInputElement | undefined;

    if (expanded) {
      const idField = doc.createElement("label");
      idField.className = "rsi-models-model-field";
      const idInput = doc.createElement("input");
      idInput.id = `rsi-model-id-${idx}`;
      idInput.type = "text";
      idInput.className = "rsi-models-input";
      idInput.placeholder = modelLabel;
      idInput.value = row.id;
      idInput.disabled = disabled;
      idInput.spellcheck = false;
      idInput.setAttribute("aria-label", `${modelLabel} ${position}`);
      idInput.addEventListener("input", () => {
        row.id = idInput.value;
        const auto = supplementDiscoveredModel(
          { provider: d.provider, endpoint: d.endpoint, slot: d.slot },
          { id: row.id.trim() },
        );
        if (auto.context_window_tokens && !row.contextText) {
          row.contextText = formatCapacity(auto.context_window_tokens);
          if (ctxInput) ctxInput.value = row.contextText;
        }
        if (auto.max_output_tokens && !row.outputText) {
          row.outputText = formatCapacity(auto.max_output_tokens);
          if (outInput) outInput.value = row.outputText;
        }
      }, listeners);
      idInput.addEventListener("blur", () => {
        const trimmed = idInput.value.trim();
        if (trimmed !== idInput.value) {
          row.id = trimmed;
          idInput.value = trimmed;
        }
      }, listeners);
      idField.append(idInput);

      const nameField = doc.createElement("label");
      nameField.className = "rsi-models-model-field rsi-models-name-field";
      const nameFieldLabel = doc.createElement("span");
      nameFieldLabel.className = "rsi-models-model-field-label rsi-models-name-label";
      nameFieldLabel.textContent = nameLabel;
      const nameInput = doc.createElement("input");
      nameInput.id = `rsi-model-name-${idx}`;
      nameInput.type = "text";
      nameInput.className = "rsi-models-input";
      nameInput.placeholder = t("settings.models.modelNamePlaceholder");
      nameInput.value = row.name;
      nameInput.disabled = disabled;
      nameInput.setAttribute("aria-label", `${nameLabel} ${position}`);
      nameInput.addEventListener("input", () => {
        row.name = nameInput.value;
      }, listeners);
      nameInput.addEventListener("blur", () => {
        const trimmed = nameInput.value.trim();
        if (trimmed !== nameInput.value) {
          row.name = trimmed;
          nameInput.value = trimmed;
        }
      }, listeners);
      nameField.append(nameFieldLabel, nameInput);

      rowEl.append(idField, nameField);
    } else {
      const summary = doc.createElement("div");
      summary.className = "rsi-models-summary";
      const idSpan = doc.createElement("span");
      idSpan.className = "rsi-models-summary-id";
      const trimmedId = row.id.trim();
      if (!trimmedId) {
        idSpan.dataset.unnamed = "true";
        idSpan.textContent = modelLabel;
      } else {
        idSpan.textContent = trimmedId;
      }
      summary.append(idSpan);
      const customName = row.name.trim();
      const name = customName || (setupEndpoint && DEEPSEEK_CATALOG_NAMES.get(trimmedId));
      if (name) {
        const nameSpan = doc.createElement("span");
        nameSpan.className = "rsi-models-summary-name";
        nameSpan.textContent = name;
        if (setupEndpoint && !customName) {
          const sync = () => {
            nameSpan.hidden = d.endpoint.trim().replace(/\/+$/, "") !== DEFAULT_ENDPOINT_BY_KIND.deepseek;
          };
          setupEndpoint.addEventListener("input", sync, listeners);
          sync();
        }
        summary.append(" ", nameSpan);
      }
      summary.addEventListener("click", () => {
        row.optionsOpen = true;
        renderEntry();
      }, listeners);
      rowEl.append(summary);
    }

    const toggleBtn = doc.createElement("button");
    toggleBtn.type = "button";
    toggleBtn.className = "rsi-models-icon-btn";
    toggleBtn.dataset.action = `toggle-model-row-${idx}`;
    toggleBtn.setAttribute("aria-label", t("settings.models.modelOptionsRow", { row: position }));
    toggleBtn.setAttribute("aria-expanded", String(expanded));
    toggleBtn.title = t("settings.models.modelOptions");
    toggleBtn.append(icon(doc, expanded ? "chevron-down" : "chevron-right"));
    toggleBtn.addEventListener("click", () => {
      row.optionsOpen = !row.optionsOpen;
      renderEntry();
      entry.querySelector<HTMLButtonElement>(`[data-action="toggle-model-row-${idx}"]`)?.focus();
    }, listeners);
    rowEl.append(toggleBtn);

    const rmBtn = doc.createElement("button");
    rmBtn.type = "button";
    rmBtn.className = "rsi-models-icon-btn is-danger";
    rmBtn.dataset.action = `remove-model-row-${idx}`;
    rmBtn.setAttribute("aria-label", t("settings.models.removeModel", { row: position }));
    rmBtn.title = t("settings.models.removeModel", { row: position });
    rmBtn.disabled = disabled || !removable;
    rmBtn.append(icon(doc, "trash"));
    rmBtn.addEventListener("click", () => {
      if (!rmBtn.disabled) onRemove();
    }, listeners);
    rowEl.append(rmBtn);

    if (expanded) {
      const advanced = doc.createElement("div");
      advanced.className = "rsi-models-advanced";

      ctxInput = doc.createElement("input");
      ctxInput.type = "text";
      ctxInput.className = "rsi-models-input";
      ctxInput.placeholder = "128K";
      ctxInput.value = row.contextText;
      ctxInput.disabled = disabled;
      ctxInput.setAttribute("aria-label", `${contextLabel} ${position}`);
      ctxInput.addEventListener("input", () => {
        row.contextText = ctxInput!.value;
      }, listeners);

      outInput = doc.createElement("input");
      outInput.type = "text";
      outInput.className = "rsi-models-input";
      outInput.placeholder = "8192";
      outInput.value = row.outputText;
      outInput.disabled = disabled;
      outInput.setAttribute("aria-label", `${outputLabel} ${position}`);
      outInput.addEventListener("input", () => {
        row.outputText = outInput!.value;
      }, listeners);

      advanced.append(
        makeLabeledField(doc, `rsi-model-ctx-${idx}`, contextLabel, ctxInput),
        makeLabeledField(doc, `rsi-model-out-${idx}`, outputLabel, outInput),
      );

      // Input types: Text (always enabled) & Image checkbox matching ModelInputTypes.tsx
      const baseCfg = d.baseDefinition?.provider === d.provider ? d.baseDefinition.config : undefined;
      const inheritedImages = inheritedImagesForModel(d.provider, row.id, baseCfg);
      const effectiveImages = row.imageInput === "inherit" ? inheritedImages : row.imageInput === "enabled";

      const inputTypes = doc.createElement("fieldset");
      inputTypes.className = "rsi-models-input-types";
      inputTypes.setAttribute("aria-label", `${t("settings.models.inputTypes")} ${position}`);
      const legend = doc.createElement("legend");
      legend.className = "rsi-models-model-field-label";
      legend.textContent = t("settings.models.inputTypes");
      const choices = doc.createElement("div");
      choices.className = "rsi-models-input-choices";

      const textCb = createStyledCheckbox(doc, {
        label: t("settings.models.modelInputText"),
        checked: true,
        disabled: true,
      }, listeners.signal);
      const imageCb = createStyledCheckbox(doc, {
        label: t("settings.models.modelInputImage"),
        checked: effectiveImages,
        disabled,
        id: `rsi-model-img-${idx}`,
        dataset: { modelImage: String(idx) },
        onChange: checked => {
          row.imageInput = checked ? "enabled" : "disabled";
        },
      }, listeners.signal);
      choices.append(textCb.label, imageCb.label);
      inputTypes.append(legend, choices);
      advanced.append(inputTypes);

      // Reasoning levels matching ModelReasoningEfforts.tsx
      const reasoningGroup = doc.createElement("div");
      reasoningGroup.className = "rsi-models-reasoning";
      reasoningGroup.setAttribute("role", "group");
      reasoningGroup.setAttribute("aria-label", `${t("settings.models.reasoning")} ${position}`);

      let reasoningAbort: AbortController | undefined;
      listeners.signal.addEventListener("abort", () => reasoningAbort?.abort(), {once:true});
      const renderReasoning = (focus?: number | "switch" | "add") => {
        reasoningAbort?.abort();
        reasoningAbort = new AbortController();
        const levelListeners = {signal:reasoningAbort.signal};
        let target: HTMLElement | undefined;
        reasoningGroup.replaceChildren();
        const head = doc.createElement("div");
        head.className = "rsi-models-reasoning-head";

        const labelSpan = doc.createElement("span");
        labelSpan.className = "rsi-models-model-field-label rsi-models-reasoning-label";
        labelSpan.textContent = t("settings.models.reasoning");
        const fixedLevels = FIXED_LEVELS[d.provider];
        appendModelHelp(labelSpan, `rsi-model-reasoning-help-${idx}`, t("settings.models.reasoningHelp"),
          t(fixedLevels ? "settings.models.reasoningFixedHelp" : "settings.models.reasoningHelpText"));

        const rightControls = doc.createElement("span");
        rightControls.className = "rsi-models-reasoning-controls";

        if (row.reasoning.mode !== "inherit" || row.imageInput !== "inherit") {
          const resetBtn = doc.createElement("button");
          resetBtn.type = "button";
          resetBtn.className = "rsi-models-text-action";
          resetBtn.dataset.action = `reset-model-options-${idx}`;
          resetBtn.textContent = t("settings.models.resetModelOptions");
          resetBtn.disabled = disabled;
          resetBtn.addEventListener("click", () => {
            row.imageInput = "inherit";
            row.reasoning = emptyReasoningDraft();
            renderEntry();
            entry.querySelector<HTMLElement>('[data-model-reasoning-switch]')?.focus();
          }, levelListeners);
          rightControls.append(resetBtn);
        } else if (d.provider === "deepseek") {
          const disableBtn = doc.createElement("button");
          disableBtn.type = "button";
          disableBtn.className = "rsi-models-text-action";
          disableBtn.dataset.action = `disable-model-reasoning-${idx}`;
          disableBtn.textContent = t("settings.models.reasoningDisable");
          disableBtn.disabled = disabled;
          disableBtn.addEventListener("click", () => {
            row.reasoning = { mode: "none", levels: [], defaultLevel: null };
            renderReasoning("switch");
          }, levelListeners);
          rightControls.append(disableBtn);
        }

        const sw = createSwitchControl(doc, {
          label: `${t("settings.models.reasoning")} ${position}`,
          checked: row.reasoning.mode === "custom",
          disabled,
          dataset: { modelReasoningSwitch: String(idx) },
          onChange: checked => {
            if (checked) {
              row.reasoning.mode = "custom";
              if (row.reasoning.levels.length === 0) {
                const defaults = d.provider === "deepseek" ? ["off", "low", "high", "max"] : ["low", "medium", "high"];
                row.reasoning.levels = defaults.map(level => ({
                  level,
                  apiValue: "",
                  useProtocolDisable: level === "off",
                }));
                row.reasoning.defaultLevel = d.provider === "deepseek" ? "high" : null;
              }
            } else {
              row.reasoning.mode = "none";
              row.reasoning.levels = [];
              row.reasoning.defaultLevel = null;
            }
            renderReasoning("switch");
          },
        }, levelListeners.signal);
        if (focus === "switch") target = sw;
        rightControls.append(sw);
        head.append(labelSpan, rightControls);
        reasoningGroup.append(head);

        if (row.reasoning.mode === "none") {
          const note = doc.createElement("p");
          note.className = "rsi-models-hint";
          note.textContent = t("settings.models.reasoningNone");
          reasoningGroup.append(note);
        } else if (row.reasoning.mode === "custom") {
          const offered = fixedLevels ?? CONFIGURABLE_LEVELS;
          const used = new Set(row.reasoning.levels.map(item => item.level));

          if (row.reasoning.levels.length > 0) {
            const cols = doc.createElement("div");
            cols.className = "rsi-models-reasoning-row";
            cols.setAttribute("aria-hidden", "true");
            const lCol = doc.createElement("span");
            lCol.className = "rsi-models-model-field-label";
            lCol.textContent = t("settings.models.reasoningLevel");
            const vCol = doc.createElement("span");
            vCol.className = "rsi-models-model-field-label";
            vCol.textContent = t("settings.models.reasoningApiValue");
            cols.append(lCol, vCol);
            reasoningGroup.append(cols);
          }

          row.reasoning.levels.forEach((levelEntry, levelIdx) => {
            const line = doc.createElement("div");
            line.className = "rsi-models-reasoning-row";
            line.dataset.reasoningLevelIndex = String(levelIdx);

            const levelSelect = doc.createElement("select");
            levelSelect.className = "rsi-models-input rsi-models-select";
            levelSelect.disabled = disabled;
            levelSelect.setAttribute("aria-label", `${t("settings.models.reasoningLevel")} ${levelIdx + 1}`);
            const levelChoices = offered.includes(levelEntry.level) ? offered : [levelEntry.level, ...offered];
            for (const choice of levelChoices) {
              if (choice !== levelEntry.level && used.has(choice)) continue;
              const opt = doc.createElement("option");
              opt.value = choice;
              opt.textContent = choice;
              opt.selected = choice === levelEntry.level;
              levelSelect.append(opt);
            }
            levelSelect.addEventListener("change", () => {
              const prev = levelEntry.level;
              const next = levelSelect.value;
              if (row.reasoning.defaultLevel === prev) row.reasoning.defaultLevel = next;
              levelEntry.level = next;
              if (next === "off") {
                levelEntry.apiValue = "";
                levelEntry.useProtocolDisable = true;
              } else if (prev === "off") {
                levelEntry.apiValue = "";
                levelEntry.useProtocolDisable = false;
              }
              renderReasoning(levelIdx);
            }, levelListeners);
            if (focus === levelIdx) target = levelSelect;
            line.append(levelSelect);

            const wireInput = doc.createElement("input");
            wireInput.type = "text";
            wireInput.className = "rsi-models-input rsi-models-mono-input";
            wireInput.spellcheck = false;
            if (d.provider === "gemini") {
              wireInput.disabled = true;
              wireInput.value = levelEntry.level.toUpperCase();
              wireInput.setAttribute("aria-label", t("settings.models.reasoningApiValue"));
            } else if (d.provider === "deepseek") {
              wireInput.disabled = true;
              wireInput.dataset.deepseekFixedMapping = levelEntry.level;
              const refreshMapping = () => {
                const protoName = d.deepseekProtocol === "responses" ? "/responses" : "/chat/completions";
                wireInput.value = `${deepseekFixedMapping(d.deepseekProtocol, levelEntry.level)} · ${protoName}`;
              };
              refreshMapping();
              protocolSelect?.addEventListener("change", refreshMapping, levelListeners);
              wireInput.setAttribute("aria-label", `${levelEntry.level} ${t("settings.models.reasoningApiValue")}`);
            } else {
              wireInput.disabled = disabled;
              wireInput.dataset.reasoningApiValue = levelEntry.level;
              wireInput.value = levelEntry.level === "off" && levelEntry.useProtocolDisable ? "" : levelEntry.apiValue;
              wireInput.placeholder = levelEntry.level === "off"
                ? t("settings.models.reasoningOffPlaceholder")
                : levelEntry.level;
              wireInput.setAttribute("aria-label", `${levelEntry.level} ${t("settings.models.reasoningApiValue")}`);
              wireInput.addEventListener("input", () => {
                levelEntry.apiValue = wireInput.value;
                if (levelEntry.level === "off") {
                  levelEntry.useProtocolDisable = wireInput.value.trim() === "";
                }
              }, levelListeners);
            }
            line.append(wireInput);

            const rmLevelBtn = doc.createElement("button");
            rmLevelBtn.type = "button";
            rmLevelBtn.className = "rsi-models-icon-btn is-danger";
            rmLevelBtn.disabled = disabled;
            rmLevelBtn.dataset.action = `remove-reasoning-level-${idx}-${levelIdx}`;
            rmLevelBtn.setAttribute("aria-label", t("settings.models.reasoningRemoveLevel", { level: levelEntry.level }));
            rmLevelBtn.title = t("settings.models.reasoningRemoveLevel", { level: levelEntry.level });
            rmLevelBtn.append(icon(doc, "trash"));
            rmLevelBtn.addEventListener("click", () => {
              row.reasoning.levels.splice(levelIdx, 1);
              if (row.reasoning.defaultLevel === levelEntry.level) row.reasoning.defaultLevel = null;
              const remaining = row.reasoning.levels.length;
              renderReasoning(remaining ? Math.min(levelIdx, remaining - 1) : "add");
            }, levelListeners);
            line.append(rmLevelBtn);
            reasoningGroup.append(line);
          });

          const nextUnused = offered.find(choice => !used.has(choice));
          const addLevelBtn = doc.createElement("button");
          addLevelBtn.type = "button";
          addLevelBtn.className = "rsi-models-add-model-btn";
          addLevelBtn.dataset.action = `add-reasoning-level-${idx}`;
          addLevelBtn.disabled = disabled || !nextUnused || row.reasoning.levels.length >= 16;
          addLevelBtn.append(icon(doc, "plus-sm"));
          addLevelBtn.append(t("settings.models.reasoningAddLevel"));
          addLevelBtn.addEventListener("click", () => {
            if (!nextUnused) return;
            row.reasoning.levels.push({
              level: nextUnused,
              apiValue: "",
              useProtocolDisable: nextUnused === "off",
            });
            renderReasoning(row.reasoning.levels.length - 1);
          }, levelListeners);
          if (focus === "add") target = addLevelBtn;
          reasoningGroup.append(addLevelBtn);

          const defaultSelect = doc.createElement("select");
          defaultSelect.className = "rsi-models-input rsi-models-select";
          defaultSelect.dataset.modelReasoningDefault = String(idx);
          defaultSelect.disabled = disabled || row.reasoning.levels.length === 0;
          const noneOpt = doc.createElement("option");
          noneOpt.value = "";
          noneOpt.textContent = t("settings.models.reasoningDefaultNone");
          noneOpt.selected = row.reasoning.defaultLevel === null;
          defaultSelect.append(noneOpt);
          for (const entryItem of row.reasoning.levels) {
            const opt = doc.createElement("option");
            opt.value = entryItem.level;
            opt.textContent = entryItem.level;
            opt.selected = row.reasoning.defaultLevel === entryItem.level;
            defaultSelect.append(opt);
          }
          defaultSelect.addEventListener("change", () => {
            row.reasoning.defaultLevel = defaultSelect.value || null;
          }, levelListeners);
          reasoningGroup.append(
            makeLabeledField(doc, `rsi-model-reason-def-${idx}`, t("settings.models.reasoningDefault"), defaultSelect),
          );
        }
        target?.focus();
      };

      renderReasoning();
      advanced.append(reasoningGroup);
      rowEl.append(advanced);
    }

    entry.append(rowEl);
  };

  renderEntry();
  return entry;
}

/**
 * Mount the retry-policy editor aligned with `RetryPolicyEditor.tsx`:
 * mode select (`Default` / `Disabled` / `Custom`), lazily mounted error-code checkboxes,
 * max retries, regeneration toggle, and a nested `<details>` Backoff fold.
 */
export function mountRetryPolicyEditor(
  doc: Document,
  d: ProviderEditorDraft,
  disabled: boolean,
  signal: AbortSignal,
): HTMLDivElement {
  const wrap = doc.createElement("div");
  wrap.className = "rsi-models-field";
  wrap.dataset.section = "retry-policy";
  wrap.setAttribute("role", "group");
  wrap.setAttribute("aria-labelledby", "rsi-retry-policy-label");

  const labelRow = doc.createElement("div");
  labelRow.className = "rsi-models-field-label-row";
  const labelSpan = doc.createElement("span");
  labelSpan.id = "rsi-retry-policy-label";
  labelSpan.className = "rsi-models-field-label";
  labelSpan.textContent = t("settings.models.retryHeading");
  labelRow.append(labelSpan);

  const resetBtn = doc.createElement("button");
  resetBtn.type = "button";
  resetBtn.className = "rsi-models-text-action";
  resetBtn.dataset.action = "reset-retry-policy";
  resetBtn.textContent = t("settings.models.retryReset");
  resetBtn.disabled = disabled;
  labelRow.append(resetBtn);

  const modeSelect = doc.createElement("select");
  modeSelect.id = "rsi-retry-mode";
  modeSelect.className = "rsi-models-input rsi-models-select";
  modeSelect.dataset.retryMode = "true";
  modeSelect.setAttribute("aria-labelledby", labelSpan.id);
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

  const body = doc.createElement("div");
  body.className = "rsi-models-retry-body";

  let bodyAbort: AbortController | undefined;
  signal.addEventListener("abort", () => bodyAbort?.abort(), { once: true });

  const renderBody = () => {
    bodyAbort?.abort();
    bodyAbort = new AbortController();
    const listeners = { signal: bodyAbort.signal };
    body.replaceChildren();
    resetBtn.hidden = d.retry.mode === "inherit";
    body.hidden = d.retry.mode !== "custom";
    if (d.retry.mode !== "custom") return;

    const kindsFieldset = doc.createElement("fieldset");
    kindsFieldset.className = "rsi-models-input-types";
    const legend = doc.createElement("legend");
    legend.className = "rsi-models-model-field-label";
    legend.textContent = t("settings.models.retryKinds");
    kindsFieldset.append(legend);
    const kindsGrid = doc.createElement("div");
    kindsGrid.className = "rsi-models-retry-codes";
    const allKinds = [...new Set([...RETRY_KINDS, ...d.retry.kinds])];
    for (const kind of allKinds) {
      const key = `settings.models.retryKind.${kind}`;
      const translated = t(key);
      const { label } = createStyledCheckbox(doc, {
        label: translated === key ? kind : translated,
        checked: d.retry.kinds.includes(kind),
        disabled,
        dataset: { retryKind: kind },
        onChange: checked => {
          if (checked) {
            if (!d.retry.kinds.includes(kind)) d.retry.kinds.push(kind);
          } else {
            d.retry.kinds = d.retry.kinds.filter(item => item !== kind);
          }
        },
      }, listeners.signal);
      kindsGrid.append(label);
    }
    kindsFieldset.append(kindsGrid);
    body.append(kindsFieldset);

    const codes = doc.createElement("fieldset");
    codes.className = "rsi-models-input-types";
    const caption = doc.createElement("legend");
    caption.className = "rsi-models-model-field-label";
    caption.textContent = t("settings.models.retryCodes");
    const choices = doc.createElement("div");
    choices.className = "rsi-models-retry-codes";
    const field = doc.createElement("input");
    field.className = "rsi-models-input";
    field.id = "rsi-retry-code";
    field.setAttribute("aria-label", caption.textContent);
    field.autocomplete = "off";
    field.spellcheck = false;
    field.autocapitalize = "none";
    field.value = d.retry.codeText;
    field.disabled = disabled;
    const add = doc.createElement("button");
    add.type = "button";
    add.dataset.action = "add-retry-code";
    add.className = "rsi-models-btn-secondary";
    add.textContent = t("settings.models.retryAddCode");
    add.disabled = disabled || !field.value;
    const row = doc.createElement("div");
    row.className = "rsi-models-retry-add";
    row.append(field, add);
    const error = doc.createElement("p");
    error.className = "rsi-models-error";
    error.id = "rsi-retry-code-error";
    error.setAttribute("role", "alert");
    error.hidden = true;
    field.setAttribute("aria-describedby", error.id);
    const clearError = () => {
      error.hidden = true;
      field.removeAttribute("aria-invalid");
    };
    const addChoice = (code: string, checked: boolean) => {
      const choice = createStyledCheckbox(doc, {
        label: code, checked, disabled, dataset: { retryCode: code },
        onChange: enabled => {
          d.retry.codes.set(code, enabled);
          clearError();
        },
      }, listeners.signal);
      choices.append(choice.label);
    };
    for (const [code, enabled] of d.retry.codes) addChoice(code, enabled);
    field.addEventListener("input", () => {
      d.retry.codeText = field.value;
      add.disabled = !field.value;
      clearError();
    }, listeners);
    const commit = () => {
      if (add.disabled) return;
      const result = retryCodes(d.retry);
      if (typeof result === "string") {
        error.textContent = result;
        error.hidden = false;
        field.setAttribute("aria-invalid", "true");
      } else {
        const code = d.retry.codeText.trim();
        if (d.retry.codes.has(code)) {
          for (const item of choices.querySelectorAll("input")) {
            if (item.dataset.retryCode === code) item.checked = true;
          }
        } else {
          addChoice(code, true);
        }
        d.retry.codes.set(code, true);
        field.value = d.retry.codeText = "";
        add.disabled = true;
        clearError();
      }
      field.focus();
    };
    add.addEventListener("click", commit, listeners);
    field.addEventListener("keydown", event => {
      if (event.key !== "Enter" || event.isComposing) return;
      event.preventDefault();
      commit();
    }, listeners);
    codes.append(caption, choices, row, error);
    body.append(codes);

    const makeNumInput = (
      id: string,
      labelKey: string,
      value: string,
      onInput: (val: string) => void,
      extraClass = "",
    ) => {
      const input = doc.createElement("input");
      input.type = "text";
      input.inputMode = "numeric";
      input.className = "rsi-models-input";
      input.value = value;
      input.disabled = disabled;
      input.addEventListener("input", () => onInput(input.value), listeners);
      return makeLabeledField(doc, id, t(labelKey), input, extraClass);
    };

    body.append(
      makeNumInput("rsi-retry-max", "settings.models.retryMaxRetries", d.retry.maxRetriesText, v => {
        d.retry.maxRetriesText = v;
      }, "rsi-models-retry-count"),
    );

    const regenCb = createStyledCheckbox(doc, {
      label: t("settings.models.retryRegenerate"),
      checked: d.retry.allowRegeneration,
      disabled,
      id: "rsi-retry-regen",
      onChange: checked => {
        d.retry.allowRegeneration = checked;
      },
    }, listeners.signal);
    const regenWarn = doc.createElement("p");
    regenWarn.className = "rsi-models-hint rsi-retry-warn";
    regenWarn.textContent = t("settings.models.retryRegenerateWarn");
    body.append(regenCb.label, regenWarn);

    // Nested Backoff disclosure matching RetryPolicyEditor.tsx `.retryFold`
    const backoffDetails = doc.createElement("details");
    backoffDetails.className = "rsi-models-retry-fold";
    backoffDetails.open = d.retry.backoffOpen;
    const backoffSummary = doc.createElement("summary");
    backoffSummary.className = "rsi-models-customized-summary";
    backoffSummary.textContent = t("settings.models.retryBackoff");
    const backoffGrid = doc.createElement("div");
    backoffGrid.className = "rsi-models-retry-backoff";
    backoffGrid.append(
      makeNumInput("rsi-retry-initial-delay", "settings.models.retryInitialDelay", d.retry.initialDelayText, v => {
        d.retry.initialDelayText = v;
      }),
      makeNumInput("rsi-retry-max-delay", "settings.models.retryMaxDelay", d.retry.maxDelayText, v => {
        d.retry.maxDelayText = v;
      }),
      makeNumInput("rsi-retry-jitter", "settings.models.retryJitter", d.retry.jitterText, v => {
        d.retry.jitterText = v;
      }),
    );
    backoffDetails.addEventListener("toggle", () => {
      d.retry.backoffOpen = backoffDetails.open;
    }, listeners);
    backoffDetails.append(backoffSummary, backoffGrid);
    body.append(backoffDetails);
  };

  modeSelect.addEventListener("change", () => {
    d.retry.mode = modeSelect.value as RetryModeDraft;
    renderBody();
    modeSelect.focus();
  }, { signal });

  resetBtn.addEventListener("click", () => {
    d.retry = readRetryDraft(d.provider);
    modeSelect.value = "inherit";
    renderBody();
  }, { signal });

  wrap.append(labelRow, modeSelect, body);
  renderBody();
  return wrap;
}
