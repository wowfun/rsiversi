// Local-only "Open in" split button backed by rsi-directory-picker-api v6 apps/1 & open-app/1.
// Hidden whenever the caller is remote, the target is SSH, or the Host was launched over SSH.

import { icon } from "../../primitives/icon.ts";
import { t } from "../../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../../kernel/mux-client.ts";
import { DIRECTORY_PICKER_API } from "../../models/session-store.ts";

export type LocalAppCategory = "file_manager" | "editor" | "terminal";

export interface LocalApp {
  id: string;
  label: string;
  category: LocalAppCategory;
}

export const OPEN_IN_APP_CHOICE_KEY = "rsi.open-in-app.choice";

const appsCacheByMux = new WeakMap<MuxClient, Promise<LocalApp[]>>();

export function fetchLocalApps(mux: MuxClient, signal?: AbortSignal): Promise<LocalApp[]> {
  const existing = appsCacheByMux.get(mux);
  if (existing) return existing;
  const pending = mux
    .call<LocalApp[]>(`${DIRECTORY_PICKER_API}/apps/1/read`, null, signal)
    .then(
      apps => (Array.isArray(apps) ? apps.filter(isValidLocalApp) : []),
      () => [],
    );
  appsCacheByMux.set(mux, pending);
  return pending;
}

function isValidLocalApp(value: unknown): value is LocalApp {
  if (!value || typeof value !== "object") return false;
  const row = value as Partial<LocalApp>;
  return (
    typeof row.id === "string" && row.id.length > 0 &&
    typeof row.label === "string" && row.label.length > 0 &&
    (row.category === "file_manager" || row.category === "editor" || row.category === "terminal")
  );
}

export async function openPathInLocalApp(
  mux: MuxClient,
  appId: string,
  path: string,
  signal?: AbortSignal,
): Promise<void> {
  await mux.call<null>(
    `${DIRECTORY_PICKER_API}/open-app/1/mutation`,
    { app_id: appId, path },
    signal,
  );
}

export function loadSavedAppChoice(storage?: Pick<Storage, "getItem"> | null): string | null {
  try {
    const store = storage === undefined ? globalThis.localStorage : storage;
    const raw = store?.getItem(OPEN_IN_APP_CHOICE_KEY);
    return typeof raw === "string" && raw.length > 0 ? raw : null;
  } catch {
    return null;
  }
}

export function saveAppChoice(appId: string, storage?: Pick<Storage, "setItem"> | null): void {
  try {
    const store = storage === undefined ? globalThis.localStorage : storage;
    store?.setItem(OPEN_IN_APP_CHOICE_KEY, appId);
  } catch {
    // Storage may be unavailable in private browsing or sandboxed contexts.
  }
}

export interface OpenInAppMountOptions {
  doc: Document;
  mux: MuxClient;
  getTargetPath: () => string | null;
  isLocalTarget: () => boolean;
  onStatus?: (message: string | null) => void;
  storage?: Pick<Storage, "getItem" | "setItem"> | null;
  signal?: AbortSignal;
}

export interface OpenInAppControl {
  readonly element: HTMLDivElement;
  openSelected(): void;
  refresh(): void;
  dispose(): void;
}

export function mountOpenInAppButton(options: OpenInAppMountOptions): OpenInAppControl {
  const { doc, mux, getTargetPath, isLocalTarget, onStatus, storage, signal } = options;
  const lifetime = new AbortController();
  const onParentAbort = () => lifetime.abort();
  signal?.addEventListener("abort", onParentAbort, { once: true });

  const root = doc.createElement("div");
  root.className = "rsi-open-in-split";
  root.dataset.testid = "open-in-app";
  root.hidden = true;

  const primaryBtn = doc.createElement("button");
  primaryBtn.type = "button";
  primaryBtn.className = "rsi-btn rsi-open-in-primary";
  primaryBtn.dataset.action = "open-in-app";

  const menuBtn = doc.createElement("button");
  menuBtn.type = "button";
  menuBtn.className = "rsi-btn rsi-open-in-caret";
  menuBtn.dataset.action = "open-in-app-menu";
  menuBtn.setAttribute("aria-haspopup", "menu");
  menuBtn.setAttribute("aria-expanded", "false");
  menuBtn.setAttribute("aria-label", t("openIn.choose"));
  menuBtn.append(icon(doc, "chevron-down"));

  const menu = doc.createElement("div");
  menu.className = "rsi-open-in-menu";
  menu.setAttribute("role", "menu");
  menu.hidden = true;

  root.append(primaryBtn, menuBtn, menu);

  let apps: LocalApp[] = [];
  let selectedId: string | null = loadSavedAppChoice(storage);
  let busy = false;
  let menuOpen = false;
  let queried = false;

  const selectedApp = (): LocalApp | undefined =>
    apps.find(app => app.id === selectedId) ?? apps[0];

  const closeMenu = () => {
    if (!menuOpen) return;
    menuOpen = false;
    menu.hidden = true;
    menuBtn.setAttribute("aria-expanded", "false");
  };

  const renderState = () => {
    const targetPath = getTargetPath();
    const visible = isLocalTarget() && Boolean(targetPath) && apps.length > 0;
    root.hidden = !visible;
    if (!visible) {
      closeMenu();
      return;
    }
    const chosen = selectedApp();
    if (!chosen) return;
    primaryBtn.textContent = `${t("openIn.prefix")} ${chosen.label}`;
    primaryBtn.title = `${t("openIn.prefix")} ${chosen.label}\n${targetPath ?? ""}`;
    menuBtn.hidden = apps.length <= 1;

    menu.replaceChildren();
    for (const app of apps) {
      const item = doc.createElement("button");
      item.type = "button";
      item.className = app.id === chosen.id ? "rsi-btn-ghost is-active" : "rsi-btn-ghost";
      item.setAttribute("role", "menuitemradio");
      item.setAttribute("aria-checked", String(app.id === chosen.id));
      item.dataset.openAppId = app.id;
      item.textContent = app.label;
      item.addEventListener("click", () => {
        selectedId = app.id;
        saveAppChoice(app.id, storage);
        closeMenu();
        renderState();
        void launch(app);
      });
      menu.appendChild(item);
    }
  };

  const launch = async (app: LocalApp) => {
    const targetPath = getTargetPath();
    if (busy || !targetPath || !isLocalTarget() || lifetime.signal.aborted) return;
    busy = true;
    primaryBtn.setAttribute("aria-disabled", "true");
    menuBtn.setAttribute("aria-disabled", "true");
    onStatus?.(null);
    try {
      await openPathInLocalApp(mux, app.id, targetPath, lifetime.signal);
    } catch (error) {
      if (lifetime.signal.aborted) return;
      const uncertain = error instanceof MuxCallError && (
        error.kind === "outcome_unknown" ||
        (error.detail as { kind?: string } | null)?.kind === "reveal_unknown"
      );
      onStatus?.(t(uncertain ? "openIn.unknown" : "openIn.failed"));
    } finally {
      busy = false;
      primaryBtn.removeAttribute("aria-disabled");
      menuBtn.removeAttribute("aria-disabled");
    }
  };

  const openSelected = () => {
    const app = selectedApp();
    if (app) void launch(app);
  };
  primaryBtn.addEventListener("click", openSelected);

  menuBtn.addEventListener("click", ev => {
    ev.stopPropagation();
    menuOpen = !menuOpen;
    menu.hidden = !menuOpen;
    menuBtn.setAttribute("aria-expanded", String(menuOpen));
  });

  const onDocClick = (ev: MouseEvent) => {
    if (menuOpen && ev.target instanceof Node && !root.contains(ev.target)) {
      closeMenu();
    }
  };
  const onDocKeyDown = (ev: KeyboardEvent) => {
    if (menuOpen && ev.key === "Escape") {
      closeMenu();
      menuBtn.focus();
    }
  };
  doc.addEventListener("click", onDocClick);
  doc.addEventListener("keydown", onDocKeyDown);

  const refresh = () => {
    if (lifetime.signal.aborted) return;
    if (!isLocalTarget()) {
      root.hidden = true;
      closeMenu();
      return;
    }
    if (!queried) {
      queried = true;
      void fetchLocalApps(mux, lifetime.signal).then(loaded => {
        if (lifetime.signal.aborted) return;
        apps = loaded;
        renderState();
      });
    } else {
      renderState();
    }
  };

  refresh();

  return {
    element: root,
    openSelected,
    refresh,
    dispose() {
      lifetime.abort();
      signal?.removeEventListener("abort", onParentAbort);
      doc.removeEventListener("click", onDocClick);
      doc.removeEventListener("keydown", onDocKeyDown);
    },
  };
}
