import { SIDEBAR_DEFAULT, SIDEBAR_MIN, SIDEBAR_MAX } from "../kernel/dockkit.ts";
import { t, type LocaleCode } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { createStore } from "../kernel/store.ts";
import { defaultAppearance, fontSizeRoles, type Appearance } from "../kernel/theme.ts";
import { SETTINGS_API, type SettingsVersionWire } from "./setup-store.ts";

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
  link_opening: "sidebar" | "new-tab";
}
export const clientDefaults: Readonly<ClientOptions> = {
  desktop_tray:false, coding_tools:true, action_cards_enabled:true, link_opening:"sidebar",
};
type Values = Sections & Partial<ClientOptions> & {locale?: LocaleCode | null};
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
const displayKeys = {
  transcript_view: "rsi.transcript.view",
  collapse_timing: "rsi.transcript.timing",
  folded_replies: "rsi.transcript.replies",
  performance_usage: "rsi.transcript.usage",
};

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
    if (!raw) return { ...defaultWorkspaceView };
    const parsed = JSON.parse(raw) as Partial<WorkspaceViewOptions>;
    const groupBy: WorkspaceGroupBy =
      parsed.groupBy === "flat" || parsed.groupBy === "workspace-tree" || parsed.groupBy === "workspace"
        ? parsed.groupBy
        : "workspace";
    const orderBy: WorkspaceOrderBy = parsed.orderBy === "manual" ? "manual" : "updated";
    const archivedFilter: WorkspaceArchivedFilter =
      parsed.archivedFilter === "show" || parsed.archivedFilter === "only" ? parsed.archivedFilter : "default";
    return { groupBy, orderBy, archivedFilter };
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
      if (storage.getItem(workspaceViewKey) !== null) storage.removeItem(workspaceViewKey);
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

function loadTranscriptDisplay(): DisplayPreferences {
  const display = { ...defaultDisplayPreferences };
  try {
    const storage = globalThis.localStorage;
    if (!storage) return display;
    const view = storage.getItem(displayKeys.transcript_view);
    const timing = storage.getItem(displayKeys.collapse_timing);
    const replies = storage.getItem(displayKeys.folded_replies);
    const usage = storage.getItem(displayKeys.performance_usage);
    display.transcript_view = TRANSCRIPT_VIEWS.find(([id]) => id === view)?.[0] ?? display.transcript_view;
    if (timing === "completion" || timing === "next-input") display.collapse_timing = timing;
    if (replies === "all" || replies === "final") display.folded_replies = replies;
    if (usage === "compact" || usage === "detailed") display.performance_usage = usage;
  } catch {
    // An origin can disallow local storage.
  }
  return display;
}

export function submitDelivery(web: ComposerKeys, busy: boolean, alternate: boolean): Delivery {
  if (!busy) return "next_turn";
  return (web.busy_submit === "steer") !== alternate ? "steer" : "next_turn";
}

export function clientPreferences(mux: MuxClient, report: (error: string) => void, boot?: ClientPreferenceSnapshot) {
  const initial: Profile = {web: defaults, appearance:defaultAppearance, locale:null, version:null};
  let accepted = initial;
  type Choices = {theme: Pick<Appearance, "theme">; locale: {locale: LocaleCode}};
  let pending: Partial<Choices> = {};
  const store = createStore(initial);
  const displayStore = createStore(loadTranscriptDisplay());
  let stop: (() => void) | undefined;
  let lastSave: Promise<void> = Promise.resolve();
  function publish() {
    const locale = pending.locale?.locale ?? accepted.locale;
    const appearance = pending.theme && pending.theme.theme !== accepted.appearance.theme
      ? {...accepted.appearance, ...pending.theme} : accepted.appearance;
    store.setState(locale === accepted.locale && appearance === accepted.appearance
      ? accepted : {...accepted, locale, appearance});
  }
  function adopt(snapshot: ClientPreferenceSnapshot) {
    const web = snapshot?.value?.web;
    if (typeof snapshot?.scope_id !== "string" || !Number.isSafeInteger(snapshot.revision) ||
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
  }
  function setDisplay<K extends keyof DisplayPreferences>(key: K, value: DisplayPreferences[K]) {
    const current = displayStore.getSnapshot();
    if (current[key] === value) return;
    displayStore.setState({ ...current, [key]: value });
    queueMicrotask(() => {
      if (displayStore.getSnapshot()[key] !== value) return;
      try {
        if (value === defaultDisplayPreferences[key]) globalThis.localStorage?.removeItem(displayKeys[key]);
        else globalThis.localStorage?.setItem(displayKeys[key], value);
      } catch {
        // Keep the choice in memory if storage is unavailable.
      }
    });
  }
  function disconnect() {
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
  function preview<K extends keyof Choices>(key: K, choice: Choices[K]) {
    const matches = (profile: Values) => "theme" in choice
      ? profile.appearance.theme === choice.theme : profile.locale === choice.locale;
    if (!accepted.version || matches(store.getSnapshot())) return lastSave;
    pending[key] = choice;
    const saved = edit(key === "theme" ? "appearance" : undefined, current =>
      pending[key] === choice && !matches(current) ? choice : undefined);
    publish();
    return saved.then(() => {
      if (pending[key] !== choice) return;
      delete pending[key];
      if (!matches(accepted)) publish();
    });
  }
  function setTheme(theme: Appearance["theme"]) {
    return preview("theme", {theme});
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
  function saveLocale(locale: LocaleCode) {
    return preview("locale", {locale});
  }
  function adjustFontSizes(delta: 1 | 0 | -1) {
    return edit("appearance", ({appearance}) => {
      let fields: Record<string,number> | undefined;
      for (const {field,min,max,initial} of fontSizeRoles) {
        const value = delta === 0 ? initial : Math.max(min, Math.min(max, appearance[field] + delta));
        if (value !== appearance[field]) (fields ??= {})[field] = value;
      }
      return fields;
    });
  }
  function edit(section: keyof Sections | undefined, changes: (current: Values) => Record<string,unknown> | keyof ClientOptions | undefined) {
    const scope = accepted.version?.scope_id;
    return lastSave = lastSave.then(async () => {
      const {version} = accepted;
      if (!version || version.scope_id !== scope) return;
      const fields = changes(accepted);
      if (!fields) return;
      try {
        const operation = typeof fields === "string" ? "reset_field/1" : "set_fields/2";
        const request = typeof fields === "string" ? {field:fields} : {parent:section, fields};
        const snapshot = await mux.call<ClientPreferenceSnapshot>(`/api/v2/${SETTINGS_API}/settings/${operation}/mutation`, {
          namespace, expected:version, ...request,
        });
        if (accepted.version?.scope_id === version.scope_id && snapshot.scope_id === version.scope_id) adopt(snapshot);
      } catch (error) {
        report(error instanceof Error ? error.message : String(error));
        if (error instanceof MuxCallError && error.kind === "outcome_unknown" && mux.connected) connect();
      }
    });
  }
  if (boot) adopt(boot);
  return {store, displayStore, connect, disconnect, setTheme, save, saveLocale, setOption, setDisplay, adjustFontSizes};
}
