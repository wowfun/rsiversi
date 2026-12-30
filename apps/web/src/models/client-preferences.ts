import { SIDEBAR_DEFAULT, SIDEBAR_MIN, SIDEBAR_MAX } from "../kernel/dockkit.ts";
import { t, type LocaleCode } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { createStore } from "../kernel/store.ts";
import { defaultAppearance, fontSizeRoles, type Appearance } from "../kernel/theme.ts";
import { changeSettings, SETTINGS_API, type SettingsVersionWire } from "./setup-store.ts";

export type ComposerKeys = {submit_key: "enter" | "mod_enter"; busy_submit: "queue" | "steer"};
export type Delivery = "next_turn" | "steer";
export const TRANSCRIPT_VIEWS = [
  ["compact", "settings.transcript.compact"],
  ["standard", "settings.transcript.standard"],
  ["detailed", "settings.transcript.detailed"],
  ["verbose", "settings.transcript.verbose"],
] as const;
export type TranscriptViewMode = typeof TRANSCRIPT_VIEWS[number][0];
export type CollapseTiming = "completion" | "next-input";
export type FoldedReplies = "all" | "final";
export type PerformanceUsageMode = "compact" | "detailed";
export interface DisplayPreferences {
  transcript_view: TranscriptViewMode;
  collapse_timing: CollapseTiming;
  folded_replies: FoldedReplies;
  performance_usage: PerformanceUsageMode;
}
type Sections = {web: ComposerKeys; appearance: Appearance};
interface ClientOptions {
  desktop_tray: boolean;
  coding_tools: boolean;
  action_cards_enabled: boolean;
  connectors_enabled: boolean;
  custom_plugin_indexes: boolean;
  link_opening: "sidebar" | "new-tab";
}
export const clientDefaults: Readonly<ClientOptions> = {
  desktop_tray:false, coding_tools:true, action_cards_enabled:true, link_opening:"sidebar",
  connectors_enabled:false, custom_plugin_indexes:false,
};
type Values = Sections & Partial<ClientOptions> & {chat_enabled?:boolean; locale?: LocaleCode | null; display?: Partial<DisplayPreferences>};
type Profile = Values & {version: SettingsVersionWire | null};
export type ClientPreferenceSnapshot = SettingsVersionWire & {value: Values};
const defaults: ComposerKeys = {submit_key: "enter", busy_submit: "queue"};
const isDesktopCarrier = typeof globalThis !== "undefined" && typeof (globalThis as {__RSI_DESKTOP_INVOKE__?: unknown}).__RSI_DESKTOP_INVOKE__ === "function";
export const defaultDisplayPreferences: DisplayPreferences = {
  transcript_view: isDesktopCarrier ? "standard" : "detailed",
  collapse_timing: "completion",
  folded_replies: "all",
  performance_usage: "detailed",
};
const namespace = "rsi.client";
const sidebarKey = "rsi.sidebar.width";
const workspaceViewKey = "rsi.workspace.view";

export type WorkspaceGroupBy = "workspace" | "workspace-tree" | "flat";
export type WorkspaceOrderBy = "updated" | "manual";
export type WorkspaceArchivedFilter = "default" | "show" | "only";
export interface WorkspaceViewOptions {
  groupBy: WorkspaceGroupBy;
  orderBy: WorkspaceOrderBy;
  archivedFilter: WorkspaceArchivedFilter;
}

const defaultWorkspaceView: Readonly<WorkspaceViewOptions> = {
  groupBy: "workspace",
  orderBy: "updated",
  archivedFilter: "default",
};

export function readWorkspaceViewOptions(doc?: Document): WorkspaceViewOptions {
  try {
    const storage = doc?.defaultView?.localStorage ?? globalThis.localStorage;
    const raw = storage?.getItem(workspaceViewKey);
    if (!raw || raw.length > 128) return { ...defaultWorkspaceView };
    const {groupBy, orderBy, archivedFilter} = JSON.parse(raw) as Partial<WorkspaceViewOptions>;
    return {
      groupBy: groupBy === "flat" || groupBy === "workspace-tree" ? groupBy : defaultWorkspaceView.groupBy,
      orderBy: orderBy === "manual" ? orderBy : defaultWorkspaceView.orderBy,
      archivedFilter: archivedFilter === "show" || archivedFilter === "only" ? archivedFilter : defaultWorkspaceView.archivedFilter,
    };
  } catch {
    return { ...defaultWorkspaceView };
  }
}

export function saveWorkspaceViewOptions(doc: Document | undefined, opts: WorkspaceViewOptions): void {
  try {
    const storage = doc?.defaultView?.localStorage ?? globalThis.localStorage;
    if (!storage) return;
    if (
      opts.groupBy === defaultWorkspaceView.groupBy &&
      opts.orderBy === defaultWorkspaceView.orderBy &&
      opts.archivedFilter === defaultWorkspaceView.archivedFilter
    ) {
      storage.removeItem(workspaceViewKey);
    } else {
      storage.setItem(workspaceViewKey, JSON.stringify(opts));
    }
  } catch {}
}

export function readSidebarWidth(): number {
  try {
    const width = Number(globalThis.localStorage?.getItem(sidebarKey));
    if (Number.isInteger(width) && width >= SIDEBAR_MIN && width <= SIDEBAR_MAX) return width;
  } catch {}
  return SIDEBAR_DEFAULT;
}

export function saveSidebarWidth(width: number): void {
  try {
    if (width === SIDEBAR_DEFAULT) globalThis.localStorage?.removeItem(sidebarKey);
    else globalThis.localStorage?.setItem(sidebarKey, String(width));
  } catch {}
}

export function submitDelivery(web: ComposerKeys, busy: boolean, alternate: boolean): Delivery {
  if (!busy) return "next_turn";
  return (web.busy_submit === "steer") !== alternate ? "steer" : "next_turn";
}

export function clientPreferences(mux: MuxClient, report: (error: string) => void, boot?: ClientPreferenceSnapshot) {
  const initial: Profile = {web: defaults, appearance:defaultAppearance, locale:null, version:null};
  let accepted = initial;
  type DisplayKey = keyof DisplayPreferences;
  type Choices = {theme: Pick<Appearance, "theme">; locale: {locale: LocaleCode}} &
    Record<DisplayKey, Partial<DisplayPreferences>>;
  let pending: Partial<Choices> = {};
  const store = createStore(initial);
  const displayStore = createStore(defaultDisplayPreferences);
  let stop: (() => void) | undefined;
  let lastSave: Promise<void> = Promise.resolve();
  let chatUsed = false;
  function publishDisplay() {
    const current = displayStore.getSnapshot();
    const view = accepted.display;
    const transcript_view = pending.transcript_view?.transcript_view ?? view?.transcript_view ?? defaultDisplayPreferences.transcript_view;
    const collapse_timing = pending.collapse_timing?.collapse_timing ?? view?.collapse_timing ?? defaultDisplayPreferences.collapse_timing;
    const folded_replies = pending.folded_replies?.folded_replies ?? view?.folded_replies ?? defaultDisplayPreferences.folded_replies;
    const performance_usage = pending.performance_usage?.performance_usage ?? view?.performance_usage ?? defaultDisplayPreferences.performance_usage;
    if (current.transcript_view !== transcript_view || current.collapse_timing !== collapse_timing ||
        current.folded_replies !== folded_replies || current.performance_usage !== performance_usage) {
      displayStore.setState({transcript_view, collapse_timing, folded_replies, performance_usage});
    }
  }
  function publish() {
    publishDisplay();
    const locale = pending.locale?.locale ?? accepted.locale;
    const appearance = pending.theme && pending.theme.theme !== accepted.appearance.theme
      ? {...accepted.appearance, ...pending.theme} : accepted.appearance;
    store.setState(locale === accepted.locale && appearance === accepted.appearance
      ? accepted : {...accepted, locale, appearance});
  }
  function adopt(snapshot: ClientPreferenceSnapshot) {
    const web = snapshot?.value?.web;
    const display = snapshot?.value?.display;
    if (typeof snapshot?.scope_id !== "string" || !Number.isSafeInteger(snapshot.revision) ||
        (display !== undefined && (!display || typeof display !== "object" || Array.isArray(display) ||
          (display.transcript_view !== undefined && !TRANSCRIPT_VIEWS.some(([id]) => id === display.transcript_view)) ||
          (display.collapse_timing !== undefined && !["completion","next-input"].includes(display.collapse_timing)) ||
          (display.folded_replies !== undefined && !["all","final"].includes(display.folded_replies)) ||
          (display.performance_usage !== undefined && !["compact","detailed"].includes(display.performance_usage)))) ||
        (web?.submit_key !== "enter" && web?.submit_key !== "mod_enter") ||
        (web.busy_submit !== "queue" && web.busy_submit !== "steer")) {
      report(t("settings.composerInvalid"));
      return;
    }
    const previous = accepted.version;
    if (previous?.scope_id === snapshot.scope_id && previous.revision >= snapshot.revision) return;
    if (previous && previous.scope_id !== snapshot.scope_id) pending = {};
    accepted = {...snapshot.value, appearance:snapshot.value.appearance ?? defaultAppearance, locale:snapshot.value.locale ?? null,
      version: {scope_id: snapshot.scope_id, revision: snapshot.revision}};
    publish();
    if (!previous && chatUsed) rememberChat();
  }
  function disconnect() {
    chatUsed = false;
    stop?.();
    stop = undefined;
    if (accepted.version) {
      pending = {};
      accepted = {...accepted, version:null};
      publish();
    }
  }
  function connect() {
    if (stop) disconnect();
    stop = mux.subscribe<ClientPreferenceSnapshot>(`/api/v2/${SETTINGS_API}/settings/observe/1/stream`, {namespace}, {
      onItem: adopt,
      onError(error) {
        const code = error.kind === "domain" && (error.detail as {code?: string} | null)?.code;
        if (code === "stale_registration" && accepted.version && mux.connected) {
          connect();
          return;
        }
        disconnect();
        if (code === "unknown_namespace") {
          accepted = initial;
          publish();
        } else if (error.kind !== "disconnected") report(error.message);
      },
      onEnd() { disconnect(); report(t("settings.composerEnded")); },
    });
  }
  function preview<K extends keyof Choices>(
    key: K, choice: Choices[K], section: keyof Sections | "display" | undefined,
    matches: (profile: Values) => boolean,
  ) {
    if (!accepted.version) return lastSave;
    pending[key] = choice;
    const saved = edit(section, current => pending[key] === choice && !matches(current) ? choice : undefined);
    const render = section === "display" ? publishDisplay : publish;
    render();
    return saved.then(() => {
      if (pending[key] !== choice) return;
      delete pending[key];
      if (!matches(accepted)) render();
    });
  }
  function setDisplay<K extends DisplayKey>(key: K, value: DisplayPreferences[K]) {
    if (displayStore.getSnapshot()[key] === value) return lastSave;
    return preview(key, {[key]:value}, "display",
      current => (current.display?.[key] ?? defaultDisplayPreferences[key]) === value);
  }
  function setTheme(theme: Appearance["theme"]) {
    if (store.getSnapshot().appearance.theme === theme) return lastSave;
    return preview("theme", {theme}, "appearance", current => current.appearance.theme === theme);
  }
  function save<S extends keyof Sections, K extends Exclude<keyof Sections[S], "theme">>(section: S, key: K, value: Sections[S][K]) {
    return edit(section, current => current[section][key] === value ? undefined : {[key]:value});
  }
  function setOption<K extends keyof ClientOptions>(key: K, value: ClientOptions[K]) {
    return edit(undefined, current => {
      if (value === clientDefaults[key]) return current[key] === undefined ? undefined : key;
      return current[key] === value ? undefined : {[key]:value};
    });
  }
  function setChatEnabled(enabled: boolean) {
    return edit(undefined, ({chat_enabled}) => chat_enabled === enabled ? undefined : {chat_enabled:enabled});
  }
  function rememberChat() {
    if (accepted.chat_enabled !== undefined) return;
    if (!accepted.version) {
      chatUsed = true;
      return;
    }
    chatUsed = false;
    void edit(undefined, ({chat_enabled}) => chat_enabled === undefined ? {chat_enabled:true} : undefined);
  }
  function saveLocale(locale: LocaleCode) {
    if (store.getSnapshot().locale === locale) return lastSave;
    return preview("locale", {locale}, undefined, current => current.locale === locale);
  }
  function adjustFontSizes(delta: 1 | 0 | -1, role?: (typeof fontSizeRoles)[number]["field"]) {
    return edit("appearance", ({appearance}) => {
      let fields: Record<string,number> | undefined;
      for (const {field,min,max,initial} of fontSizeRoles) {
        if (role && field !== role) continue;
        const value = delta === 0 ? initial : Math.max(min, Math.min(max, appearance[field] + delta));
        if (value !== appearance[field]) (fields ??= {})[field] = value;
      }
      return fields;
    });
  }
  function edit(section: keyof Sections | "display" | undefined, changes: (current: Values) => Record<string,unknown> | keyof ClientOptions | undefined) {
    const scope = accepted.version?.scope_id;
    return lastSave = lastSave.then(async () => {
      const {version} = accepted;
      if (!version || version.scope_id !== scope) return;
      const fields = changes(accepted);
      if (!fields) return;
      try {
        const snapshot = await changeSettings<Values>(mux, namespace, version,
          typeof fields === "string" ? {fields:[fields]} : {parent:section, fields});
        if (accepted.version?.scope_id === version.scope_id) adopt(snapshot);
      } catch (error) {
        report(error instanceof Error ? error.message : String(error));
        if (error instanceof MuxCallError && error.kind === "outcome_unknown" && mux.connected) connect();
      }
    });
  }
  if (boot) adopt(boot);
  return {store, displayStore, connect, disconnect, setTheme, save, saveLocale, setOption, setChatEnabled, rememberChat, setDisplay, adjustFontSizes};
}
