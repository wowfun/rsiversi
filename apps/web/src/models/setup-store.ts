import { isDecimalU64 } from "../kernel/decimal.ts";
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
  visibility: "offered" | "legacy" | "hidden";
  broken: string | null;
}

export function modeLabel(row: AgentPresetRow) {
  if (row.source !== "system") return row;
  return {...row, name:systemPresetText(row.id, "name", row.name),
    description:systemPresetText(row.id, "description", row.description)};
}

export function visibleModes(roster: PresetRoster, surface: "picker" | "settings", chatEnabled?: boolean): AgentPresetRow[] {
  const visible: AgentPresetRow[] = [];
  for (const row of roster.presets) {
    if (surface === "picker" && row.broken != null) continue;
    if (row.visibility === "hidden" || (row.visibility === "legacy" && !roster.legacy_enabled)) continue;
    if (row.source === "system" && row.id === "chat" && !chatEnabled && roster.default !== "chat") continue;
    visible.push(modeLabel(row));
  }
  return visible;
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

const PROVIDER_KINDS = ["deepseek", "openai", "openai-compatible", "anthropic", "gemini"] as const;
export type ProviderKind = (typeof PROVIDER_KINDS)[number];

export type PermissionMode = "read-only" | "workspace-write" | "danger-full-access";
export type PermissionPreset = PermissionMode | "auto";
export type ReviewSettings = Configuration<{enabled:boolean; safe_calls:boolean}>;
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
  skip_confirmations?: string[];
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

export function credentialStatus(value: unknown): CredentialStatusWire | undefined {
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

export function isManagedDeploymentName(value: unknown): value is string {
  return isModelIdentifier(value) && value.length <= 248;
}

export function providerSnapshot(value: unknown, expectedRevision?: string): ProvidersSnapshotWire | undefined {
  const snapshot = value as ProvidersSnapshotWire | null;
  if (!snapshot || !isDecimalU64(snapshot.desired_revision) || !isDecimalU64(snapshot.applied_revision) ||
      typeof snapshot.applying !== "boolean" || !Array.isArray(snapshot.deployments) || snapshot.deployments.length > 64 ||
      (snapshot.diagnostic !== null && (typeof snapshot.diagnostic !== "string" || utf8Bytes(snapshot.diagnostic, 4096) > 4096))) {
    return;
  }
  const desired = BigInt(snapshot.desired_revision);
  if (BigInt(snapshot.applied_revision) > desired ||
      (expectedRevision !== undefined && desired !== BigInt(expectedRevision) + 1n)) return;
  const seen = new Set<string>();
  for (const row of snapshot.deployments) {
    const id = row?.config?.deployment;
    if (!isManagedDeploymentName(id) || seen.has(id) || !PROVIDER_KINDS.includes(row.provider)) return;
    seen.add(id);
  }
  return snapshot;
}

export interface SettingsVersionWire {
  scope_id: string;
  revision: number;
}

export type Configuration<T> = SettingsVersionWire & { value: T };

// JSON object order may change on the Host. Array positions and literal keys must still match.
export function sameConfigurationValue(expected: unknown, actual: unknown): boolean {
  if (expected === actual) return true;
  if (!expected || !actual || typeof expected !== "object" || typeof actual !== "object" ||
      Array.isArray(expected) !== Array.isArray(actual)) return false;
  const keys = Object.keys(expected);
  return keys.length === Object.keys(actual).length && keys.every(key =>
    Object.hasOwn(actual, key) && sameConfigurationValue(Reflect.get(expected, key), Reflect.get(actual, key)));
}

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

export type PresetRoster = {presets: AgentPresetRow[]; default: string; legacy_enabled: boolean; version: SettingsVersionWire};

export type SetupMessage = string | [string, Record<string, string | number>?];

export function setupMessage(message: SetupMessage): string {
  return typeof message === "string" ? message : t(...message);
}

export interface SetupReceipt {
  operation: string;
  outcome: "confirmed" | "failed" | "unknown";
  message: SetupMessage;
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
  defaultPermission: PermissionPreset | null;
  autoFallback: PermissionMode;
  skipConfirmations: readonly string[];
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
    autoFallback:"workspace-write",
    skipConfirmations: [],
    defaultModel: null,
    defaultReasoningEffort: null,
    receipts: [],
    lastDiagnostic: null,
  });

  #modelRead?: AbortController;
  #catalogRead?: {signal: AbortSignal; done: Promise<void>};
  readonly autoReview = createStore<ReviewSettings | null>(null);
  #stopReview?: () => void;
  readonly presetRoster = createStore<PresetRoster | null>(null);
  #presetRead?: Promise<PresetRoster>;
  readonly #descriptions = new Map<string, LanguageModelDescriptionWire>();
  #describeInFlight = new Map<string, Promise<LanguageModelDescriptionWire | null>>();

  constructor(mux: MuxClient) {
    this.mux = mux;
  }

  setBusyOperation(operation: string | null): void {
    this.store.setState(s => ({...s,
      busyOperation: operation,
      lastDiagnostic: operation === null ? s.lastDiagnostic : null,
    }));
  }

  pushReceipt(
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
    if (value.permission_default?.preset === "auto") this.watchAutoReview();
    const model = value.default_model;
    const defaultModel = isModelRef(model) ? model : null;
    this.store.setState(s => ({
      ...s,
      agentSettingsVersion: {scope_id, revision},
      defaultModel,
      defaultReasoningEffort: typeof value.default_reasoning_effort === "string" ? value.default_reasoning_effort : null,
      defaultPermission: value.permission_default?.preset === "auto" ? "auto" : value.permission_default?.sandbox ?? value.sandbox ?? null,
      autoFallback:value.permission_default?.sandbox === "read-only" ? "read-only" : "workspace-write",
      skipConfirmations:value.skip_confirmations ?? [],
    }));
  }

  get effectivePermission() {
    const {defaultPermission, autoFallback} = this.store.getSnapshot();
    return defaultPermission === "auto" && !this.autoReview.getSnapshot()?.value.enabled ? autoFallback : defaultPermission;
  }

  // The switch is irrelevant to the usual blank start until someone opens a permission surface.
  watchAutoReview() {
    if (this.#stopReview) return;
    this.#stopReview = this.mux.subscribe<ReviewSettings>(
      `/api/v2/${SETTINGS_API}/settings/observe/1/stream`, {namespace:"rsi.auto-review"}, {
        onItem:snapshot => this.autoReview.setState(snapshot),
        onError:() => this.#clearReview(),
        onEnd:() => this.#clearReview(),
      },
    );
  }

  #clearReview() {
    this.#stopReview = undefined;
    this.autoReview.setState(null);
  }

  disconnect() {
    this.forgetPresets();
    this.#stopReview?.();
    this.#clearReview();
    this.store.setState(s => ({...s, agentSettingsVersion:null, skipConfirmations:[], defaultPermission:null}));
  }

  async defaultReviewer(signal: AbortSignal) {
    const {value} = await this.mux.call<Configuration<{
      model?: ModelRefWire;
      auto_review?: {model?: ModelRefWire | "primary" | "auxiliary"};
    }>>(`/api/v2/${SETTINGS_API}/settings/read/1/read`, {namespace:"rsi.auxiliary-models"}, signal);
    const choice = value.auto_review?.model;
    const route = choice === "auxiliary" ? value.model : choice === "primary" ? undefined : choice;
    return route ?? this.store.getSnapshot().defaultModel;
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
    if (!this.store.getSnapshot().loading) await this.#readModelChoices("composer");
  }

  refreshProviderSettings(): Promise<void> {
    return this.#readModelChoices("settings");
  }

  async #readModelChoices(surface: "composer" | "settings") {
    const signal = this.#beginModelRead();
    const access = this.#readModelAccess(signal);
    const catalog = this.#loadCatalog(signal).catch(() => {});
    const defaults = this.refreshAgentDefaults(signal);
    await Promise.all([
      catalog,
      defaults,
      surface === "settings" ? this.#readProviderPage(signal, access, defaults) : access,
    ]);
  }

  async #readModelAccess(signal: AbortSignal) {
    const allowed = await this.mux.call<{ allowed: boolean }>(`/api/v2/${CONFIG_API}/configuration/status/1/read`, {}, signal)
      .then(reply => reply?.allowed === true, () => false);
    if (!signal.aborted) this.#setModelAccess(allowed);
    return allowed;
  }

  #setModelAccess(allowed: boolean): void {
    if (!allowed) this.forgetPresets();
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

  async providerCall<T>(operation: string, input: unknown, signal?: AbortSignal): Promise<T> {
    try {
      return await this.mux.call<T>(`/api/v2/${CONFIG_API}/${operation}`, input, signal);
    } catch (error) {
      if (!signal?.aborted && error instanceof MuxCallError && this.#accessRefused(error)) {
        throw new MuxCallError(error.kind, t("settings.models.readOnly"), error.detail);
      }
      throw error;
    }
  }

  forgetPresets() {
    this.#presetRead = undefined;
    this.presetRoster.setState(null);
  }

  readAgentPresets(refresh = false): Promise<PresetRoster> {
    if (this.#presetRead) return this.#presetRead;
    const roster = this.presetRoster.getSnapshot();
    if (roster && !refresh) return Promise.resolve(roster);
    const read = this.mux.call<PresetRoster>(`/api/v2/${CONFIG_API}/agent-presets/list/3/read`, {}).then(value => {
      if (this.#presetRead !== read) return value;
      const current = this.presetRoster.getSnapshot();
      // Source edits can change the rows independently of the Settings revision.
      if (current && current.version.scope_id === value.version.scope_id &&
          current.version.revision > value.version.revision) {
        value = {...current, presets:value.presets};
      }
      this.presetRoster.setState(value);
      return value;
    }).finally(() => {
      if (this.#presetRead === read) this.#presetRead = undefined;
    });
    return this.#presetRead = read;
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

  #applyModeSettings(version: SettingsVersionWire, patch: {default:string} | {legacy_enabled:boolean}) {
    const roster = this.presetRoster.getSnapshot();
    if (!roster || roster.version.scope_id !== version.scope_id || roster.version.revision > version.revision) return;
    if (roster.version.revision === version.revision) return roster;
    const saved = {...roster, ...patch, version};
    this.presetRoster.setState(saved);
    return saved;
  }

  async setDefaultPreset(id: string, expected: SettingsVersionWire) {
    const {scope_id, revision, value} = await changeSettings(this.mux, "rsi.agent-presets", expected, {fields:{default:id}});
    return this.#applyModeSettings({scope_id, revision}, {default:value.default});
  }

  async setLegacy(enabled: boolean, version: SettingsVersionWire) {
    const saved = await this.mux.call<SettingsVersionWire>(
      `/api/v2/${CONFIG_API}/agent-presets/set-legacy/1/mutation`, {enabled, version},
    );
    this.#applyModeSettings(saved, {legacy_enabled:enabled});
  }

  async readProviders(signal?: AbortSignal): Promise<ProvidersSnapshotWire> {
    const snapshot = providerSnapshot(await this.providerCall<unknown>("providers/read/1/read", {}, signal));
    if (!snapshot) throw Error(t("pluginSettings.failed"));
    return snapshot;
  }

  async #readProviderPage(signal: AbortSignal, access: Promise<boolean>, defaults: Promise<void>) {
    const wasAllowed = this.store.getSnapshot().allowed;
    this.store.setState(s => ({ ...s, loading: true, lastDiagnostic: null }));
    try {
      const readProviders = () => this.readProviders(signal)
        .then(value => ({value}), error => ({error}));
      const speculative = wasAllowed ? readProviders() : undefined;
      if (!await access || signal.aborted) return;
      const outcome = await (speculative ?? readProviders());
      if (signal.aborted) return;
      if ("error" in outcome) throw outcome.error;
      const providersSnapshot = outcome.value;
      const targets = new Map<string, CredentialTarget>();
      for (const entry of providersSnapshot.deployments) {
        const slot = providerSlot(entry);
        targets.set(credentialMapKey(entry.provider, slot), {provider: entry.provider, slot});
      }
      if (!targets.size) targets.set("deepseek:default", {provider:"deepseek", slot:"default"});
      const badges = this.#readCredentialStatuses([...targets.values()], signal).catch(() => null);
      await defaults;
      if (signal.aborted) return;
      this.store.setState(s => ({...s, providersSnapshot}));
      const statuses = await badges;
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

  async acceptCredentialWrite(provider: ProviderKind, slot: string) {
    this.acceptProviderWrite();
    if (!this.store.getSnapshot().allowed) return;
    const signal = this.#modelRead?.signal ?? this.#beginModelRead();
    const status = await this.readCredentialStatus(provider, slot, signal);
    if (signal.aborted) return;
    const key = credentialMapKey(provider, slot);
    this.store.setState(s => ({...s, credentialByKey:{...s.credentialByKey, [key]:status}}));
  }

  #retireModelRead(): void {
    this.#modelRead?.abort();
    this.#modelRead = undefined;
  }

  acceptProviderWrite(providersSnapshot = this.store.getSnapshot().providersSnapshot, retiredKey?: string): void {
    const {allowed, providersSnapshot: current} = this.store.getSnapshot();
    if (!allowed || (current && providersSnapshot && current !== providersSnapshot &&
        BigInt(current.desired_revision) > BigInt(providersSnapshot.desired_revision))) return;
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

  async setDefaultConversationModel(
    model: ModelRefWire | null,
    reasoningEffort: string | null,
  ): Promise<boolean> {
    const fields = model
      ? {default_model:model, default_reasoning_effort:reasoningEffort}
      : ["default_model", "default_reasoning_effort"];
    const receipt = await this.#writeAgentDefaults("default-model", fields,
      model ? "settings.models.defaultSaved" : "settings.models.defaultCleared");
    this.pushReceipt(receipt.operation, receipt.outcome, receipt.message);
    return receipt.outcome === "confirmed";
  }

  setDefaultPermission(mode: PermissionPreset, remember = false): Promise<SetupReceipt> {
    const sandbox = mode === "auto" ? "danger-full-access" : mode;
    return this.#writeAgentDefaults("default-permission", {
      permission_default: {preset:mode, sandbox, approval:mode === "danger-full-access" ? "never" : "ask"},
      ...remember && this.#skip(mode),
    }, "settings.permission.saved");
  }

  #skip(mode: PermissionPreset) {
    const {skipConfirmations} = this.store.getSnapshot();
    return {skip_confirmations:[...skipConfirmations,mode]};
  }

  async skipConfirmation(mode: PermissionPreset) {
    if (this.store.getSnapshot().skipConfirmations.includes(mode)) return;
    const receipt = await this.#writeAgentDefaults("default-permission", this.#skip(mode), "settings.permission.saved");
    if (receipt.outcome !== "confirmed") this.pushReceipt(receipt.operation,receipt.outcome,receipt.message);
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

    this.setBusyOperation(operation);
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
      this.setBusyOperation(null);
    }
  }
}
