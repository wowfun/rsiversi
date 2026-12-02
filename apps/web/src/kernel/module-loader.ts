import type { SlotRegistry } from "./slots.ts";
import { createStore } from "./store.ts";

export type WebModuleAbi = "rsi-esm-v1" | "rsi-cjs-v1";

export interface WebBootModuleEntry {
  id: string;
  abi: WebModuleAbi;
  entry_url: string;
  entry_sha256: string;
  style_urls: string[];
  config?: unknown;
}

export interface WebBootManifest {
  revision: string;
  reload_required: boolean;
  trusted_inline_styles: boolean;
  desktop_bridge: { name: string; version: number };
  modules: WebBootModuleEntry[];
}

export interface PluginClientContext {
  slots: SlotRegistry;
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
  styleUrls: string[];
  dispose?: ModuleDisposeFn;
}

export class GovernedModuleLoader {
  readonly #context: PluginClientContext | undefined;
  readonly #cjsRegistry = new Map<string, unknown>();
  readonly #loadedModules = new Map<string, LoadedModuleRecord>();
  readonly #styleElements = new Map<string, HTMLLinkElement>();
  #bootedTrustedInlineStyles: boolean | null = null;
  readonly state = createStore<{
    revision: string | null;
    loadedModules: string[];
    reloadRequired: boolean;
  }>({
    revision: null,
    loadedModules: [],
    reloadRequired: false,
  });

  constructor(context?: PluginClientContext) {
    this.#context = context;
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
        if (id === "@rsiversi/client" && this.#context) {
          return this.#context;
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

  async applyBootManifest(
    manifest: WebBootManifest,
    onReloadRequired: () => void = () => location.reload(),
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
          this.#bootedTrustedInlineStyles !== manifest.trusted_inline_styles);
      if (corePolicyChanged) {
        this.state.setState(prev => ({ ...prev, reloadRequired: true }));
        onReloadRequired();
        return;
      }

      // Live hot-dispose any removed or changed module in place without full page reload!
      const nextById = new Map(manifest.modules.map(m => [m.id, m]));
      for (const [id, prevMod] of [...this.#loadedModules.entries()]) {
        const nextMod = nextById.get(id);
        const unchanged =
          nextMod &&
          nextMod.abi === prevMod.abi &&
          nextMod.entry_url === prevMod.entryUrl &&
          nextMod.entry_sha256 === prevMod.entrySha256 &&
          nextMod.style_urls.length === prevMod.styleUrls.length &&
          nextMod.style_urls.every((url, idx) => url === prevMod.styleUrls[idx]);
        if (!unchanged) {
          this.#disposeModule(id, prevMod);
        }
      }
    }

    const hasCjsModules = manifest.modules.some(m => m.abi === "rsi-cjs-v1");
    if (hasCjsModules && typeof window !== "undefined" && !window.__ModuleLoader__) {
      this.installCjsShim(window);
    }

    for (const mod of manifest.modules) {
      if (this.#loadedModules.has(mod.id)) continue;
      for (const styleUrl of mod.style_urls) {
        this.#ensureStylesheet(`${mod.id}:${styleUrl}`, styleUrl);
      }
      let dispose: ModuleDisposeFn | undefined;
      if (mod.abi === "rsi-esm-v1") {
        const ns = (await import(/* @vite-ignore */ mod.entry_url)) as {
          activate?: (
            ctxOrConfig: unknown,
            maybeConfig?: unknown,
          ) => void | ModuleDisposeFn | Promise<void | ModuleDisposeFn>;
        };
        if (typeof ns.activate === "function") {
          const out = this.#context
            ? await ns.activate(this.#context, mod.config)
            : await ns.activate(mod.config);
          if (typeof out === "function") {
            dispose = out;
          }
        }
      } else {
        await this.#loadScriptElement(mod.entry_url);
      }
      this.#loadedModules.set(mod.id, {
        abi: mod.abi,
        entryUrl: mod.entry_url,
        entrySha256: mod.entry_sha256,
        styleUrls: [...mod.style_urls],
        dispose,
      });
    }

    this.#bootedTrustedInlineStyles = manifest.trusted_inline_styles;
    this.state.setState({
      revision: manifest.revision,
      loadedModules: [...this.#loadedModules.keys()],
      reloadRequired: false,
    });
  }

  #disposeModule(id: string, record: LoadedModuleRecord): void {
    this.#loadedModules.delete(id);
    this.#cjsRegistry.delete(id);
    if (typeof record.dispose === "function") {
      try {
        record.dispose();
      } catch {
        // Isolate plugin disposal errors from host page stability.
      }
    }
    for (const styleUrl of record.styleUrls) {
      const key = `${id}:${styleUrl}`;
      const el = this.#styleElements.get(key);
      if (el) {
        el.remove();
        this.#styleElements.delete(key);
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
