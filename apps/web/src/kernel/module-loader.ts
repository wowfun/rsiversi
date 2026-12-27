import { getClientInfo, type BrowserDeviceInfo } from "./device-info.ts";
import { mountSchemaForm, type SchemaFormOptions } from "./schema-form.ts";
import { MuxCallError, type MuxClient, randomHex } from "./mux-client.ts";
import type { SlotRegistrar, SlotRegistry } from "./slots.ts";
import { createStore } from "./store.ts";
import { PLUGIN_HOST_API, WEB_ASSETS_API } from "./wire-contracts.ts";

export type WebModuleAbi = "rsi-esm-v1";

export const WEB_ASSETS_OBSERVE_MODULES_PATH =
  `/api/v2/${WEB_ASSETS_API}/web-assets/observe-modules/1/stream`;
export const WEB_ASSETS_COMMIT_MODULES_PATH =
  `/api/v2/${WEB_ASSETS_API}/web-assets/commit-modules/1/mutation`;
export const PLUGIN_HOST_QUERY_PATH =
  `/api/v2/${PLUGIN_HOST_API}/plugin-host/query/1/read`;
export const PLUGIN_HOST_INVOKE_PATH =
  `/api/v2/${PLUGIN_HOST_API}/plugin-host/invoke/1/mutation`;
export const PLUGIN_HOST_OBSERVE_PATH =
  `/api/v2/${PLUGIN_HOST_API}/plugin-host/observe/1/stream`;

export interface WebBootModuleEntry {
  id: string;
  abi: WebModuleAbi;
  entry_url: string;
  entry_sha256: string;
  module_digest: string;
  style_urls: string[];
  config?: unknown;
}

export type ActivationProgress = (id: string, index: number, total: number) => void;

export interface WebBootManifest {
  revision: string;
  core_sha256?: string;
  reload_required: boolean;
  trusted_inline_styles: boolean;
  desktop_bridge: { name: string; version: number };
  modules: WebBootModuleEntry[];
}

export interface ModuleGraphOfferWire {
  revision: string;
  core_sha256: string;
  reload_required: boolean;
  manifest: WebBootManifest;
}

export interface PluginSessionFacade {
  activeSessionId(): string | null;
  subscribe(listener: (sessionId: string | null) => void): () => void;
}

export interface PluginPanelsFacade {
  isRightDockOpen(): boolean;
  openRightDock(): void;
  closeRightDock(): void;
}

export interface PluginHostReplyWire<T = unknown> {
  host_generation: string;
  result: T;
}

export interface PluginHostObserveEventWire<T = unknown> {
  host_generation: string;
  event: T;
}

export interface PluginHostRpcFacade {
  query<T = unknown>(endpoint: string, payload?: unknown, sessionId?: string): Promise<PluginHostReplyWire<T>>;
  invoke<T = unknown>(endpoint: string, payload?: unknown, sessionId?: string): Promise<PluginHostReplyWire<T>>;
  observe<T = unknown>(
    topic: string,
    handlers: {
      onEvent(event: T, hostGeneration: string): void;
      onError?(err: unknown): void;
      onEnd?(): void;
    },
    options?: { payload?: unknown; cursor?: string },
  ): () => void;
  call<T = unknown>(path: string, body?: unknown): Promise<T>;
  subscribe<T = unknown>(
    path: string,
    body: unknown,
    handlers: {
      onItem(item: T): void;
      onError?(err: unknown): void;
      onEnd?(): void;
    },
  ): () => void;
}

export type PluginDestination =
  | {kind:"list"}
  | {kind:"item"; id:string}
  | {kind:"section"; sectionId:string; entryId:string}
  | {kind:"bundle"; packageName:string};

export interface PluginNavigation {
  openList(): void;
  openItem(id: string): void;
  openSection(sectionId: string, entryId: string): void;
  openBundle(packageName: string): void;
}

export interface PluginClientContext {
  openSettings?(section: string): void;
  openPlugins?(target: PluginDestination, signal: AbortSignal): void;
  slots: SlotRegistry;
  sessions?: PluginSessionFacade;
  panels?: PluginPanelsFacade;
  mux?: MuxClient;
}

export interface ScopedPluginClientContext {
  readonly slots: SlotRegistrar;
  readonly pluginId: string;
  readonly pluginGenerationId: string;
  readonly signal: AbortSignal;
  readonly sessions: PluginSessionFacade;
  readonly panels: PluginPanelsFacade;
  readonly hostRpc: PluginHostRpcFacade;
  readonly settingsNavigation: {open(target: {section:string}): void};
  readonly pluginNavigation: PluginNavigation;
  readonly deviceInfo: {getClientInfo(): BrowserDeviceInfo | undefined};
  readonly schemaForm: {mount(host: HTMLElement, options: SchemaFormOptions): () => void};
}

export type ModuleDisposeFn = () => void;

export function readBootManifestFromDocument(doc: Document = document): WebBootManifest | null {
  const el = doc.getElementById("rsi-web-boot");
  if (!el || !el.textContent) return null;
  return JSON.parse(el.textContent) as WebBootManifest;
}

interface LoadedModuleRecord {
  abi: WebModuleAbi;
  moduleDigest: string;
  styleKeys: string[];
  generationId: string;
  abort: AbortController;
  cleanups: Set<() => void>;
  dispose?: ModuleDisposeFn;
}

interface CandidateActivation {
  id: string;
  record: LoadedModuleRecord;
}

const HEX_64_RE = /^[0-9a-f]{64}$/;

function isUnchangedModule(prevMod: LoadedModuleRecord, nextMod: WebBootModuleEntry): boolean {
  return nextMod.abi === prevMod.abi && nextMod.module_digest === prevMod.moduleDigest;
}

export class GovernedModuleLoader {
  readonly #context: PluginClientContext | undefined;
  readonly #loadedModules = new Map<string, LoadedModuleRecord>();
  readonly #styleElements = new Map<string, HTMLLinkElement>();
  readonly #importer: (url: string) => Promise<unknown>;
  #bootedTrustedInlineStyles: boolean | null = null;
  #bootedCoreSha256: string | null = null;
  #generationSeq = 0;
  #queue: Promise<void> = Promise.resolve();

  readonly state = createStore<{
    revision: string | null;
    coreSha256: string | null;
    loadedModules: string[];
    reloadRequired: boolean;
  }>({
    revision: null,
    coreSha256: null,
    loadedModules: [],
    reloadRequired: false,
  });

  constructor(
    context?: PluginClientContext,
    options?: {
      importer?: (url: string) => Promise<unknown>;
    },
  ) {
    this.#context = context;
    this.#importer =
      options?.importer ?? ((url: string) => import(/* @vite-ignore */ url));
  }

  applyBootManifest(
    manifest: WebBootManifest,
    onReloadRequired: () => void = () => location.reload(),
    onActivate?: ActivationProgress,
  ): Promise<void> {
    const run = this.#queue.then(() => this.#applyManifestInternal(manifest, onReloadRequired, onActivate));
    this.#queue = run.catch(() => {});
    return run;
  }

  async #applyManifestInternal(
    manifest: WebBootManifest,
    onReloadRequired: () => void,
    onActivate?: ActivationProgress,
  ): Promise<void> {
    const nextById = new Map<string, WebBootModuleEntry>();
    for (const mod of manifest.modules) {
      if (nextById.has(mod.id)) {
        throw new Error(`Duplicate module id '${mod.id}' in boot manifest`);
      }
      if (mod.abi !== "rsi-esm-v1") {
        throw new Error(`Unsupported module ABI '${String(mod.abi)}' for '${mod.id}'`);
      }
      if (typeof mod.module_digest !== "string" || !HEX_64_RE.test(mod.module_digest)) {
        throw new Error(`Invalid or missing v5 module_digest for '${mod.id}'`);
      }
      nextById.set(mod.id, mod);
    }

    const prevRevision = this.state.getSnapshot().revision;
    if (prevRevision !== null && prevRevision !== manifest.revision) {
      const corePolicyChanged =
        manifest.reload_required ||
        (this.#bootedTrustedInlineStyles !== null &&
          this.#bootedTrustedInlineStyles !== manifest.trusted_inline_styles) ||
        (this.#bootedCoreSha256 !== null &&
          manifest.core_sha256 !== undefined &&
          this.#bootedCoreSha256 !== manifest.core_sha256);
      if (corePolicyChanged) {
        this.state.setState(prev => ({ ...prev, reloadRequired: true }));
        onReloadRequired();
        return;
      }
    } else if (manifest.reload_required) {
      this.state.setState(prev => ({ ...prev, reloadRequired: true }));
      onReloadRequired();
      return;
    }

    const candidates: CandidateActivation[] = [];
    const prefetched = manifest.modules.map(mod => {
      const existing = this.#loadedModules.get(mod.id);
      if (existing && isUnchangedModule(existing, mod)) return null;
      const pending = this.#importer(mod.entry_url);
      pending.catch(() => {});
      return pending;
    });

    try {
      for (let index = 0; index < manifest.modules.length; index++) {
        const mod = manifest.modules[index]!;
        const pendingImport = prefetched[index];
        if (!pendingImport) {
          continue;
        }

        onActivate?.(mod.id, index, manifest.modules.length);
        this.#generationSeq += 1;
        const generationId = `${mod.id}@${this.#generationSeq}`;
        const styleKeys: string[] = [];
        for (const styleUrl of mod.style_urls) {
          const styleKey = `${generationId}:${styleUrl}`;
          styleKeys.push(styleKey);
          this.#ensureStylesheet(styleKey, styleUrl);
        }

        const abort = new AbortController();
        const cleanups = new Set<() => void>();
        const candidateRecord: LoadedModuleRecord = {
          abi: mod.abi,
          moduleDigest: mod.module_digest,
          styleKeys,
          generationId,
          abort,
          cleanups,
        };
        candidates.push({
          id: mod.id,
          record: candidateRecord,
        });

        const scopedContext = this.#createScopedContext(mod.id, generationId, abort.signal, cleanups);
        const ns = (await pendingImport) as {
          activate?: (
            ctxOrConfig: unknown,
            maybeConfig?: unknown,
          ) => void | ModuleDisposeFn | Promise<void | ModuleDisposeFn>;
        };
        if (typeof ns.activate === "function") {
          const out = scopedContext
            ? await ns.activate(scopedContext, mod.config)
            : await ns.activate(mod.config);
          if (typeof out === "function") {
            candidateRecord.dispose = out;
          }
        }
      }
    } catch (err) {
      for (let i = candidates.length - 1; i >= 0; i -= 1) {
        this.#disposeRecord(candidates[i]!.record);
      }
      throw err;
    }

    // All candidate modules mounted cleanly: dispose removed or replaced predecessors!
    for (const [id, prevMod] of this.#loadedModules) {
      const nextMod = nextById.get(id);
      if (!nextMod || !isUnchangedModule(prevMod, nextMod)) {
        this.#loadedModules.delete(id);
        this.#disposeRecord(prevMod);
      }
    }

    for (const cand of candidates) {
      this.#loadedModules.set(cand.id, cand.record);
    }

    this.#bootedTrustedInlineStyles = manifest.trusted_inline_styles;
    if (manifest.core_sha256 !== undefined) {
      this.#bootedCoreSha256 = manifest.core_sha256;
    }
    this.state.setState({
      revision: manifest.revision,
      coreSha256: this.#bootedCoreSha256,
      loadedModules: [...this.#loadedModules.keys()],
      reloadRequired: false,
    });
  }

  startLiveObservation(
    mux: MuxClient,
    onReloadRequired: () => void = () => location.reload(),
  ): () => void {
    let closed = false;
    let unsubStream: (() => void) | null = null;
    let reconnectTimer: ReturnType<typeof setTimeout> | null = null;

    const clearTimer = () => {
      if (reconnectTimer !== null) {
        clearTimeout(reconnectTimer);
        reconnectTimer = null;
      }
    };

    const stopCurrentStream = () => {
      if (unsubStream) {
        const fn = unsubStream;
        unsubStream = null;
        fn();
      }
    };

    const scheduleResubscribe = (delayMs = 250) => {
      if (closed || reconnectTimer !== null) return;
      reconnectTimer = setTimeout(() => {
        reconnectTimer = null;
        if (!closed && mux.connected && !unsubStream) {
          subscribeOnce();
        }
      }, delayMs);
    };

    const subscribeOnce = () => {
      if (closed || !mux.connected || unsubStream) return;
      const application = randomHex(16);
      const snap = this.state.getSnapshot();
      try {
        unsubStream = mux.subscribe<ModuleGraphOfferWire>(
          WEB_ASSETS_OBSERVE_MODULES_PATH,
          {
            application,
            ...(snap.revision ? { displayed_revision: snap.revision } : {}),
            ...(snap.coreSha256 ? { displayed_core_sha256: snap.coreSha256 } : {}),
          },
          {
            onItem: async offer => {
              if (closed) return;
              if (offer.reload_required) {
                this.state.setState(prev => ({ ...prev, reloadRequired: true }));
                stopCurrentStream();
                onReloadRequired();
                return;
              }
              let accepted = false;
              try {
                await this.applyBootManifest(offer.manifest, onReloadRequired);
                if (this.state.getSnapshot().reloadRequired) {
                  stopCurrentStream();
                  return;
                }
                accepted = true;
              } catch {
                accepted = false;
              }
              if (closed) return;
              try {
                await mux.call(WEB_ASSETS_COMMIT_MODULES_PATH, {
                  application,
                  revision: offer.revision,
                  accept: accepted,
                });
              } catch {
                // Unknown commit outcome requires closing and explicitly reconnecting the observer.
                stopCurrentStream();
                scheduleResubscribe(250);
              }
            },
            onError: err => {
              unsubStream = null;
              if (closed) return;
              const code = (err instanceof MuxCallError
                ? (err.detail as { code?: unknown } | null)?.code
                : undefined);
              if (code === "protocol_mismatch") {
                this.state.setState(prev => ({ ...prev, reloadRequired: true }));
                onReloadRequired();
                return;
              }
              if (mux.connected && code !== "unavailable") {
                scheduleResubscribe(500);
              }
            },
            onEnd: () => {
              unsubStream = null;
              if (!closed && mux.connected) {
                scheduleResubscribe(500);
              }
            },
          },
        );
      } catch {
        unsubStream = null;
      }
    };

    const unsubStatus = mux.onStatusChange(connected => {
      clearTimer();
      if (connected) {
        stopCurrentStream();
        subscribeOnce();
      } else {
        unsubStream = null;
      }
    });

    if (mux.connected) {
      subscribeOnce();
    }

    return () => {
      closed = true;
      clearTimer();
      unsubStatus();
      stopCurrentStream();
    };
  }

  #createScopedContext(
    pluginId: string,
    generationId: string,
    signal: AbortSignal,
    cleanups: Set<() => void>,
  ): ScopedPluginClientContext | undefined {
    if (!this.#context) return undefined;
    const { slots, sessions: baseSessions, panels: basePanels, mux, openSettings, openPlugins } = this.#context;
    const navigate = (target: PluginDestination) => {
      if (!signal.aborted) openPlugins?.(target, signal);
    };
    const track = (stop: () => void) => {
      let stopped = false;
      const wrapped = () => {
        if (stopped) return;
        stopped = true;
        cleanups.delete(wrapped);
        try { stop(); } catch { /* isolate teardown */ }
      };
      cleanups.add(wrapped);
      return wrapped;
    };
    const sessions: PluginSessionFacade = {
      activeSessionId: () => baseSessions?.activeSessionId() ?? slots.activeSessionId,
      subscribe(listener) {
        if (signal.aborted || !baseSessions) return () => {};
        return track(baseSessions.subscribe(id => {
          if (!signal.aborted) listener(id);
        }));
      },
    };
    const panels: PluginPanelsFacade = {
      isRightDockOpen: () => basePanels?.isRightDockOpen() ?? false,
      openRightDock: () => { if (!signal.aborted) basePanels?.openRightDock(); },
      closeRightDock: () => { if (!signal.aborted) basePanels?.closeRightDock(); },
    };
    const requireMux = () => {
      if (!mux) throw new Error("Plugin hostRpc is unavailable in this environment");
      if (signal.aborted) throw new Error(`Plugin generation '${generationId}' is retired`);
      return mux;
    };
    const hostRpc: PluginHostRpcFacade = {
      async query<T = unknown>(endpoint: string, payload: unknown = {}, sessionId?: string) {
        return requireMux().call<PluginHostReplyWire<T>>(
          PLUGIN_HOST_QUERY_PATH,
          sessionId !== undefined ? { endpoint, payload, session_id: sessionId } : { endpoint, payload },
          signal,
        );
      },
      async invoke<T = unknown>(endpoint: string, payload: unknown = {}, sessionId?: string) {
        return requireMux().call<PluginHostReplyWire<T>>(
          PLUGIN_HOST_INVOKE_PATH,
          sessionId !== undefined ? { endpoint, payload, session_id: sessionId } : { endpoint, payload },
          signal,
        );
      },
      observe<T = unknown>(
        topic: string,
        handlers: {
          onEvent(event: T, hostGeneration: string): void;
          onError?(err: unknown): void;
          onEnd?(): void;
        },
        options?: { payload?: unknown; cursor?: string },
      ) {
        const client = requireMux();
        return track(client.subscribe<PluginHostObserveEventWire<T>>(
          PLUGIN_HOST_OBSERVE_PATH,
          {
            topic,
            payload: options?.payload ?? {},
            ...(options?.cursor !== undefined ? { cursor: options.cursor } : {}),
          },
          {
            onItem: item => { if (!signal.aborted) handlers.onEvent(item.event, item.host_generation); },
            onError: err => { if (!signal.aborted) handlers.onError?.(err); },
            onEnd: () => { if (!signal.aborted) handlers.onEnd?.(); },
          },
        ));
      },
      async call<T = unknown>(path: string, body?: unknown) {
        return requireMux().call<T>(path, body, signal);
      },
      subscribe<T = unknown>(
        path: string,
        body: unknown,
        handlers: {
          onItem(item: T): void;
          onError?(err: unknown): void;
          onEnd?(): void;
        },
      ) {
        const client = requireMux();
        return track(client.subscribe<T>(path, body, {
          onItem: item => { if (!signal.aborted) handlers.onItem(item); },
          onError: err => { if (!signal.aborted) handlers.onError?.(err); },
          onEnd: () => { if (!signal.aborted) handlers.onEnd?.(); },
        }));
      },
    };
    return Object.freeze<ScopedPluginClientContext>({
      slots: slots.forGeneration(generationId, pluginId),
      settingsNavigation: {
        open({section}) { if (!signal.aborted) openSettings?.(section); },
      },
      pluginNavigation: {
        openList: () => navigate({kind:"list"}),
        openItem: id => navigate({kind:"item", id}),
        openSection: (sectionId, entryId) => navigate({kind:"section", sectionId, entryId}),
        openBundle: packageName => navigate({kind:"bundle", packageName}),
      },
      deviceInfo: {getClientInfo: () => signal.aborted ? undefined : getClientInfo()},
      schemaForm: {
        mount(host, options) {
          return signal.aborted ? () => {} : track(mountSchemaForm(host, options));
        },
      },
      pluginId,
      pluginGenerationId: generationId,
      signal,
      sessions,
      panels,
      hostRpc,
    });
  }

  #disposeRecord(record: LoadedModuleRecord): void {
    record.abort.abort();
    const pending = Array.from(record.cleanups);
    record.cleanups.clear();
    for (let i = pending.length - 1; i >= 0; i -= 1) {
      pending[i]!();
    }
    this.#context?.slots.discardGeneration(record.generationId);
    if (typeof record.dispose === "function") {
      try {
        record.dispose();
      } catch {
        // Isolate plugin disposal errors from host page stability.
      }
    }
    for (const styleKey of record.styleKeys) {
      const el = this.#styleElements.get(styleKey);
      if (el) {
        el.remove();
        this.#styleElements.delete(styleKey);
      }
    }
  }

  #ensureStylesheet(key: string, href: string): void {
    if (typeof document === "undefined" || this.#styleElements.has(key)) return;
    const link = document.createElement("link");
    link.rel = "stylesheet";
    link.href = href;
    document.head.appendChild(link);
    this.#styleElements.set(key, link);
  }
}
