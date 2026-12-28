import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { systemPresetText, t } from "../kernel/i18n.ts";
import { createStore } from "../kernel/store.ts";
import { utf8Bytes } from "../kernel/utf8.ts";
import { CONFIG_API, MODELS_API, SETTINGS_API } from "../kernel/wire-contracts.ts";

export { CONFIG_API, MODELS_API, SETTINGS_API };

export interface AgentPresetRow {
  id: string;
  name: string | null;
  description: string | null;
  source: "system" | "configured" | "user";
  broken: string | null;
}

export function requiresCodingTools(row: Pick<AgentPresetRow,"source" | "id">) {
  return row.source === "system" && (row.id === "ptc" || row.id === "minimal");
}

export function isPreviewPreset(row: Pick<AgentPresetRow,"source" | "id">) {
  return row.source === "system" && row.id === "deploy-check";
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

export type ProviderKind = "deepseek" | "openai" | "openai-compatible" | "anthropic" | "gemini";

export type PermissionMode = "read-only" | "workspace-write" | "danger-full-access";
export interface PermissionPolicy {
  preset: string | null;
  sandbox: PermissionMode;
  approval: "ask" | "never";
}
type AgentDefaults = Configuration<{
  default_model?: ModelRefWire;
  default_reasoning_effort?: string | null;
  sandbox?: PermissionMode;
  permission_default?: PermissionPolicy;
}>;

export interface ModelRefWire {
  deployment: string;
  model: string;
}

export function isModelIdentifier(value: unknown): value is string {
  return typeof value === "string" && /^[!-~]{1,255}$/.test(value);
}

export function isModelRef(value: unknown): value is ModelRefWire {
  const route = value as Partial<ModelRefWire> | null;
  return isModelIdentifier(route?.deployment) && isModelIdentifier(route?.model);
}

export function isModelDisplayName(value: unknown): value is string {
  return typeof value === "string" && utf8Bytes(value, 256) <= 256 &&
    value.trim() !== "" && !/[\x00-\x1f\x7f-\x9f]/.test(value);
}

function catalogLabelEntries(value: unknown): [string, unknown][] {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw Error("Invalid model catalog labels.");
  return Object.entries(value);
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
  default?: string | null;
}

export type EffortValuesWire = Record<string, Record<string, string | null>>;

export interface RetryPolicyWire {
  max_retries: number;
  retryable_kinds: string[];
  retryable_codes?: string[];
  initial_delay_ms: number;
  max_delay_ms: number;
  jitter_per_mille: number;
  allow_language_regeneration: boolean;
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
  display_name?: string | null;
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

interface CredentialTarget { provider: ProviderKind; slot: string }

export interface CredentialStatusWire {
  availability:
    | { kind: "configured"; source: { kind: "keyring" | "file" } | { kind: "environment"; variable: string } }
    | { kind: "missing" }
    | { kind: "unavailable" };
  editable: boolean;
}

function credentialStatus(value: unknown): CredentialStatusWire | undefined {
  const row = value as CredentialStatusWire | null;
  if (typeof row?.editable !== "boolean") return;
  const availability = row.availability;
  if (availability?.kind === "missing" || (availability?.kind === "unavailable" && !row.editable)) return row;
  if (availability?.kind !== "configured") return;
  const source = availability.source;
  if (source?.kind === "file" || source?.kind === "keyring" ||
      (source?.kind === "environment" && typeof source.variable === "string" &&
        /^[A-Za-z_][A-Za-z0-9_]{0,255}$/.test(source.variable))) return row;
}

export interface ManagedProviderWire {
  provider: ProviderKind;
  config: Record<string, unknown> & {deployment: string; retry_policy?: RetryPolicyWire};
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

export type Configuration<T> = SettingsVersionWire & { value: T };

export async function changeSettings<T extends object>(
  mux: MuxClient, namespace: string, {scope_id, revision}: SettingsVersionWire,
  edit: {fields: Partial<T> | string[]; parent?: string} | {value: T} | "clear",
  signal?: AbortSignal,
) {
  const operation = edit === "clear" ? "clear/1" : "value" in edit ? "replace/1"
    : Array.isArray(edit.fields) ? "reset_fields/1" : "set_fields/2";
  const result = await mux.call<Configuration<T>>(`/api/v2/${SETTINGS_API}/settings/${operation}/mutation`, {
    namespace, expected: {scope_id, revision}, ...(edit === "clear" ? undefined : edit),
  }, signal);
  if (result?.scope_id !== scope_id || !Number.isSafeInteger(result.revision) ||
      result.revision !== revision + 1 || !result.value || typeof result.value !== "object" ||
      Array.isArray(result.value)) {
    throw new MuxCallError("outcome_unknown", t("pluginSettings.uncertain"));
  }
  return result;
}

type PresetSettings = Configuration<{ default: string }>;
type PresetRoster = {presets: AgentPresetRow[]; default: string; version: SettingsVersionWire};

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

export type EnhancementProvenanceWire =
  | { kind: "local" }
  | { kind: "signed"; repository: string; sequence: string };

export interface EnhancementPackageStateWire {
  name: string;
  selected_digest: string | null;
  provenance: EnhancementProvenanceWire | null;
  leased_digests: string[];
  leased_digests_truncated: boolean;
  stale_lease_present: boolean;
}

export interface EnhancementAvailabilityWire {
  compiled: boolean;
  platform_supported: boolean;
  requires_node_runtime: boolean;
  missing_runtime_config: boolean;
}

export interface EnhancementConfigurationWire {
  status: "ready" | "blocked" | "guided" | "unsupported";
  editable_leaf_mode: "single_leaf" | "multi_step" | "agent_preset" | "package_only" | "none";
  target: ProfileTarget | null;
  proposed_enabled: boolean | null;
  blocking_reasons: string[];
  next_action:
    | "preview_leaf_edit"
    | "copy_profile"
    | "request_grant"
    | "configure_node_runtime"
    | "follow_guided_steps"
    | "manage_package"
    | "upgrade_to_full"
    | "none";
  guidance_steps: string[];
}

export interface EnhancementRuntimeWire {
  desired_enabled: boolean | null;
  observed_state:
    | "active"
    | "partial"
    | "pending"
    | "loading"
    | "failed"
    | "disabled"
    | "absent"
    | "unknown";
  restart_required: boolean;
  session_pinned_note: boolean;
}

export interface EnhancementItemWire {
  id: string;
  category: "runtime" | "builtin" | "package";
  availability: EnhancementAvailabilityWire;
  package: EnhancementPackageStateWire | null;
  configuration: EnhancementConfigurationWire;
  runtime: EnhancementRuntimeWire;
}

export interface EnhancementCatalogWire {
  host_epoch: string;
  edition: "core" | "full";
  compiled_capabilities: string[];
  selected_profile: string | null;
  profile_writable: boolean;
  package_authority: "owner" | "owner_only" | "unavailable";
  package_unavailable_reason: string | null;
  restart_required: boolean;
  items: EnhancementItemWire[];
}

export interface SetupModelState {
  loading: boolean;
  busyOperation: string | null;
  allowed: boolean;
  providersSnapshot: ProvidersSnapshotWire | null;
  /** A page address with no result is distinct from an address the page never requested. */
  credentialByKey: Record<string, CredentialStatusWire | undefined>;
  catalogLoaded: boolean;
  configuredModels: ModelRefWire[];
  modelDisplayNames: Record<string, string>;
  latestDescription: LanguageModelDescriptionWire | null;
  agentSettingsVersion: SettingsVersionWire | null;
  defaultPermission: PermissionMode | null;
  defaultModel: ModelRefWire | null;
  defaultReasoningEffort: string | null;
  receipts: SetupReceipt[];
  lastDiagnostic: string | null;
}

export function modelRouteKey(ref: ModelRefWire): string {
  return `${ref.deployment} / ${ref.model}`;
}

export function modelDisplayName(
  displayNames: Readonly<Record<string, string>>,
  ref: ModelRefWire,
): string {
  return displayNames[modelRouteKey(ref)] ?? ref.model;
}

export function providerSlot({config}: ManagedProviderWire): string {
  const slot = (config.credential as {slot?: unknown} | undefined)?.slot;
  return typeof slot === "string" && slot ? slot : "default";
}

export function credentialMapKey(provider: ProviderKind, slot: string): string {
  return `${provider}:${slot}`;
}

export class SetupController {
  readonly mux: MuxClient;
  readonly store = createStore<SetupModelState>({
    loading: false,
    busyOperation: null,
    allowed: false,
    providersSnapshot: null,
    credentialByKey: {},
    catalogLoaded: false,
    configuredModels: [],
    modelDisplayNames: {},
    latestDescription: null,
    agentSettingsVersion: null,
    defaultPermission: null,
    defaultModel: null,
    defaultReasoningEffort: null,
    receipts: [],
    lastDiagnostic: null,
  });

  #modelRead?: AbortController;
  #catalogRead?: {signal: AbortSignal; done: Promise<void>};
  #presetSave?: Promise<PresetSettings>;
  #presetCorrection?: Promise<PresetRoster | undefined>;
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

  refreshConfiguredModels(): Promise<void> {
    return this.#loadCatalog(this.#beginModelRead());
  }

  async ensureConfiguredModels(signal: AbortSignal): Promise<void> {
    if (this.store.getSnapshot().catalogLoaded) return;
    if (!this.#catalogRead || this.#catalogRead.signal.aborted) {
      const owner = this.#modelRead?.signal ?? this.#beginModelRead();
      await this.#loadCatalog(AbortSignal.any([owner, signal]));
    }
    // Startup or a newer provider refresh may own the request we need.
    while (!signal.aborted && !this.store.getSnapshot().catalogLoaded) {
      const pending = this.#catalogRead;
      if (!pending || pending.signal.aborted) throw Error("Model catalog unavailable.");
      await pending.done;
    }
  }

  #loadCatalog(signal: AbortSignal): Promise<void> {
    const done = this.#readCatalog(signal).finally(() => {
      if (this.#catalogRead?.done === done) this.#catalogRead = undefined;
    });
    this.#catalogRead = {signal, done};
    return done;
  }

  async #readCatalog(signal: AbortSignal): Promise<void> {
    const routes: ModelRefWire[] = [];
    const displayNames: Record<string, string> = {};
    let after: ModelRefWire | null = null;
    try {
      for (;;) {
        const page: {
          models: unknown;
          has_more: unknown;
          display_names?: unknown;
        } = await this.mux.call(
          `/api/v2/${MODELS_API}/models/list/1/read`, { after, limit: 256 }, signal,
        );
        if (signal.aborted) return;
        if (!Array.isArray(page?.models) || page.models.length > 256 || typeof page.has_more !== "boolean" ||
            (page.has_more && page.models.length !== 256)) {
          throw Error("Invalid model catalog page.");
        }
        const listed = page.display_names === undefined ? undefined : new Set<string>();
        for (const route of page.models) {
          if (!isModelRef(route)) throw Error("Invalid model catalog route.");
          if (after && (route.deployment < after.deployment ||
              (route.deployment === after.deployment && route.model <= after.model))) {
            throw Error("Model catalog cursor did not advance.");
          }
          listed?.add(modelRouteKey(route));
          routes.push(route);
          after = route;
        }
        if (listed) {
          for (const [deployment, entries] of catalogLabelEntries(page.display_names)) {
            const names = catalogLabelEntries(entries);
            if (!names.length) throw Error("Empty model catalog label group.");
            for (const [model, name] of names) {
              const key = modelRouteKey({deployment, model});
              if (!listed.has(key) || !isModelDisplayName(name)) throw Error("Invalid model catalog label.");
              displayNames[key] = name;
            }
          }
        }
        if (!page.has_more) break;
      }
    } catch (error) {
      if (!signal.aborted) throw error;
      return;
    }
    this.#describeInFlight = new Map();
    this.#descriptions.clear();
    this.store.setState(s => ({
      ...s,
      catalogLoaded: true,
      configuredModels: routes,
      modelDisplayNames: displayNames,
      latestDescription: null,
    }));
  }

  cachedDescription(routeKey: string): LanguageModelDescriptionWire | undefined {
    return this.#descriptions.get(routeKey);
  }

  rememberDescription(description: LanguageModelDescriptionWire): void {
    const key = modelRouteKey(description.model);
    if (this.#descriptions.get(key) === description) return;
    this.#descriptions.set(key, description);
    if (this.#descriptions.size > 128) this.#descriptions.delete(this.#descriptions.keys().next().value!);
    const name = description.display_name;
    this.store.setState(s => {
      const modelDisplayNames = name !== s.modelDisplayNames[key] && isModelDisplayName(name)
        ? { ...s.modelDisplayNames, [key]: name }
        : s.modelDisplayNames;
      return { ...s, latestDescription: description, modelDisplayNames };
    });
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

  #adoptAgentDefaults({scope_id, revision, value}: AgentDefaults, startedIn: string | undefined): void {
    const previous = this.store.getSnapshot().agentSettingsVersion;
    if (previous?.scope_id === scope_id) {
      if (previous.revision >= revision) return;
    } else if (previous?.scope_id !== startedIn) return;
    const model = value.default_model;
    const defaultModel = isModelRef(model) ? model : null;
    this.store.setState(s => ({
      ...s,
      agentSettingsVersion: {scope_id, revision},
      defaultModel,
      defaultReasoningEffort: typeof value.default_reasoning_effort === "string" ? value.default_reasoning_effort : null,
      defaultPermission: value.permission_default?.sandbox ?? value.sandbox ?? null,
    }));
  }

  async refreshAgentDefaults(signal?: AbortSignal): Promise<void> {
    const startedIn = this.store.getSnapshot().agentSettingsVersion?.scope_id;
    try {
      const snap = await this.mux.call<AgentDefaults>(
        `/api/v2/${SETTINGS_API}/settings/read/1/read`, {namespace:"rsi.agent"}, signal);
      if (!signal?.aborted && typeof snap?.scope_id === "string" && Number.isSafeInteger(snap.revision) && snap.value) {
        this.#adoptAgentDefaults(snap, startedIn);
      }
    } catch {
      // Optional settings surface when ungranted or absent.
    }
  }

  async refreshModelChoices(): Promise<void> {
    if (!this.store.getSnapshot().loading) await this.#readModelChoices(this.#beginModelRead());
  }

  async #readModelChoices(signal: AbortSignal): Promise<boolean> {
    const access = this.mux.call<{ allowed: boolean }>(`/api/v2/${CONFIG_API}/configuration/status/1/read`, {}, signal)
      .then(reply => reply?.allowed === true, () => false);
    const choices = Promise.all([
      this.#loadCatalog(signal).catch(() => {}),
      this.refreshAgentDefaults(signal),
    ]);
    const allowed = await access;
    if (!signal.aborted) this.#setModelAccess(allowed);
    await choices;
    return allowed;
  }

  #setModelAccess(allowed: boolean): void {
    this.store.setState(s => {
      if (allowed) return s.allowed ? s : {...s, allowed};
      return s.allowed || s.loading
        ? {...s, allowed, loading: false, providersSnapshot: null, credentialByKey: {}}
        : s;
    });
  }

  #accessRefused(error: MuxCallError): boolean {
    const denied = error.kind === "unauthorized" ||
      (error.kind === "api" && (error.detail as {code?: string} | null)?.code === "unauthorized");
    if (denied) {
      this.#retireModelRead();
      this.#setModelAccess(false);
    }
    return denied;
  }

  async #providerCall<T>(operation: string, input: unknown, signal?: AbortSignal): Promise<T> {
    try {
      return await this.mux.call<T>(`/api/v2/${CONFIG_API}/${operation}`, input, signal);
    } catch (error) {
      if (!signal?.aborted && error instanceof MuxCallError && this.#accessRefused(error)) {
        throw new MuxCallError(error.kind, t("settings.models.readOnly"), error.detail);
      }
      throw error;
    }
  }

  readProviderQuota(deployment: string, expected_revision: string, signal: AbortSignal) {
    return this.#providerCall<ProviderQuota>(
      "providers/quota/1/read", { deployment, expected_revision }, signal,
    );
  }

  readHostPlugins(offset: number, signal: AbortSignal): Promise<HostPluginPage> {
    return this.mux.call<HostPluginPage>(
      `/api/v2/${CONFIG_API}/configuration/plugins/3/read`,
      { target: { kind: "host" }, offset, limit: HOST_PLUGIN_PAGE_SIZE }, signal,
    );
  }

  async readAgentPresets(signal?: AbortSignal) {
    if (this.#presetCorrection) {
      const roster = await this.#presetCorrection.catch(() => undefined);
      if (roster) return roster;
    }
    return this.#readRoster(signal);
  }

  async #readRoster(signal?: AbortSignal) {
    const roster = await this.mux.call<PresetRoster>(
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

  async setDefaultPreset(id: string, expected: SettingsVersionWire) {
    const save = this.#presetSave = changeSettings(this.mux, "rsi.agent-presets", expected, {fields:{default:id}});
    try {
      return await save;
    } finally {
      if (this.#presetSave === save) this.#presetSave = undefined;
    }
  }

  reconcileCodingTools(stillOff: () => boolean) {
    return this.#presetCorrection ??= this.#correctDefault(stillOff).finally(() => {
      this.#presetCorrection = undefined;
    });
  }

  async #correctDefault(stillOff: () => boolean) {
    if (this.#presetSave) await this.#presetSave.catch(() => {});
    if (!stillOff()) return;
    const roster = await this.#readRoster();
    const selected = roster.presets.find(row => row.id === roster.default);
    if (!stillOff() || !selected || !requiresCodingTools(selected)) return roster;
    if (!roster.presets.some(row => row.id === "standard" && !row.broken)) {
      throw new Error(t("preset.standardUnavailable"));
    }
    const {scope_id, revision, value} = await this.setDefaultPreset("standard", roster.version);
    roster.version = {scope_id, revision};
    roster.default = value.default;
    return roster;
  }

  readProfilePage(profile: string | null, after: string | null, signal: AbortSignal) {
    return this.mux.call<ProfileCatalogPage>(
      `/api/v2/${CONFIG_API}/profile-leaves/catalog/4/read`, {profile, after}, signal,
    );
  }

  readEnhancementsCatalog(signal: AbortSignal) {
    return this.mux.call<EnhancementCatalogWire>(
      `/api/v2/${CONFIG_API}/enhancements/catalog/1/read`, {}, signal,
    );
  }

  async previewProfileLeaf(
    target: ProfileTarget,
    enabled: boolean,
    signal: AbortSignal,
    expectedHostEpoch?: string,
  ): Promise<LeafPreview> {
    const raw = await this.mux.call<unknown>(
      `/api/v2/${CONFIG_API}/profile-leaves/preview/4/read`,
      { target, change: { kind: "enabled", enabled } },
      signal,
    );
    return validateLeafPreview(raw, target, enabled, expectedHostEpoch);
  }

  async commitProfileLeaf(submitted: LeafPreview, signal?: AbortSignal): Promise<LeafOutcome> {
    const { target, host_epoch, digest, enabled } = submitted;
    let raw: unknown;
    try {
      raw = await this.mux.call<unknown>(
        `/api/v2/${CONFIG_API}/profile-leaves/commit/4/mutation`,
        { target, change: { kind: "enabled", enabled }, host_epoch, digest },
        signal,
      );
    } catch (error) {
      if (error instanceof MuxCallError && error.kind === "domain") {
        const failureKind = extractLeafDomainFailure(error);
        if (failureKind) {
          return { state: "failed", failure: { kind: failureKind } };
        }
      }
      throw error;
    }
    return validateLeafCommitReply(raw, submitted);
  }

  async setProfileLeaf(target: ProfileTarget, enabled: boolean, signal: AbortSignal) {
    const preview = await this.previewProfileLeaf(target, enabled, signal);
    return this.commitProfileLeaf(preview, signal);
  }

  async refreshProviderSettings(): Promise<void> {
    const signal = this.#beginModelRead();
    const wasAllowed = this.store.getSnapshot().allowed;
    this.store.setState(s => ({ ...s, loading: true, lastDiagnostic: null }));
    try {
      const readProviders = () => this.#providerCall<ProvidersSnapshotWire>("providers/read/1/read", {}, signal)
        .then(value => ({value}), error => ({error}));
      const speculative = wasAllowed ? readProviders() : undefined;
      if (!await this.#readModelChoices(signal) || signal.aborted) return;
      const outcome = await (speculative ?? readProviders());
      if (signal.aborted) return;
      if ("error" in outcome) throw outcome.error;
      const providersSnapshot = outcome.value;
      this.store.setState(s => ({...s, providersSnapshot}));
      const targets = new Map<string, CredentialTarget>();
      for (const entry of providersSnapshot.deployments) {
        const slot = providerSlot(entry);
        targets.set(credentialMapKey(entry.provider, slot), {provider: entry.provider, slot});
      }
      if (!targets.size) targets.set("deepseek:default", {provider:"deepseek", slot:"default"});
      const statuses = await this.#readCredentialStatuses([...targets.values()], signal).catch(() => null);
      if (signal.aborted) return;
      const credentialByKey: SetupModelState["credentialByKey"] = {};
      let index = 0;
      for (const key of targets.keys()) credentialByKey[key] = credentialStatus(statuses?.[index++]);
      this.store.setState(s => ({...s, loading: false, credentialByKey}));
    } catch (err) {
      if (signal.aborted) return;
      this.store.setState(s => ({
        ...s,
        loading: false,
        lastDiagnostic: String(err instanceof Error ? err.message : err),
      }));
    }
  }

  async #readCredentialStatuses(targets: CredentialTarget[], signal: AbortSignal): Promise<unknown[]> {
    const statuses = await this.mux.call<unknown>(
      `/api/v2/${CONFIG_API}/provider-credentials/status/3/read`, targets, signal,
    );
    if (!Array.isArray(statuses) || statuses.length !== targets.length) {
      throw Error(t("settings.models.keyUnknown"));
    }
    return statuses;
  }

  async readCredentialStatus(provider: ProviderKind, slot: string, signal: AbortSignal) {
    const [status] = await this.#readCredentialStatuses([{provider, slot}], signal).catch(() => []);
    return credentialStatus(status);
  }

  async #refreshCredentialStatus(provider: ProviderKind, slot: string) {
    if (!this.store.getSnapshot().allowed) return;
    const signal = this.#modelRead?.signal ?? this.#beginModelRead();
    const status = await this.readCredentialStatus(provider, slot, signal);
    if (signal.aborted) return;
    const key = credentialMapKey(provider, slot);
    this.store.setState(s => ({...s, credentialByKey:{...s.credentialByKey, [key]:status}}));
  }

  saveCredential(provider: ProviderKind, slot: string, secret: string): Promise<boolean> {
    return this.#writeCredential(provider, slot, secret);
  }

  unsetCredential(provider: ProviderKind, slot: string): Promise<boolean> {
    return this.#writeCredential(provider, slot);
  }

  async #writeCredential(provider: ProviderKind, slot: string, secret?: string): Promise<boolean> {
    const operation = secret === undefined ? "unset" : "set";
    const label = `credential-${operation}`;
    const address = {slot: `${provider}/${slot}`};
    const unknown: SetupMessage = [
      operation === "set" ? "settings.models.keyUnconfirmed" : "settings.models.removalUnconfirmed", address,
    ];
    this.store.setState(s => ({ ...s, busyOperation: label, lastDiagnostic: null }));
    try {
      const receipt = await this.#providerCall<{ operation: string; removed?: boolean | null }>(
        `provider-credentials/${operation}/3/mutation`,
        secret === undefined ? {provider, slot} : {provider, slot, secret},
      );
      if (receipt?.operation !== operation ||
          (operation === "set" ? receipt.removed != null : typeof receipt.removed !== "boolean")) {
        this.#pushReceipt(label, "unknown", unknown);
        return false;
      }
      this.#acceptProviderWrite();
      await this.#refreshCredentialStatus(provider, slot);
      const key = operation === "set" ? "settings.models.keySaved"
        : receipt.removed ? "settings.models.keyRemoved" : "settings.models.keyAbsent";
      this.#pushReceipt(label, "confirmed", [key, address]);
      return true;
    } catch (err) {
      if (err instanceof MuxCallError && err.kind === "outcome_unknown") {
        this.#pushReceipt(label, "unknown", unknown);
      } else {
        this.#pushReceipt(label, "failed", String(err instanceof Error ? err.message : err));
      }
      return false;
    } finally {
      this.store.setState(s => ({ ...s, busyOperation: null }));
    }
  }

  async discoverModels(
    request: DiscoveryRequestWire,
    transientSecret: string,
    signal: AbortSignal,
  ): Promise<DiscoveredModelWire[]> {
    const reply = await this.#providerCall<{
      request: DiscoveryRequestWire;
      models: DiscoveredModelWire[];
    }>("providers/discover/2/read", {
      request, secret: transientSecret || undefined,
    }, signal);
    if (
      reply.request.provider !== request.provider ||
      reply.request.endpoint !== request.endpoint ||
      reply.request.slot !== request.slot
    ) {
      throw new Error("Discovery reply mismatched the requested provider endpoint.");
    }
    return reply.models;
  }

  async saveProviderDeployment(
    definition: ManagedProviderWire,
    expectedRevision: string,
    previousName: string | null,
  ): Promise<ProvidersSnapshotWire | null> {
    const currentProviders = this.store.getSnapshot().providersSnapshot;
    if (!currentProviders) return null;
    const deploymentName = definition.config.deployment;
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
      const updated = await this.#providerCall<ProvidersSnapshotWire>(
        "providers/replace/1/mutation",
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
        const latest = this.store.getSnapshot().allowed
          ? await this.#providerCall<ProvidersSnapshotWire>("providers/read/1/read", {}).catch(() => null)
          : null;
        if (latest && latest.desired_revision !== expectedRevision) {
          this.#acceptProviderWrite(latest);
          this.#pushReceipt("providers-replace", "failed", ["settings.models.conflict"]);
        } else {
          this.#pushReceipt(
            "providers-replace",
            "failed",
            String(err instanceof Error ? err.message : err),
          );
        }
      }
      return null;
    } finally {
      this.store.setState(s => ({ ...s, busyOperation: null }));
    }
  }

  async removeProviderDeployment(
    entry: ManagedProviderWire, expectedRevision: string, removeCredential: boolean,
  ): Promise<boolean> {
    const {deployment} = entry.config;
    const slot = providerSlot(entry);
    const address = {slot: `${entry.provider}/${slot}`};
    const keyUnknown: SetupMessage = ["settings.models.removalUnconfirmed", address];
    const unconfirmed = () => {
      if (removeCredential) this.#pushReceipt("credential-unset", "unknown", keyUnknown);
      this.#pushReceipt("providers-remove", "unknown", ["settings.models.providerUnconfirmed"]);
      return false;
    };
    this.store.setState(s => ({ ...s, busyOperation: "providers-remove", lastDiagnostic: null }));
    try {
      const reply = await this.#providerCall<{
        snapshot: ProvidersSnapshotWire;
        credential: "kept" | "removed" | "absent" | "failed" | "unknown";
      }>("providers/remove/1/mutation", {
        expected_revision: expectedRevision, deployment, remove_credential: removeCredential,
      });
      const snapshot = reply?.snapshot;
      if (snapshot?.desired_revision !== (BigInt(expectedRevision) + 1n).toString() ||
          !Array.isArray(snapshot.deployments) ||
          snapshot.deployments.some(d => d?.config?.deployment === deployment)) {
        return unconfirmed();
      }
      const retiredKey = removeCredential && reply.credential !== "kept"
        ? credentialMapKey(entry.provider, slot) : undefined;
      this.#acceptProviderWrite(snapshot, retiredKey);
      const applied = !snapshot.applying && !snapshot.diagnostic && snapshot.applied_revision === snapshot.desired_revision;
      this.#pushReceipt(
        "providers-remove",
        "confirmed",
        [applied ? "settings.models.routeRemoved" : "settings.models.routeRemovalSaved", {deployment}],
      );
      if (removeCredential) {
        const {credential} = reply;
        if (credential === "kept") {
          this.#pushReceipt("credential-unset", "confirmed", ["settings.models.keyKept", address]);
        } else if (credential === "failed") {
          this.#pushReceipt("credential-unset", "failed", ["settings.models.keyRemovalFailed", address]);
        } else if (applied && (credential === "removed" || credential === "absent")) {
          const key = credential === "removed" ? "settings.models.keyRemoved" : "settings.models.keyAbsent";
          this.#pushReceipt("credential-unset", "confirmed", [key, address]);
        } else {
          this.#pushReceipt("credential-unset", "unknown", keyUnknown);
        }
      }
      await this.#refreshAfterProviderWrite();
      return true;
    } catch (err) {
      if (err instanceof MuxCallError && err.kind === "outcome_unknown") return unconfirmed();
      this.#pushReceipt("providers-remove", "failed", String(err instanceof Error ? err.message : err));
      return false;
    } finally {
      this.store.setState(s => ({ ...s, busyOperation: null }));
    }
  }

  #retireModelRead(): void {
    this.#modelRead?.abort();
    this.#modelRead = undefined;
  }

  #acceptProviderWrite(providersSnapshot = this.store.getSnapshot().providersSnapshot, retiredKey?: string): void {
    if (!this.store.getSnapshot().allowed) return;
    this.#retireModelRead();
    this.store.setState(s => {
      if (!s.loading && s.providersSnapshot === providersSnapshot && !retiredKey) return s;
      const next = {...s, loading: false, providersSnapshot};
      if (retiredKey) {
        next.credentialByKey = {...s.credentialByKey};
        delete next.credentialByKey[retiredKey];
      }
      return next;
    });
  }

  async #refreshAfterProviderWrite(): Promise<void> {
    if (!this.store.getSnapshot().allowed) return;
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
    const fields = model
      ? {default_model:model, default_reasoning_effort:reasoningEffort}
      : ["default_model", "default_reasoning_effort"];
    const receipt = await this.#writeAgentDefaults("default-model", fields,
      model ? "settings.models.defaultSaved" : "settings.models.defaultCleared");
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
    fields: AgentDefaults["value"] | string[],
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
      const snap = await changeSettings<AgentDefaults["value"]>(this.mux, "rsi.agent", expected, {fields});
      this.#adoptAgentDefaults(snap, expected.scope_id);
      return {operation, outcome:"confirmed", message:[success]};
    } catch (err) {
      if (err instanceof MuxCallError && err.kind === "outcome_unknown") {
        await this.refreshAgentDefaults();
        return {operation, outcome:"unknown", message:[operation === "default-permission"
          ? "settings.permission.unconfirmed" : "settings.models.defaultUnconfirmed"]};
      }
      const code = err instanceof MuxCallError && err.kind === "domain"
        ? (err.detail as {code?:string} | null)?.code : undefined;
      if (code === "read_only" || (err instanceof MuxCallError && this.#accessRefused(err))) {
        return {operation, outcome:"failed", message:[unavailable]};
      }
      if (code === "conflict" || code === "concurrent_document_change" || code === "stale_registration") {
        await this.refreshAgentDefaults();
        return {operation, outcome:"failed", message:[operation === "default-permission"
          ? "settings.permission.changed" : "settings.models.defaultChanged"]};
      }
      return {operation, outcome:"failed", message:err instanceof Error ? err.message : String(err)};
    } finally {
      this.store.setState(s => ({...s, busyOperation:null}));
    }
  }
}

const LEAF_FAILURE_KINDS = new Set([
  "unauthorized",
  "not_leaf",
  "disabled_ancestor",
  "preparation",
  "conflict",
  "busy",
  "source",
  "invalid",
]);

function sameProfileTarget(candidate: unknown, expected: ProfileTarget): boolean {
  if (!candidate || typeof candidate !== "object") return false;
  const value = candidate as Partial<ProfileTarget>;
  return (
    value.root === expected.root &&
    value.profile === expected.profile &&
    value.leaf === expected.leaf
  );
}

function validHexDigest(value: unknown): value is string {
  return typeof value === "string" && /^[0-9a-f]{64}$/.test(value);
}

function validHostEpoch(value: unknown): value is string {
  return typeof value === "string" && value.length > 0 && value.length <= 128;
}

function validateLeafPreview(
  raw: unknown,
  target: ProfileTarget,
  enabled: boolean,
  expectedHostEpoch?: string,
): LeafPreview {
  if (!raw || typeof raw !== "object") {
    throw new MuxCallError("api", t("enhancements.previewInvalid"));
  }
  const preview = raw as Partial<LeafPreview>;
  const epochMatches =
    validHostEpoch(preview.host_epoch) &&
    (expectedHostEpoch === undefined || preview.host_epoch === expectedHostEpoch);
  if (
    !epochMatches ||
    !sameProfileTarget(preview.target, target) ||
    preview.enabled !== enabled ||
    !validHexDigest(preview.digest) ||
    typeof preview.plugin !== "string" ||
    preview.plugin.length === 0 ||
    typeof preview.previous_enabled !== "boolean" ||
    typeof preview.effective_enabled !== "boolean"
  ) {
    throw new MuxCallError("api", t("enhancements.previewInvalid"));
  }
  return preview as LeafPreview;
}

function extractLeafDomainFailure(error: MuxCallError): string | null {
  const detail = error.detail as { kind?: unknown; code?: unknown } | null;
  if (typeof detail?.kind === "string" && LEAF_FAILURE_KINDS.has(detail.kind)) {
    return detail.kind;
  }
  if (typeof detail?.code === "string" && LEAF_FAILURE_KINDS.has(detail.code)) {
    return detail.code;
  }
  return null;
}

function validateLeafCommitReply(raw: unknown, submitted: LeafPreview): LeafOutcome {
  if (!raw || typeof raw !== "object") return { state: "unknown" };
  const reply = raw as { preview?: unknown; outcome?: unknown };
  const echoed = reply.preview as Partial<LeafPreview> | undefined;
  const previewMatches =
    Boolean(echoed && typeof echoed === "object") &&
    sameProfileTarget(echoed?.target, submitted.target) &&
    echoed?.enabled === submitted.enabled &&
    echoed?.host_epoch === submitted.host_epoch &&
    echoed?.digest === submitted.digest;
  if (!previewMatches) {
    return { state: "unknown" };
  }
  const outcome = reply.outcome as Partial<LeafOutcome> | undefined;
  if (!outcome || typeof outcome !== "object" || typeof outcome.state !== "string") {
    return { state: "unknown" };
  }
  if (outcome.state === "saved") {
    const saved = outcome as { version?: unknown; directory_synced?: unknown; application?: unknown };
    if (
      typeof saved.directory_synced !== "boolean" ||
      typeof saved.application !== "string" ||
      (saved.version !== null && saved.version !== undefined && typeof saved.version !== "string")
    ) {
      return { state: "unknown" };
    }
    return {
      state: "saved",
      version: (saved.version as string | null) ?? null,
      directory_synced: saved.directory_synced,
      application: saved.application,
    };
  }
  if (outcome.state === "failed") {
    const failed = outcome as { failure?: { kind?: unknown } };
    if (typeof failed.failure?.kind !== "string") return { state: "unknown" };
    return { state: "failed", failure: { kind: failed.failure.kind } };
  }
  if (outcome.state === "pending" || outcome.state === "unknown") {
    return { state: outcome.state };
  }
  return { state: "unknown" };
}
