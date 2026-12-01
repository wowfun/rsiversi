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

export interface SyncCjsModuleDescriptor {
  id: string;
  factory: (requireFn: (specifier: string) => unknown) => unknown;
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

export class GovernedModuleLoader {
  readonly #cjsRegistry = new Map<string, unknown>();
  readonly #loadedModuleIds = new Set<string>();
  readonly #styleElements = new Map<string, HTMLLinkElement>();
  readonly state = createStore<{
    revision: string | null;
    loadedModules: string[];
    reloadRequired: boolean;
  }>({
    revision: null,
    loadedModules: [],
    reloadRequired: false,
  });

  installCjsShim(targetWindow: Window = window): GlobalModuleLoaderShim {
    const shim: GlobalModuleLoaderShim = {
      define: (id: string, exportsValue: unknown) => {
        this.#cjsRegistry.set(id, exportsValue);
      },
      has: (id: string) => this.#cjsRegistry.has(id),
      require: (id: string) => {
        if (!this.#cjsRegistry.has(id)) {
          throw new Error(`Module '${id}' is not registered in governed __ModuleLoader__`);
        }
        return this.#cjsRegistry.get(id);
      },
      load: (descriptor: SyncCjsModuleDescriptor) => {
        const modExports = descriptor.factory(shim.require);
        this.#cjsRegistry.set(descriptor.id, modExports);
        return modExports;
      },
    };
    targetWindow.__ModuleLoader__ = shim;
    return shim;
  }

  async applyBootManifest(
    manifest: WebBootManifest,
    onReloadRequired: () => void = () => location.reload(),
  ): Promise<void> {
    if (manifest.reload_required) {
      this.state.setState(prev => ({ ...prev, reloadRequired: true }));
      onReloadRequired();
      return;
    }

    const hasCjsModules = manifest.modules.some(m => m.abi === "rsi-cjs-v1");
    if (hasCjsModules && typeof window !== "undefined" && !window.__ModuleLoader__) {
      this.installCjsShim(window);
    }

    for (const mod of manifest.modules) {
      if (this.#loadedModuleIds.has(mod.id)) continue;
      for (const styleUrl of mod.style_urls) {
        this.#ensureStylesheet(`${mod.id}:${styleUrl}`, styleUrl);
      }
      if (mod.abi === "rsi-esm-v1") {
        const ns = (await import(/* @vite-ignore */ mod.entry_url)) as {
          activate?: (config: unknown) => void | Promise<void>;
        };
        if (typeof ns.activate === "function") {
          await ns.activate(mod.config);
        }
      } else {
        await this.#loadScriptElement(mod.entry_url);
      }
      this.#loadedModuleIds.add(mod.id);
    }

    this.state.setState({
      revision: manifest.revision,
      loadedModules: [...this.#loadedModuleIds],
      reloadRequired: false,
    });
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
