import { MuxCallError, type MuxClient, randomHex } from "./mux-client.ts";
import type { SlotRegistrar, SlotRegistry } from "./slots.ts";
import { createStore } from "./store.ts";

export type WebModuleAbi = "rsi-esm-v1" | "rsi-cjs-v1";

export const WEB_ASSETS_OBSERVE_MODULES_PATH =
  "/api/v2/rsi-web-assets-api/5/web-assets/observe-modules/1/subscription";
export const WEB_ASSETS_COMMIT_MODULES_PATH =
  "/api/v2/rsi-web-assets-api/5/web-assets/commit-modules/1/mutation";

export interface WebBootModuleEntry {
  id: string;
  abi: WebModuleAbi;
  entry_url: string;
  entry_sha256: string;
  module_digest?: string;
  style_urls: string[];
  config?: unknown;
}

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

export interface PluginClientContext {
  slots: SlotRegistry;
  [key: string]: unknown;
}

export interface ScopedPluginClientContext {
  slots: SlotRegistrar;
  pluginId: string;
  pluginGenerationId: string;
  [key: string]: unknown;
}

export type ModuleDisposeFn = () => void;

export interface SyncCjsModuleDescriptor {
  id: string;
  factory: (
    requireFn: (specifier: string) => unknown,
    moduleObj: { exports: unknown },
    exportsObj: Record<string, unknown>,
  ) => unknown;
}

export interface GlobalModuleLoaderShim {
  define(id: string, exportsValue: unknown): void;
  require(id: string): unknown;
  load(descriptor: SyncCjsModuleDescriptor): unknown;
  has(id: string): boolean;
}

declare global {
  interface Window {
    __ModuleLoader__?: GlobalModuleLoaderShim;
    __RSI_WEB_BOOT__?: WebBootManifest;
  }
}

export function readBootManifestFromDocument(doc: Document = document): WebBootManifest | null {
  const el = doc.getElementById("rsi-web-boot");
  if (!el || !el.textContent) return null;
  const parsed = JSON.parse(el.textContent) as WebBootManifest;
  if (typeof window !== "undefined") {
    window.__RSI_WEB_BOOT__ = parsed;
  }
  return parsed;
}

interface LoadedModuleRecord {
  abi: WebModuleAbi;
  entryUrl: string;
  entrySha256: string;
  moduleDigest: string | null;
  styleUrls: string[];
  styleKeys: string[];
  generationId: string;
  dispose?: ModuleDisposeFn;
}

interface CandidateActivation {
  id: string;
  record: LoadedModuleRecord;
  previousCjsHad: boolean;
  previousCjsValue: unknown;
}

function isUnchangedModule(prevMod: LoadedModuleRecord, nextMod: WebBootModuleEntry): boolean {
  if (nextMod.abi !== prevMod.abi) return false;
  if (nextMod.module_digest && prevMod.moduleDigest) {
    return nextMod.module_digest === prevMod.moduleDigest;
  }
  return (
    nextMod.entry_url === prevMod.entryUrl &&
    nextMod.entry_sha256 === prevMod.entrySha256 &&
    nextMod.style_urls.length === prevMod.styleUrls.length &&
    nextMod.style_urls.every((url, idx) => url === prevMod.styleUrls[idx])
  );
}

export class GovernedModuleLoader {
  readonly #context: PluginClientContext | undefined;
  readonly #cjsRegistry = new Map<string, unknown>();
  readonly #loadedModules = new Map<string, LoadedModuleRecord>();
  readonly #styleElements = new Map<string, HTMLLinkElement>();
  readonly #importer: (url: string) => Promise<unknown>;
  readonly #scriptLoader: ((src: string) => Promise<void>) | undefined;
  #activeCjsContext: ScopedPluginClientContext | PluginClientContext | undefined;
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
      scriptLoader?: (src: string) => Promise<void>;
    },
  ) {
    this.#context = context;
    this.#importer =
      options?.importer ?? ((url: string) => import(/* @vite-ignore */ url));
    this.#scriptLoader = options?.scriptLoader;
  }

  installCjsShim(targetWindow: Window = window): GlobalModuleLoaderShim {
    const shim: GlobalModuleLoaderShim = {
      define: (id: string, exportsValue: unknown) => {
        if (this.#cjsRegistry.has(id)) {
          throw new Error(`Duplicate module '${id}' in __ModuleLoader__`);
        }
        this.#cjsRegistry.set(id, exportsValue);
      },
      has: (id: string) => this.#cjsRegistry.has(id),
      require: (id: string) => {
        if (id === "@rsiversi/client") {
          const ctx = this.#activeCjsContext ?? this.#context;
          if (ctx) return ctx;
        }
        if (!this.#cjsRegistry.has(id)) {
          throw new Error(`Module '${id}' is not registered in __ModuleLoader__`);
        }
        return this.#cjsRegistry.get(id);
      },
      load: (descriptor: SyncCjsModuleDescriptor) => {
        if (this.#cjsRegistry.has(descriptor.id)) {
          throw new Error(`Duplicate module '${descriptor.id}' in __ModuleLoader__`);
        }
        const initialExports: Record<string, unknown> = {};
        const moduleObj: { exports: unknown } = { exports: initialExports };
        const ret = descriptor.factory(shim.require, moduleObj, initialExports);
        const resolved =
          moduleObj.exports !== initialExports || ret === undefined ? moduleObj.exports : ret;
        this.#cjsRegistry.set(descriptor.id, resolved);
        return resolved;
      },
    };
    targetWindow.__ModuleLoader__ = shim;
    return shim;
  }

  applyBootManifest(
    manifest: WebBootManifest,
    onReloadRequired: () => void = () => location.reload(),
  ): Promise<void> {
    const run = this.#queue.then(() => this.#applyManifestInternal(manifest, onReloadRequired));
    this.#queue = run.catch(() => {});
    return run;
  }

  async #applyManifestInternal(
    manifest: WebBootManifest,
    onReloadRequired: () => void,
  ): Promise<void> {
    const seenIds = new Set<string>();
    for (const mod of manifest.modules) {
      if (!seenIds.add(mod.id)) {
        throw new Error(`Duplicate module id '${mod.id}' in boot manifest`);
      }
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

    const hasCjsModules = manifest.modules.some(m => m.abi === "rsi-cjs-v1");
    if (hasCjsModules && typeof window !== "undefined" && !window.__ModuleLoader__) {
      this.installCjsShim(window);
    }

    const nextById = new Map(manifest.modules.map(m => [m.id, m]));
    const candidates: CandidateActivation[] = [];

    try {
      for (const mod of manifest.modules) {
        const existing = this.#loadedModules.get(mod.id);
        if (existing && isUnchangedModule(existing, mod)) {
          continue;
        }

        this.#generationSeq += 1;
        const generationId = `${mod.id}@${this.#generationSeq}`;
        const styleKeys: string[] = [];
        for (const styleUrl of mod.style_urls) {
          const styleKey = `${generationId}:${styleUrl}`;
          styleKeys.push(styleKey);
          this.#ensureStylesheet(styleKey, styleUrl);
        }

        const previousCjsHad = this.#cjsRegistry.has(mod.id);
        const previousCjsValue = this.#cjsRegistry.get(mod.id);
        if (mod.abi === "rsi-cjs-v1" && previousCjsHad) {
          this.#cjsRegistry.delete(mod.id);
        }

        const candidateRecord: LoadedModuleRecord = {
          abi: mod.abi,
          entryUrl: mod.entry_url,
          entrySha256: mod.entry_sha256,
          moduleDigest: mod.module_digest ?? null,
          styleUrls: [...mod.style_urls],
          styleKeys,
          generationId,
        };
        candidates.push({
          id: mod.id,
          record: candidateRecord,
          previousCjsHad,
          previousCjsValue,
        });

        const scopedContext = this.#createScopedContext(mod.id, generationId);
        if (mod.abi === "rsi-esm-v1") {
          const ns = (await this.#importer(mod.entry_url)) as {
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
        } else {
          this.#activeCjsContext = scopedContext;
          try {
            await this.#loadScriptElement(mod.entry_url);
          } finally {
            this.#activeCjsContext = undefined;
          }
        }
      }
    } catch (err) {
      for (let i = candidates.length - 1; i >= 0; i -= 1) {
        const cand = candidates[i]!;
        this.#disposeRecord(cand.record);
        if (cand.record.abi === "rsi-cjs-v1") {
          if (cand.previousCjsHad) {
            this.#cjsRegistry.set(cand.id, cand.previousCjsValue);
          } else {
            this.#cjsRegistry.delete(cand.id);
          }
        }
      }
      throw err;
    }

    // All candidate modules mounted cleanly: dispose removed or replaced predecessors!
    for (const [id, prevMod] of [...this.#loadedModules.entries()]) {
      const nextMod = nextById.get(id);
      if (!nextMod || !isUnchangedModule(prevMod, nextMod)) {
        this.#loadedModules.delete(id);
        if (!nextMod || nextMod.abi !== "rsi-cjs-v1") {
          this.#cjsRegistry.delete(id);
        }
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
  ): ScopedPluginClientContext | undefined {
    if (!this.#context) return undefined;
    const { slots, ...rest } = this.#context;
    return {
      ...rest,
      slots: slots.forGeneration(generationId, pluginId),
      pluginId,
      pluginGenerationId: generationId,
    };
  }

  #disposeRecord(record: LoadedModuleRecord): void {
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

  #loadScriptElement(src: string): Promise<void> {
    if (this.#scriptLoader) {
      return this.#scriptLoader(src);
    }
    return new Promise((resolve, reject) => {
      const script = document.createElement("script");
      script.src = src;
      script.async = false;
      script.addEventListener("load", () => resolve(), { once: true });
      script.addEventListener("error", () => reject(new Error(`Failed to load ${src}`)), {
        once: true,
      });
      document.head.appendChild(script);
    });
  }
}
