import { createStore } from "../../kernel/store.ts";
import { icon } from "../../primitives/icon.ts";
import { t } from "../../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../../kernel/mux-client.ts";
import { DIRECTORY_PICKER_API_CONTRACT } from "../../kernel/wire-contracts.ts";
import { DIRECTORY_PICKER_API } from "../../models/session-store.ts";

export type LocalAppCategory = "system_default" | "file_manager" | "editor" | "terminal";

export interface LocalApp {
  id: string;
  label: string;
  category: LocalAppCategory;
  has_icon?: boolean;
}

export interface AppIconWire {
  content_type: "image/png" | "image/svg+xml";
  data_base64: string;
}

export const OPEN_TARGETS_API = `/api/v2/${DIRECTORY_PICKER_API_CONTRACT}/directory/open-targets/2/read`;
export const OPEN_IN_APP_CHOICE_KEY = "rsi.open-in-app.choice";

function isValidLocalApp(value: unknown): value is LocalApp {
  if (!value || typeof value !== "object") return false;
  const row = value as Partial<LocalApp>;
  return (
    typeof row.id === "string" && row.id.length > 0 &&
    typeof row.label === "string" && row.label.length > 0 &&
    (row.category === "system_default" || row.category === "file_manager" ||
      row.category === "editor" || row.category === "terminal")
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
function createAppCatalog(mux: MuxClient, storage?: Pick<Storage, "getItem" | "setItem"> | null) {
  const state = createStore({
    apps: [] as LocalApp[],
    fileApps: [] as LocalApp[],
    settingsDocument: false,
    choice: loadSavedAppChoice(storage),
    busy: false,
    iconRevision: 0,
  });
  let loading: Promise<void> | undefined;
  const iconUrls = new Map<string, string | null>();
  const iconFlights = new Set<string>();

  function load() {
    return loading ??= mux.call<unknown>(OPEN_TARGETS_API, null).then(reply => {
      if (!Array.isArray(reply)) return;
      const installed = reply.filter(isValidLocalApp);
      const apps = installed.filter(app => app.category !== "system_default");
      const fileApps = installed.filter(app => app.category === "system_default" || app.category === "editor");
      const reveal = installed.find(app => app.category === "file_manager");
      if (reveal) fileApps.push(reveal);
      state.setState(s => ({...s, apps, fileApps}));
    }, () => { loading = undefined; });
  }

  function iconUrl(app: LocalApp): string | null {
    if (!app.has_icon) return null;
    if (iconUrls.has(app.id)) return iconUrls.get(app.id) ?? null;
    if (!iconFlights.has(app.id)) {
      iconFlights.add(app.id);
      void mux.call<AppIconWire | null>(`${DIRECTORY_PICKER_API}/app-icon/1/read`, app.id).then(
        reply => {
          iconFlights.delete(app.id);
          const url = reply &&
              (reply.content_type === "image/png" || reply.content_type === "image/svg+xml") &&
              typeof reply.data_base64 === "string" && reply.data_base64.length > 0
            ? `data:${reply.content_type};base64,${reply.data_base64}`
            : null;
          iconUrls.set(app.id, url);
          if (url) state.setState(s => ({...s, iconRevision: s.iconRevision + 1}));
        },
        () => {
          iconFlights.delete(app.id);
          iconUrls.set(app.id, null);
        },
      );
    }
    return null;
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
    state, load, iconUrl, loadSettings,
    launch: (path: string, app?: LocalApp, remember?: boolean) => handoff(path, app, remember),
    openSettings: () => handoff(null),
  };
}

export type LocalLauncher = ReturnType<typeof createLocalLauncher>;

interface ButtonOptions {
  getTargetPath: () => string | null;
  onStatus?: (message: string | null) => void;
  fileName?: string | (() => string | undefined);
}

/** One menu and one catalog subscription per workbench, including virtualized files. */
function createAppControls(host: HTMLElement, launcher: ReturnType<typeof createAppCatalog>) {
  const doc = host.ownerDocument;
  const updates = new WeakMap<Element, () => void>();
  const menu = doc.createElement("div");
  menu.className = "rsi-open-in-menu";
  menu.setAttribute("role", "menu");
  let anchor: {toggle: HTMLButtonElement; path: string} | undefined;
  let disposed = false;

  function refresh(container: Element) {
    for (const control of container.getElementsByClassName("rsi-open-in-split")) {
      updates.get(control)?.();
    }
  }
  const unsubscribe = launcher.state.subscribe(() => {
    if (anchor && !host.contains(anchor.toggle)) closeMenu();
    refresh(host);
  });

  function outside(event: Event) {
    if (!menu.parentNode?.contains(event.target as Node)) closeMenu();
  }

  function closeMenu() {
    if (!anchor) return;
    anchor.toggle.setAttribute("aria-expanded", "false");
    anchor = undefined;
    doc.removeEventListener("pointerdown", outside);
    doc.removeEventListener("focusin", outside);
    menu.remove();
    menu.replaceChildren();
  }

  menu.addEventListener("keydown", event => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      const toggle = anchor?.toggle;
      closeMenu();
      toggle?.focus();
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

  function button({getTargetPath, onStatus, fileName}: ButtonOptions) {
    const root = doc.createElement("div");
    root.className = "rsi-open-in-split";
    root.dataset.testid = "open-in-app";
    root.dataset.openTarget = fileName ? "file" : "workspace";
    const primary = doc.createElement("button");
    primary.type = "button";
    primary.className = "rsi-btn rsi-open-in-primary";
    primary.dataset.action = "open-in-app";
    let primaryGlyphUrl: string | null = null;
    const caption = doc.createElement("span");
    primary.append(icon(doc, "open-external"), caption);
    const toggle = doc.createElement("button");
    toggle.type = "button";
    toggle.className = "rsi-btn rsi-open-in-caret";
    toggle.dataset.action = "open-in-app-menu";
    toggle.setAttribute("aria-haspopup", "menu");
    toggle.setAttribute("aria-expanded", "false");
    toggle.append(icon(doc, "chevron-down"));
    let chosen: LocalApp | undefined;

    function makeIconImg(url: string) {
      const img = doc.createElement("img");
      img.className = "rsi-open-in-icon";
      img.src = url;
      img.alt = "";
      img.setAttribute("aria-hidden", "true");
      return img;
    }

    function appsForTarget() {
      const state = launcher.state.getSnapshot();
      return fileName ? state.fileApps : state.apps;
    }

    const isReveal = (app: LocalApp) => !!fileName && app.category === "file_manager";
    const labelFor = (app: LocalApp) => isReveal(app) ? t("openIn.reveal") :
      app.category === "system_default" ? t("openIn.defaultApp") : app.label;

    function target() {
      return !disposed && host.contains(root) && updates.has(root) ? getTargetPath() : null;
    }

    async function launch(app: LocalApp | undefined, remember: boolean) {
      const path = target();
      if (!app || !path || launcher.state.getSnapshot().busy) return;
      onStatus?.(null);
      const notice = await launcher.launch(path, app, remember && !isReveal(app));
      if (notice && path === target()) onStatus?.(t(notice));
    }

    function renderMenuItems(path: string, apps: LocalApp[], focusLast?: boolean) {
      const active = doc.activeElement as HTMLElement | null;
      const focusedAppId = focusLast === undefined && active && menu.contains(active)
        ? active.dataset.openAppId
        : undefined;
      const items = apps.map(app => {
        const item = doc.createElement("button");
        item.type = "button";
        item.tabIndex = -1;
        item.className = app === chosen ? "rsi-btn-ghost is-active" : "rsi-btn-ghost";
        item.setAttribute("role", isReveal(app) ? "menuitem" : "menuitemradio");
        if (!isReveal(app)) item.setAttribute("aria-checked", String(app === chosen));
        item.dataset.openAppId = app.id;
        const url = launcher.iconUrl(app);
        if (url) item.append(makeIconImg(url));
        const span = doc.createElement("span");
        span.textContent = labelFor(app);
        item.append(span);
        if (app === chosen && !isReveal(app)) {
          const badge = doc.createElement("small");
          badge.textContent = t("openIn.default");
          item.append(badge);
        }
        item.addEventListener("click", () => {
          if (item.parentNode !== menu || target() !== path) return;
          closeMenu();
          toggle.focus();
          void launch(app, true);
        });
        return item;
      });
      menu.replaceChildren(...items);
      if (focusLast !== undefined) {
        items.at(focusLast ? -1 : 0)?.focus();
      } else if (focusedAppId !== undefined) {
        (items.find(el => el.dataset.openAppId === focusedAppId) ?? items[0])?.focus();
      }
    }

    function showMenu(last = false) {
      const {busy} = launcher.state.getSnapshot();
      const path = target();
      if (!path || busy || !toggle.parentNode || anchor?.toggle === toggle) return;
      const apps = appsForTarget();
      closeMenu();
      anchor = {toggle, path};
      menu.setAttribute("aria-label", toggle.title);
      root.append(menu);
      renderMenuItems(path, apps, last);
      const bounds = root.getBoundingClientRect();
      menu.dataset.above = String(bounds.top > (doc.defaultView?.innerHeight ?? 0) - bounds.bottom);
      toggle.setAttribute("aria-expanded", "true");
      doc.addEventListener("pointerdown", outside);
      doc.addEventListener("focusin", outside);
    }

    const openSelected = () => void launch(chosen, false);
    primary.addEventListener("click", openSelected);
    toggle.addEventListener("click", () => anchor?.toggle === toggle ? closeMenu() : showMenu());
    toggle.addEventListener("keydown", event => {
      if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
      event.preventDefault();
      showMenu(event.key === "ArrowUp");
    });

    function update() {
      const path = getTargetPath();
      if (path) void launcher.load();
      const {choice, busy} = launcher.state.getSnapshot();
      const apps = appsForTarget();
      chosen = apps.find(app => app.id === choice && !isReveal(app)) ?? apps[0];
      if (anchor?.toggle === toggle && (busy || apps.length < 2 || anchor.path !== path || !host.contains(root))) closeMenu();
      root.hidden = !path || !chosen;
      if (!path || !chosen) {
        if (primary.parentNode) root.replaceChildren();
        return;
      }
      if (!primary.parentNode) root.append(primary);
      const nextUrl = launcher.iconUrl(chosen);
      if (nextUrl !== primaryGlyphUrl) {
        const replacement: Element = nextUrl ? makeIconImg(nextUrl) : icon(doc, "open-external");
        primary.replaceChildren(replacement, caption);
        primaryGlyphUrl = nextUrl;
      }
      const label = isReveal(chosen) ? labelFor(chosen) : t("openIn.prefix") + " " + labelFor(chosen);
      const name = typeof fileName === "function" ? fileName() : fileName;
      const suffix = name ? " · " + name : "";
      if (caption.textContent !== label) caption.textContent = label;
      primary.setAttribute("aria-label", label + suffix);
      primary.title = label + "\n" + path;
      toggle.title = t("openIn.choose") + suffix;
      toggle.setAttribute("aria-label", toggle.title);
      if (apps.length > 1) {
        if (!toggle.parentNode) root.append(toggle);
      } else if (toggle.parentNode) toggle.remove();
      for (const control of [primary, toggle]) {
        if (busy) control.setAttribute("aria-disabled", "true");
        else control.removeAttribute("aria-disabled");
      }
    }

    updates.set(root, update);
    update();
    return {
      element: root, openSelected, refresh: update,
      dispose() {
        if (anchor?.toggle === toggle) closeMenu();
        updates.delete(root);
      },
    };
  }

  return {button, refresh, dispose() { disposed = true; closeMenu(); unsubscribe(); }};
}

export function createLocalLauncher(host: HTMLElement, mux: MuxClient, storage?: Pick<Storage, "getItem" | "setItem"> | null) {
  const catalog = createAppCatalog(mux, storage);
  return {...catalog, ...createAppControls(host, catalog)};
}
