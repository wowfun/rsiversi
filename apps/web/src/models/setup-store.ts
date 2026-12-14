import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { systemPresetText, t } from "../kernel/i18n.ts";
import { createStore } from "../kernel/store.ts";

export const CONFIG_API = "rsi-configuration-api/12";
export const MODELS_API = "rsi-ai-models-api/3";
export const SETTINGS_API = "rsi-settings-api/6";

export interface AgentPresetRow {
  id: string;
  name: string | null;
  description: string | null;
  source: "system" | "configured" | "user";
  broken: string | null;
}

export interface AgentPresetControl {
  id: string;
  plugin: string;
  enabled: boolean;
}

export interface AgentPresetDraft {
  content: string;
  changes?: Record<string, boolean>;
}

type PresetForm = {content: string | null; controls: AgentPresetControl[]};
type PresetSource = PresetForm & {id: string; format: "toml"; content: string; revision: string | null};
export type PresetWrite =
  | {action: "copy"; source: string; id: string; name: string}
  | {action: "edit"; id: string; expected: string; draft: AgentPresetDraft}
  | {action: "delete"; id: string; expected: string};

export type ProviderKind = "deepseek" | "openai" | "openai-compatible";

export const PROVIDER_OWNER_BY_KIND: Record<ProviderKind, string> = {
  deepseek: "rsi.ai.provider.deepseek",
  openai: "rsi.ai.provider.openai",
  "openai-compatible": "rsi.ai.provider.openai-compatible",
};

export const DEFAULT_ENDPOINT_BY_KIND: Record<ProviderKind, string> = {
  deepseek: "https://api.deepseek.com",
  openai: "https://api.openai.com",
  "openai-compatible": "",
};

export type PermissionMode = "read-only" | "workspace-write" | "danger-full-access";
export interface PermissionPolicy {
  preset: string | null;
  sandbox: PermissionMode;
  approval: "ask" | "never";
}
type AgentDefaults = SettingsVersionWire & {value: {
  default_model?: ModelRefWire | null;
  default_reasoning_effort?: string | null;
  sandbox?: PermissionMode;
  permission_default?: PermissionPolicy;
}};

export interface ModelRefWire {
  deployment: string;
  model: string;
}

export interface ModelSelectionWire {
  model: ModelRefWire;
  reasoning_effort: string | null;
}

export interface LanguageModelLimitsWire {
  context_window_tokens: number;
  default_output_reserve_tokens: number;
  max_output_reserve_tokens: number;
}

export interface ReasoningEffortProfileWire {
  supported: string[];
  default: string | null;
}

export interface LanguageProfileWire {
  context_window_tokens: number;
  default_output_reserve_tokens: number;
  max_output_reserve_tokens: number;
  tool_dialect: string;
  supports_freeform_tools: boolean;
  image_tool_result: unknown;
  accepted_provider_extensions: unknown[];
  reasoning_efforts: ReasoningEffortProfileWire;
  default_output_tokens?: number | null;
}

export interface LanguageModelDescriptionWire {
  model: ModelRefWire;
  profile: LanguageProfileWire;
  config_generation: number;
  endpoint_fingerprint: string;
  protocol: string;
  transport: string;
  provider_family: string;
}

export interface DiscoveredModelWire {
  id: string;
  name?: string | null;
  context_window_tokens?: number | null;
  max_output_tokens?: number | null;
}

export interface DiscoveryRequestWire {
  provider: ProviderKind;
  endpoint: string;
  slot: string;
}

export interface CredentialStatusWire {
  availability:
    | { kind: "configured"; source: { kind: "keyring" | "file" } | { kind: "environment"; variable: string } }
    | { kind: "missing" }
    | { kind: "unavailable"; reason: string };
  editable: boolean;
  store_path?: string | null;
}

export interface ManagedProviderWire {
  provider: ProviderKind;
  config: Record<string, unknown>;
}

export type ProviderQuota =
  | { status: "available"; sufficient: boolean; balances: { unit: string; remaining: string }[] }
  | { status: "unsupported" | "unavailable" | "expired" };

export interface ProvidersSnapshotWire {
  desired_revision: string;
  applied_revision: string;
  deployments: ManagedProviderWire[];
  applying: boolean;
  diagnostic: string | null;
}

export interface SettingsVersionWire {
  scope_id: string;
  revision: number;
}

type PresetSettings = SettingsVersionWire & { value: { default: string } };

type SetupMessage = string | [string, Record<string, string | number>?];

export function setupMessage(message: SetupMessage): string {
  return typeof message === "string" ? message : t(...message);
}

export interface SetupReceipt {
  operation: string;
  outcome: "confirmed" | "failed" | "unknown";
  message: SetupMessage;
}

export interface HostPluginPage {
  offset: number;
  next_offset: number | null;
  total: number;
  plugins: Array<{
    instance: string;
    desired_plugin: string | null;
    enabled: boolean;
    observed: { plugin: string; state: string } | null;
  }>;
}

export const HOST_PLUGIN_PAGE_SIZE = 32;

export interface ProfileTarget {
  root: string;
  profile: string;
  leaf: string;
}

export interface LeafPreview {
  host_epoch: string;
  target: ProfileTarget;
  plugin: string;
  digest: string;
  previous_version: string;
  previous_enabled: boolean;
  enabled: boolean;
  effective_enabled: boolean;
}

export type LeafOutcome =
  | {state:"pending" | "unknown"}
  | {state:"saved"; version: string | null; directory_synced: boolean; application: string}
  | {state:"failed"; failure:{kind: string}};

export interface ProfileCatalogPage {
  selected: string | null;
  root: string | null;
  profiles: string[];
  leaves: Array<{
    target: ProfileTarget;
    plugin: string;
    enabled: boolean;
    allowed: string[];
  }>;
  next: string | null;
}

export interface SetupModelState {
  loading: boolean;
  busyOperation: string | null;
  allowed: boolean;
  providersSnapshot: ProvidersSnapshotWire | null;
  credentialByKey: Record<string, CredentialStatusWire>;
  configuredModels: ModelRefWire[];
  latestDescription: LanguageModelDescriptionWire | null;
  agentSettingsVersion: SettingsVersionWire | null;
  defaultPermission: PermissionMode | null;
  defaultModel: ModelRefWire | null;
  defaultReasoningEffort: string | null;
  discoveryRequest: DiscoveryRequestWire | null;
  discoveredModels: DiscoveredModelWire[];
  receipts: SetupReceipt[];
  lastDiagnostic: string | null;
}

const CAPACITY_PATTERN = /^(\d+(?:\.\d+)?)([km])?$/i;
const CAPACITY_SCALE: Record<string, number> = { k: 1_000, m: 1_000_000 };
const IDENTIFIER_RE = /^[A-Za-z0-9._-]{1,128}$/;

export function modelRouteKey(ref: ModelRefWire): string {
  return `${ref.deployment} / ${ref.model}`;
}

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
  if (!Number.isInteger(value) || value <= 0 || value > 0xffff_ffff) {
    return Number.NaN;
  }
  return value;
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
  } else if (request.provider === "deepseek" && endpoint === "https://api.deepseek.com") {
    if (model.id === "deepseek-flash" || model.id === "deepseek-v4-pro") {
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

export function credentialMapKey(provider: ProviderKind, slot: string): string {
  return `${provider}:${slot}`;
}

export function buildNewProviderDefinition(
  provider: ProviderKind,
  deploymentName?: string,
  existingDeployments: ManagedProviderWire[] = [],
): ManagedProviderWire {
  const baseName =
    deploymentName?.trim() ||
    (provider === "deepseek" ? "deepseek" : provider === "openai" ? "openai" : "compatible");
  const hasSameFamily = existingDeployments.some(d => d.provider === provider);
  const slot = hasSameFamily ? baseName : "default";
  const endpoint = DEFAULT_ENDPOINT_BY_KIND[provider];
  const config: Record<string, unknown> = {
    deployment: baseName,
    endpoint,
    credential: {
      owner: PROVIDER_OWNER_BY_KIND[provider],
      slot,
    },
    language_models: {},
  };
  if (provider === "openai") {
    config.language = true;
    config.image = false;
  } else if (provider === "openai-compatible") {
    config.path = "/v1/chat/completions";
    config.allow_image_input = false;
  } else {
    config.protocol = "responses";
  }
  return { provider, config };
}

export class SetupController {
  readonly mux: MuxClient;
  readonly store = createStore<SetupModelState>({
    loading: false,
    busyOperation: null,
    allowed: false,
    providersSnapshot: null,
    credentialByKey: {},
    configuredModels: [],
    latestDescription: null,
    agentSettingsVersion: null,
    defaultPermission: null,
    defaultModel: null,
    defaultReasoningEffort: null,
    discoveryRequest: null,
    discoveredModels: [],
    receipts: [],
    lastDiagnostic: null,
  });

  #modelRead?: AbortController;
  readonly #descriptions = new Map<string, LanguageModelDescriptionWire>();
  #describeInFlight = new Map<string, Promise<LanguageModelDescriptionWire | null>>();

  constructor(mux: MuxClient) {
    this.mux = mux;
  }

  #pushReceipt(
    operation: string,
    outcome: "confirmed" | "failed" | "unknown",
    message: SetupMessage,
  ): void {
    this.store.setState(s => ({
      ...s,
      receipts: [{ operation, outcome, message }, ...s.receipts.slice(0, 2)],
      lastDiagnostic: outcome === "confirmed" ? null : setupMessage(message),
    }));
  }

  #beginModelRead(): AbortSignal {
    this.#modelRead?.abort();
    this.#modelRead = new AbortController();
    return this.#modelRead.signal;
  }

  async refreshConfiguredModels(signal = this.#beginModelRead()): Promise<void> {
    const routes: ModelRefWire[] = [];
    let after: ModelRefWire | null = null;
    try {
      for (;;) {
        const page = await this.mux.call<{ models: ModelRefWire[]; has_more: boolean }>(
          `/api/v2/${MODELS_API}/models/list/1/read`, { after, limit: 256 }, signal,
        );
        if (signal.aborted) return;
        if (!Array.isArray(page.models) || page.models.length > 256 || typeof page.has_more !== "boolean" ||
            (page.has_more && page.models.length !== 256)) {
          throw Error("Invalid model catalog page.");
        }
        for (const route of page.models) {
          if (typeof route?.deployment !== "string" || typeof route.model !== "string") {
            throw Error("Invalid model catalog route.");
          }
          routes.push(route);
        }
        if (!page.has_more) break;
        const next: ModelRefWire = page.models[page.models.length - 1]!;
        if (after && (next.deployment < after.deployment ||
            (next.deployment === after.deployment && next.model <= after.model))) {
          throw Error("Model catalog cursor did not advance.");
        }
        after = next;
      }
    } catch (error) {
      if (!signal.aborted) throw error;
      return;
    }
    this.#describeInFlight = new Map();
    this.#descriptions.clear();
    this.store.setState(s => ({
      ...s,
      configuredModels: routes,
      latestDescription: null,
    }));
  }

  cachedDescription(routeKey: string): LanguageModelDescriptionWire | undefined {
    return this.#descriptions.get(routeKey);
  }

  rememberDescription(description: LanguageModelDescriptionWire): void {
    this.#descriptions.set(modelRouteKey(description.model), description);
    if (this.#descriptions.size > 128) this.#descriptions.delete(this.#descriptions.keys().next().value!);
    this.store.setState(s => ({ ...s, latestDescription: description }));
  }

  async describeModel(model: ModelRefWire): Promise<LanguageModelDescriptionWire | null> {
    const key = modelRouteKey(model);
    const cached = this.#descriptions.get(key);
    if (cached) return cached;
    const pending = this.#describeInFlight;
    const inflight = pending.get(key);
    if (inflight) return inflight;

    const promise = (async () => {
      try {
        const desc = await this.mux.call<LanguageModelDescriptionWire>(
          `/api/v2/${MODELS_API}/models/describe/1/read`,
          { deployment: model.deployment, model: model.model },
        );
        if (pending !== this.#describeInFlight || !desc?.profile ||
            desc.model?.deployment !== model.deployment || desc.model.model !== model.model) return null;
        this.rememberDescription(desc);
        return desc;
      } catch {
        return null;
      } finally {
        pending.delete(key);
      }
    })();

    pending.set(key, promise);
    return promise;
  }

  #adoptAgentDefaults({scope_id, revision, value}: AgentDefaults): void {
    const previous = this.store.getSnapshot().agentSettingsVersion;
    if (previous?.scope_id === scope_id && previous.revision >= revision) return;
    const model = value.default_model;
    const defaultModel = model && typeof model.deployment === "string" && typeof model.model === "string"
      ? model : null;
    this.store.setState(s => ({
      ...s,
      agentSettingsVersion: {scope_id, revision},
      defaultModel,
      defaultReasoningEffort: typeof value.default_reasoning_effort === "string" ? value.default_reasoning_effort : null,
      defaultPermission: value.permission_default?.sandbox ?? value.sandbox ?? null,
    }));
  }

  async refreshAgentDefaults(signal?: AbortSignal): Promise<void> {
    try {
      const snap = await this.mux.call<AgentDefaults>(
        `/api/v2/${SETTINGS_API}/settings/read/1/read`, {namespace:"rsi.agent"}, signal);
      if (!signal?.aborted && typeof snap?.scope_id === "string" && Number.isSafeInteger(snap.revision) && snap.value) {
        this.#adoptAgentDefaults(snap);
      }
    } catch {
      // Optional settings surface when ungranted or absent.
    }
  }

  async refreshModelChoices(): Promise<void> {
    if (!this.store.getSnapshot().loading) await this.#readModelChoices(this.#beginModelRead());
  }

  async #readModelChoices(signal: AbortSignal): Promise<boolean> {
    const [access] = await Promise.all([
      this.mux.call<{ allowed: boolean }>(`/api/v2/${CONFIG_API}/configuration/status/1/read`, {}, signal)
        .catch(() => ({ allowed: false })),
      this.refreshConfiguredModels(signal).catch(() => {}),
      this.refreshAgentDefaults(signal),
    ]);
    if (signal.aborted) return false;
    this.store.setState(s => s.allowed === access.allowed ? s : { ...s, allowed: access.allowed });
    return access.allowed;
  }

  readProviderQuota(deployment: string, expected_revision: string, signal: AbortSignal) {
    return this.mux.call<ProviderQuota>(
      `/api/v2/${CONFIG_API}/providers/quota/1/read`, { deployment, expected_revision }, signal,
    );
  }

  readHostPlugins(offset = 0): Promise<HostPluginPage> {
    return this.mux.call<HostPluginPage>(
      `/api/v2/${CONFIG_API}/configuration/plugins/3/read`,
      { target: { kind: "host" }, offset, limit: HOST_PLUGIN_PAGE_SIZE },
    );
  }

  async readAgentPresets(signal: AbortSignal) {
    const roster = await this.mux.call<{presets: AgentPresetRow[]; default: string; version: SettingsVersionWire}>(
      `/api/v2/${CONFIG_API}/agent-presets/list/2/read`, {}, signal,
    );
    for (const row of roster.presets) {
      if (row.source !== "system") continue;
      row.name = systemPresetText(row.id, "name", row.name);
      row.description = systemPresetText(row.id, "description", row.description);
    }
    return roster;
  }

  async readPresetDocument(id: string, signal: AbortSignal) {
    const result = await this.mux.call<PresetSource>(
      `/api/v2/${CONFIG_API}/agent-presets/document/2/read`, {id}, signal,
    );
    if (result.id !== id || result.format !== "toml") throw new Error(t("preset.readError"));
    return result;
  }

  presetForm(draft: AgentPresetDraft, signal: AbortSignal) {
    return this.mux.call<PresetForm>(`/api/v2/${CONFIG_API}/agent-presets/form/1/read`, draft, signal);
  }

  async writePreset(request: PresetWrite, signal: AbortSignal) {
    const remove = request.action === "delete";
    const receipt = await this.mux.call<{id: string}>(
      `/api/v2/${CONFIG_API}/agent-presets/${remove ? "delete" : "put"}/1/mutation`,
      remove ? {id: request.id, expected: request.expected} : request, signal,
    );
    if (receipt?.id !== request.id) throw new MuxCallError("outcome_unknown", t("preset.uncertain"));
  }

  setDefaultPreset(id: string, {scope_id, revision}: SettingsVersionWire, signal: AbortSignal) {
    return this.mux.call<PresetSettings>(`/api/v2/${SETTINGS_API}/settings/set_fields/2/mutation`,
      {namespace: "rsi.agent-presets", expected: {scope_id, revision}, fields: {default: id}}, signal);
  }

  readProfilePage(profile: string | null, after: string | null, signal: AbortSignal) {
    return this.mux.call<ProfileCatalogPage>(
      `/api/v2/${CONFIG_API}/profile-leaves/catalog/4/read`, {profile, after}, signal,
    );
  }

  previewProfileLeaf(target: ProfileTarget, enabled: boolean, signal: AbortSignal) {
    return this.mux.call<LeafPreview>(
      `/api/v2/${CONFIG_API}/profile-leaves/preview/4/read`, {target, change: {kind: "enabled", enabled}}, signal,
    );
  }

  async commitProfileLeaf({target, host_epoch, digest, enabled}: LeafPreview, signal?: AbortSignal) {
    const {outcome} = await this.mux.call<{outcome: LeafOutcome}>(
      `/api/v2/${CONFIG_API}/profile-leaves/commit/4/mutation`,
      {target, change: {kind: "enabled", enabled}, host_epoch, digest}, signal,
    );
    return outcome;
  }

  async setProfileLeaf(target: ProfileTarget, enabled: boolean, signal: AbortSignal) {
    const preview = await this.previewProfileLeaf(target, enabled, signal);
    return this.commitProfileLeaf(preview, signal);
  }

  async refreshProviderSettings(): Promise<void> {
    const signal = this.#beginModelRead();
    this.store.setState(s => ({ ...s, loading: true, lastDiagnostic: null }));
    try {
      const allowed = await this.#readModelChoices(signal);
      if (signal.aborted) return;
      let providersSnapshot: ProvidersSnapshotWire | null = null;
      const credentialByKey: Record<string, CredentialStatusWire> = {};
      if (allowed) {
        providersSnapshot = await this.mux.call<ProvidersSnapshotWire>(
          `/api/v2/${CONFIG_API}/providers/read/1/read`, {}, signal,
        );
        if (signal.aborted) return;
        const credTargets = new Map<string, { provider: ProviderKind; slot: string }>();
        credTargets.set("deepseek:default", { provider: "deepseek", slot: "default" });
        for (const dep of providersSnapshot?.deployments ?? []) {
          const cred = (dep.config?.credential ?? {}) as Record<string, unknown>;
          const slot = typeof cred.slot === "string" && cred.slot ? cred.slot : "default";
          credTargets.set(credentialMapKey(dep.provider, slot), { provider: dep.provider, slot });
        }
        await Promise.all(
          Array.from(credTargets.entries()).map(async ([key, target]) => {
            const st = await this.mux
              .call<CredentialStatusWire>(
                `/api/v2/${CONFIG_API}/provider-credentials/status/2/read`,
                target, signal,
              )
              .catch(() => null);
            if (st) {
              credentialByKey[key] = st;
            }
          }),
        );
      }

      if (signal.aborted) return;
      this.store.setState(s => ({
        ...s,
        loading: false,
        allowed,
        providersSnapshot,
        credentialByKey,
      }));
    } catch (err) {
      if (signal.aborted) return;
      this.store.setState(s => ({
        ...s,
        loading: false,
        lastDiagnostic: String(err instanceof Error ? err.message : err),
      }));
    }
  }

  async checkCredentialStatus(
    provider: ProviderKind,
    slot: string,
  ): Promise<CredentialStatusWire | null> {
    try {
      const status = await this.mux.call<CredentialStatusWire>(
        `/api/v2/${CONFIG_API}/provider-credentials/status/2/read`,
        { provider, slot },
      );
      if (status) {
        this.store.setState(s => ({
          ...s,
          credentialByKey: {
            ...s.credentialByKey,
            [credentialMapKey(provider, slot)]: status,
          },
        }));
      }
      return status;
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastDiagnostic: String(err instanceof Error ? err.message : err),
      }));
      return null;
    }
  }

  async saveCredential(provider: ProviderKind, slot: string, rawSecret: string): Promise<boolean> {
    const trimmed = rawSecret.trim();
    if (!trimmed || trimmed.length > 65_536 || /[\x00-\x1f\x7f]/.test(trimmed)) {
      this.#pushReceipt(
        "credential-set",
        "failed",
        ["settings.models.keyInvalid"],
      );
      return false;
    }
    this.store.setState(s => ({ ...s, busyOperation: "credential-set", lastDiagnostic: null }));
    try {
      const receipt = await this.mux.call<{ operation?: string; removed?: unknown }>(
        `/api/v2/${CONFIG_API}/provider-credentials/set/2/mutation`,
        { provider, slot, secret: trimmed },
      );
      if (receipt?.operation !== "set" || receipt.removed !== undefined && receipt.removed !== null) {
        this.#pushReceipt(
          "credential-set",
          "unknown",
          ["settings.models.keyUnconfirmed"],
        );
        return false;
      }
      await this.checkCredentialStatus(provider, slot);
      this.store.setState(s => ({ ...s, busyOperation: null }));
      this.#pushReceipt("credential-set", "confirmed", ["settings.models.keySaved", {slot: `${provider}/${slot}`}]);
      return true;
    } catch (err) {
      if (err instanceof MuxCallError && err.kind === "outcome_unknown") {
        this.#pushReceipt(
          "credential-set",
          "unknown",
          ["settings.models.keyUnconfirmed"],
        );
      } else {
        this.#pushReceipt(
          "credential-set",
          "failed",
          String(err instanceof Error ? err.message : err),
        );
      }
      return false;
    } finally {
      this.store.setState(s => ({ ...s, busyOperation: null }));
    }
  }

  async unsetCredential(provider: ProviderKind, slot: string): Promise<boolean> {
    this.store.setState(s => ({ ...s, busyOperation: "credential-unset", lastDiagnostic: null }));
    try {
      await this.mux.call(`/api/v2/${CONFIG_API}/provider-credentials/unset/2/mutation`, {
        provider,
        slot,
      });
      await this.checkCredentialStatus(provider, slot);
      this.store.setState(s => ({ ...s, busyOperation: null }));
      this.#pushReceipt("credential-unset", "confirmed", ["settings.models.keyRemoved", {slot: `${provider}/${slot}`}]);
      return true;
    } catch (err) {
      if (err instanceof MuxCallError && err.kind === "outcome_unknown") {
        this.#pushReceipt(
          "credential-unset",
          "unknown",
          ["settings.models.removalUnconfirmed"],
        );
      } else {
        this.#pushReceipt(
          "credential-unset",
          "failed",
          String(err instanceof Error ? err.message : err),
        );
      }
      return false;
    } finally {
      this.store.setState(s => ({ ...s, busyOperation: null }));
    }
  }

  async discoverModels(
    request: DiscoveryRequestWire,
    transientSecret?: string,
  ): Promise<DiscoveredModelWire[]> {
    const cleanEndpoint = request.endpoint.trim();
    const cleanSlot = request.slot.trim() || "default";
    const normalizedReq: DiscoveryRequestWire = {
      provider: request.provider,
      endpoint: cleanEndpoint,
      slot: cleanSlot,
    };
    this.store.setState(s => ({
      ...s,
      busyOperation: "providers-discover",
      discoveryRequest: normalizedReq,
      discoveredModels: [],
      lastDiagnostic: null,
    }));
    try {
      const payload: Record<string, unknown> = { request: normalizedReq };
      const trimmedSecret = transientSecret?.trim();
      if (trimmedSecret) {
        payload.secret = trimmedSecret;
      }
      const reply = await this.mux.call<{
        request?: DiscoveryRequestWire;
        models?: DiscoveredModelWire[];
      }>(`/api/v2/${CONFIG_API}/providers/discover/2/read`, payload);

      if (
        !reply?.request ||
        reply.request.provider !== normalizedReq.provider ||
        reply.request.endpoint !== normalizedReq.endpoint ||
        reply.request.slot !== normalizedReq.slot
      ) {
        throw new Error("Discovery reply mismatched the requested provider endpoint.");
      }
      const enriched = (reply.models ?? []).map(m =>
        supplementDiscoveredModel(normalizedReq, m),
      );
      this.store.setState(s => ({
        ...s,
        discoveryRequest: normalizedReq,
        discoveredModels: enriched,
      }));
      return enriched;
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastDiagnostic: String(err instanceof Error ? err.message : err),
      }));
      return [];
    } finally {
      this.store.setState(s => ({ ...s, busyOperation: null }));
    }
  }

  async saveProviderDeployment(
    definition: ManagedProviderWire,
    expectedRevision: string,
    previousName: string | null,
  ): Promise<ProvidersSnapshotWire | null> {
    const currentProviders = this.store.getSnapshot().providersSnapshot;
    if (!currentProviders) return null;
    const deploymentName = String(definition.config.deployment ?? "").trim();
    if (!IDENTIFIER_RE.test(deploymentName)) {
      this.#pushReceipt(
        "providers-replace",
        "failed",
        ["settings.models.nameInvalid"],
      );
      return null;
    }

    const deployments = currentProviders.deployments;
    if (
      previousName !== deploymentName &&
      deployments.some(d => d.config.deployment === deploymentName)
    ) {
      this.#pushReceipt(
        "providers-replace",
        "failed",
        ["settings.models.nameTaken", {deployment: deploymentName}],
      );
      return null;
    }
    const nextDeployments = previousName === null
      ? [...deployments, definition]
      : deployments.map(row => row.config.deployment === previousName ? definition : row);

    this.store.setState(s => ({ ...s, busyOperation: "providers-replace", lastDiagnostic: null }));
    try {
      const updated = await this.mux.call<ProvidersSnapshotWire>(
        `/api/v2/${CONFIG_API}/providers/replace/1/mutation`,
        {
          expected_revision: expectedRevision,
          deployments: nextDeployments,
        },
      );
      this.#acceptProviderWrite(updated);
      if (
        updated.applying ||
        updated.applied_revision !== updated.desired_revision ||
        updated.diagnostic
      ) {
        this.#pushReceipt("providers-replace", "confirmed", ["settings.models.routeSaved", {deployment: deploymentName}]);
        return updated;
      }

      this.#pushReceipt(
        "providers-replace",
        "confirmed",
        ["settings.models.routeApplied", {deployment: deploymentName, revision: updated.applied_revision}],
      );
      await this.#refreshAfterProviderWrite();
      return updated;
    } catch (err) {
      if (err instanceof MuxCallError && err.kind === "outcome_unknown") {
        this.#pushReceipt(
          "providers-replace",
          "unknown",
          ["settings.models.providerUnconfirmed"],
        );
      } else {
        this.#pushReceipt(
          "providers-replace",
          "failed",
          String(err instanceof Error ? err.message : err),
        );
      }
      return null;
    } finally {
      this.store.setState(s => ({ ...s, busyOperation: null }));
    }
  }

  async removeProviderDeployment(deploymentName: string, expectedRevision: string): Promise<boolean> {
    const currentProviders = this.store.getSnapshot().providersSnapshot;
    if (!currentProviders) return false;
    const nextDeployments = currentProviders.deployments.filter(
      d => String(d.config?.deployment ?? "") !== deploymentName,
    );
    if (nextDeployments.length === currentProviders.deployments.length) return true;

    this.store.setState(s => ({ ...s, busyOperation: "providers-remove", lastDiagnostic: null }));
    try {
      const updated = await this.mux.call<ProvidersSnapshotWire>(
        `/api/v2/${CONFIG_API}/providers/replace/1/mutation`,
        {
          expected_revision: expectedRevision,
          deployments: nextDeployments,
        },
      );
      this.#acceptProviderWrite(updated);
      this.#pushReceipt(
        "providers-remove",
        "confirmed",
        ["settings.models.routeRemoved", {deployment: deploymentName}],
      );
      await this.#refreshAfterProviderWrite();
      return true;
    } catch (err) {
      if (err instanceof MuxCallError && err.kind === "outcome_unknown") {
        this.#pushReceipt(
          "providers-remove",
          "unknown",
          ["settings.models.providerUnconfirmed"],
        );
      } else {
        this.#pushReceipt(
          "providers-remove",
          "failed",
          String(err instanceof Error ? err.message : err),
        );
      }
      return false;
    } finally {
      this.store.setState(s => ({ ...s, busyOperation: null }));
    }
  }

  #acceptProviderWrite(providersSnapshot: ProvidersSnapshotWire): void {
    this.#modelRead?.abort();
    this.store.setState(s => ({ ...s, loading: false, providersSnapshot }));
  }

  async #refreshAfterProviderWrite(): Promise<void> {
    try {
      await this.refreshConfiguredModels();
    } catch (error) {
      this.#pushReceipt("models-list", "failed", String(error instanceof Error ? error.message : error));
    }
  }

  async setDefaultConversationModel(
    model: ModelRefWire | null,
    reasoningEffort: string | null,
  ): Promise<boolean> {
    const receipt = await this.#writeAgentDefaults("default-model", {
      default_model: model,
      default_reasoning_effort: reasoningEffort,
    }, model ? "settings.models.defaultSaved" : "settings.models.defaultCleared");
    this.#pushReceipt(receipt.operation, receipt.outcome, receipt.message);
    return receipt.outcome === "confirmed";
  }

  setDefaultPermission(mode: PermissionMode): Promise<SetupReceipt> {
    return this.#writeAgentDefaults("default-permission", {
      permission_default: {preset:mode, sandbox:mode, approval:mode === "danger-full-access" ? "never" : "ask"},
    }, "settings.permission.saved");
  }

  async #writeAgentDefaults(
    operation: "default-model" | "default-permission",
    fields: AgentDefaults["value"],
    success: string,
  ): Promise<SetupReceipt> {
    const unavailable = operation === "default-permission"
      ? "settings.permission.unavailable" : "settings.models.defaultReadOnly";
    let expected = this.store.getSnapshot().agentSettingsVersion;
    if (!expected) {
      await this.refreshAgentDefaults();
      expected = this.store.getSnapshot().agentSettingsVersion;
    }
    if (!expected) return {operation, outcome:"failed", message:[unavailable]};

    this.store.setState(s => ({...s, busyOperation:operation, lastDiagnostic:null}));
    try {
      const snap = await this.mux.call<AgentDefaults>(`/api/v2/${SETTINGS_API}/settings/set_fields/2/mutation`,
        {namespace:"rsi.agent", expected, fields});
      this.#adoptAgentDefaults(snap);
      return {operation, outcome:"confirmed", message:[success]};
    } catch (err) {
      if (err instanceof MuxCallError && err.kind === "outcome_unknown") {
        await this.refreshAgentDefaults();
        return {operation, outcome:"unknown", message:[operation === "default-permission"
          ? "settings.permission.unconfirmed" : "settings.models.defaultUnconfirmed"]};
      }
      const code = err instanceof MuxCallError && err.kind === "domain"
        ? (err.detail as {code?:string} | null)?.code : undefined;
      if (code === "read_only") return {operation, outcome:"failed", message:[unavailable]};
      if (code === "conflict" || code === "concurrent_document_change" || code === "stale_registration") {
        await this.refreshAgentDefaults();
        if (operation === "default-permission") {
          return {operation, outcome:"failed", message:["settings.permission.changed"]};
        }
      }
      return {operation, outcome:"failed", message:err instanceof Error ? err.message : String(err)};
    } finally {
      this.store.setState(s => ({...s, busyOperation:null}));
    }
  }
}
