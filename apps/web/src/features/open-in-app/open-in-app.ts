import { createStore } from "../../kernel/store.ts";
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

function isValidLocalApp(value: unknown): value is LocalApp {
  if (!value || typeof value !== "object") return false;
  const row = value as Partial<LocalApp>;
  return (
    typeof row.id === "string" && row.id.length > 0 &&
    typeof row.label === "string" && row.label.length > 0 &&
    (row.category === "file_manager" || row.category === "editor" || row.category === "terminal")
  );
}

function loadSavedAppChoice(storage?: Pick<Storage, "getItem"> | null): string | null {
  try {
    const store = storage === undefined ? globalThis.localStorage : storage;
    const raw = store?.getItem(OPEN_IN_APP_CHOICE_KEY);
    return typeof raw === "string" && raw.length > 0 ? raw : null;
  } catch {
    return null;
  }
}

function saveAppChoice(appId: string, storage?: Pick<Storage, "setItem"> | null): void {
  try {
    const store = storage === undefined ? globalThis.localStorage : storage;
    store?.setItem(OPEN_IN_APP_CHOICE_KEY, appId);
  } catch {
    // Storage may be unavailable in private browsing or sandboxed contexts.
  }
}

/** One catalog and one in-flight Host handoff for every entry point in a workbench. */
export function createLocalLauncher(mux: MuxClient, storage?: Pick<Storage, "getItem" | "setItem"> | null) {
  const state = createStore({apps: [] as LocalApp[], settingsDocument: false, choice: loadSavedAppChoice(storage), busy: false});
  let loading: Promise<void> | undefined;

  function load() {
    loading ??= mux.call<unknown>(`${DIRECTORY_PICKER_API}/apps/1/read`, null).then(
      reply => {
        if (Array.isArray(reply)) state.setState(s => ({...s, apps: reply.filter(isValidLocalApp)}));
      },
      () => { loading = undefined; },
    );
    return loading;
  }

  let checking: Promise<void> | undefined;
  function loadSettings() {
    checking ??= mux.call<boolean>(`${DIRECTORY_PICKER_API}/settings-document/1/read`, null).then(
      ready => {
        if (ready === true) state.setState(s => ({...s, settingsDocument: true}));
      },
      () => { checking = undefined; },
    );
    return checking;
  }

  async function handoff(path: string | null, app?: LocalApp, remember = false) {
    const snapshot = state.getSnapshot();
    if (snapshot.busy || (path === null && !snapshot.settingsDocument)) return;
    state.setState({...snapshot, busy: true});
    let choice = snapshot.choice;
    try {
      if (path === null) {
        await mux.call(`${DIRECTORY_PICKER_API}/open-settings/1/mutation`, null);
      } else if (app) {
        await mux.call(`${DIRECTORY_PICKER_API}/open-app/1/mutation`, {app_id: app.id, path});
        if (remember && choice !== app.id) {
          choice = app.id;
          saveAppChoice(choice, storage);
        }
      } else {
        await mux.call(`${DIRECTORY_PICKER_API}/reveal/1/mutation`, path);
      }
      return null;
    } catch (error) {
      const uncertain = error instanceof MuxCallError && (
        error.kind === "outcome_unknown" ||
        (error.detail as {kind?: string} | null)?.kind === "reveal_unknown"
      );
      if (path === null) return uncertain ? "openIn.unknown" : "settings.documentFailed";
      if (app) return uncertain ? "openIn.unknown" : "openIn.failed";
      return uncertain ? "files.revealUnknown" : "files.revealFailed";
    } finally {
      state.setState(s => ({...s, busy: false, choice}));
    }
  }

  return {
    state, load, loadSettings,
    launch: (path: string, app?: LocalApp, remember?: boolean) => handoff(path, app, remember),
    openSettings: () => handoff(null),
  };
}

export type LocalLauncher = ReturnType<typeof createLocalLauncher>;

interface OpenInAppMountOptions {
  doc: Document;
  launcher: LocalLauncher;
  getTargetPath: () => string | null;
  onStatus?: (message: string | null) => void;
}

export function mountOpenInAppButton({doc, launcher, getTargetPath, onStatus}: OpenInAppMountOptions) {
  const root = doc.createElement("div");
  root.className = "rsi-open-in-split";
  root.dataset.testid = "open-in-app";
  const primary = doc.createElement("button");
  primary.type = "button";
  primary.className = "rsi-btn rsi-open-in-primary";
  primary.dataset.action = "open-in-app";
  const caption = doc.createElement("span");
  primary.append(icon(doc, "open-external"), caption);
  const toggle = doc.createElement("button");
  toggle.type = "button";
  toggle.className = "rsi-btn rsi-open-in-caret";
  toggle.dataset.action = "open-in-app-menu";
  toggle.setAttribute("aria-haspopup", "menu");
  toggle.setAttribute("aria-expanded", "false");
  toggle.setAttribute("aria-label", t("openIn.choose"));
  toggle.append(icon(doc, "chevron-down"));
  const menu = doc.createElement("div");
  menu.className = "rsi-open-in-menu";
  menu.setAttribute("role", "menu");
  menu.setAttribute("aria-label", t("openIn.choose"));
  menu.hidden = true;
  let disposed = false;
  let chosen: LocalApp | undefined;

  function outside(event: Event) {
    if (!root.contains(event.target as Node)) closeMenu();
  }

  function closeMenu() {
    if (menu.hidden) return;
    menu.hidden = true;
    toggle.setAttribute("aria-expanded", "false");
    doc.removeEventListener("pointerdown", outside);
    doc.removeEventListener("focusin", outside);
    menu.replaceChildren();
  }

  async function launch(app: LocalApp | undefined, remember: boolean) {
    const path = getTargetPath();
    if (!app || !path || disposed || launcher.state.getSnapshot().busy) return;
    onStatus?.(null);
    const notice = await launcher.launch(path, app, remember);
    if (!disposed && notice && path === getTargetPath()) onStatus?.(t(notice));
  }

  function showMenu(last = false) {
    const {apps, busy} = launcher.state.getSnapshot();
    if (busy || !menu.hidden) return;
    const items = apps.map(app => {
      const item = doc.createElement("button");
      item.type = "button";
      item.tabIndex = -1;
      item.className = app === chosen ? "rsi-btn-ghost is-active" : "rsi-btn-ghost";
      item.setAttribute("role", "menuitemradio");
      item.setAttribute("aria-checked", String(app === chosen));
      item.dataset.openAppId = app.id;
      item.textContent = app.label;
      item.addEventListener("click", () => {
        closeMenu();
        toggle.focus();
        void launch(app, true);
      });
      return item;
    });
    menu.replaceChildren(...items);
    menu.hidden = false;
    toggle.setAttribute("aria-expanded", "true");
    doc.addEventListener("pointerdown", outside);
    doc.addEventListener("focusin", outside);
    items.at(last ? -1 : 0)?.focus();
  }

  const openSelected = () => void launch(chosen, false);
  primary.addEventListener("click", openSelected);
  toggle.addEventListener("click", () => menu.hidden ? showMenu() : closeMenu());
  toggle.addEventListener("keydown", event => {
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    event.preventDefault();
    showMenu(event.key === "ArrowUp");
  });
  menu.addEventListener("keydown", event => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      closeMenu();
      toggle.focus();
      return;
    }
    const index = Array.prototype.indexOf.call(menu.children, event.target);
    const count = menu.childElementCount;
    let next: number;
    switch (event.key) {
      case "Home": next = 0; break;
      case "End": next = count - 1; break;
      case "ArrowDown": next = (index + 1) % count; break;
      case "ArrowUp": next = (index + count - 1) % count; break;
      default: return;
    }
    event.preventDefault();
    (menu.children[next] as HTMLElement).focus();
  });

  function refresh() {
    const path = getTargetPath();
    if (path) void launcher.load();
    const {apps, choice, busy} = launcher.state.getSnapshot();
    chosen = apps.find(app => app.id === choice) ?? apps[0];
    root.hidden = !path || !chosen;
    if (root.hidden || busy) closeMenu();
    if (!path || !chosen) {
      if (primary.parentNode) root.replaceChildren();
      return;
    }
    if (!primary.parentNode) root.append(primary, toggle, menu);
    const label = `${t("openIn.prefix")} ${chosen.label}`;
    if (caption.textContent !== label) {
      caption.textContent = label;
      primary.setAttribute("aria-label", label);
    }
    primary.title = label + "\n" + path;
    toggle.hidden = apps.length <= 1;
    for (const button of [primary, toggle]) {
      if (busy) button.setAttribute("aria-disabled", "true");
      else button.removeAttribute("aria-disabled");
    }
  }

  const unsubscribe = launcher.state.subscribe(refresh);
  refresh();
  return {
    element: root, openSelected, refresh,
    dispose() {
      disposed = true;
      closeMenu();
      unsubscribe();
    },
  };
}
