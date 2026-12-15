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
type Values = Sections & {locale?: LocaleCode | null};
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
export const TRANSCRIPT_VIEW_STORAGE_KEY = "rsi.transcript.view";

function loadSavedTranscriptDisplay(): Partial<DisplayPreferences> {
  try {
    if (typeof globalThis.localStorage === "undefined") return {};
    const raw = globalThis.localStorage.getItem(TRANSCRIPT_VIEW_STORAGE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as { view?: unknown; timing?: unknown; replies?: unknown; usage?: unknown };
    const out: Partial<DisplayPreferences> = {};
    if (
      parsed.view === "compact"
      || parsed.view === "standard"
      || parsed.view === "detailed"
      || parsed.view === "verbose"
    ) {
      out.transcript_view = parsed.view;
    }
    if (parsed.timing === "completion" || parsed.timing === "next-input") {
      out.collapse_timing = parsed.timing;
    }
    if (parsed.replies === "all" || parsed.replies === "final") {
      out.folded_replies = parsed.replies;
    }
    if (parsed.usage === "compact" || parsed.usage === "detailed") {
      out.performance_usage = parsed.usage;
    }
    return out;
  } catch {
    return {};
  }
}

function persistTranscriptDisplay(next: DisplayPreferences): void {
  try {
    if (typeof globalThis.localStorage === "undefined") return;
    const defaults = defaultDisplayPreferences;
    const overrides = {
      view: next.transcript_view === defaults.transcript_view ? undefined : next.transcript_view,
      timing: next.collapse_timing === defaults.collapse_timing ? undefined : next.collapse_timing,
      replies: next.folded_replies === defaults.folded_replies ? undefined : next.folded_replies,
      usage: next.performance_usage === defaults.performance_usage ? undefined : next.performance_usage,
    };
    if (overrides.view || overrides.timing || overrides.replies || overrides.usage) {
      globalThis.localStorage.setItem(TRANSCRIPT_VIEW_STORAGE_KEY, JSON.stringify(overrides));
    } else {
      globalThis.localStorage.removeItem(TRANSCRIPT_VIEW_STORAGE_KEY);
    }
  } catch {
    // Ignore storage quota or private-mode restrictions.
  }
}

let pendingDisplayToPersist: DisplayPreferences | undefined;
let displayPersistTimer: number | undefined;
let displayFlushBound = false;

function flushPendingTranscriptDisplay(): void {
  if (displayPersistTimer !== undefined && typeof window !== "undefined") {
    window.clearTimeout(displayPersistTimer);
    displayPersistTimer = undefined;
  }
  const next = pendingDisplayToPersist;
  if (!next) return;
  pendingDisplayToPersist = undefined;
  persistTranscriptDisplay(next);
}

function schedulePersistTranscriptDisplay(next: DisplayPreferences): void {
  const isBrowser = typeof window !== "undefined"
    && typeof window.addEventListener === "function"
    && typeof window.requestAnimationFrame === "function";
  if (!isBrowser) {
    persistTranscriptDisplay(next);
    return;
  }
  pendingDisplayToPersist = next;
  if (!displayFlushBound) {
    displayFlushBound = true;
    window.addEventListener("pagehide", flushPendingTranscriptDisplay);
    if (typeof document !== "undefined" && typeof document.addEventListener === "function") {
      document.addEventListener("visibilitychange", () => {
        if (document.visibilityState === "hidden") flushPendingTranscriptDisplay();
      });
    }
  }
  if (displayPersistTimer !== undefined) {
    window.clearTimeout(displayPersistTimer);
  }
  displayPersistTimer = window.setTimeout(flushPendingTranscriptDisplay, 250);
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
  const displayStore = createStore<DisplayPreferences>({
    ...defaultDisplayPreferences,
    ...loadSavedTranscriptDisplay(),
  });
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
    accepted = {web, appearance:snapshot.value.appearance ?? defaultAppearance, locale:snapshot.value.locale ?? null,
      version: {scope_id: snapshot.scope_id, revision: snapshot.revision}};
    publish();
  }
  function setDisplay<K extends keyof DisplayPreferences>(key: K, value: DisplayPreferences[K]) {
    displayStore.setState(current => {
      if (current[key] === value) return current;
      const next = { ...current, [key]: value };
      schedulePersistTranscriptDisplay(next);
      return next;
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
  function saveLocale(locale: LocaleCode) {
    return preview("locale", {locale});
  }
  function adjustFontSizes(delta: 1 | -1) {
    return edit("appearance", ({appearance}) => {
      let fields: Record<string,number> | undefined;
      for (const {field,min,max} of fontSizeRoles) {
        const value = Math.max(min, Math.min(max, appearance[field] + delta));
        if (value !== appearance[field]) (fields ??= {})[field] = value;
      }
      return fields;
    });
  }
  function edit(section: keyof Sections | undefined, changes: (current: Values) => Record<string,unknown> | undefined) {
    const scope = accepted.version?.scope_id;
    return lastSave = lastSave.then(async () => {
      const {version} = accepted;
      if (!version || version.scope_id !== scope) return;
      const fields = changes(accepted);
      if (!fields) return;
      try {
        const snapshot = await mux.call<ClientPreferenceSnapshot>(`/api/v2/${SETTINGS_API}/settings/set_fields/2/mutation`, {
          namespace, expected:version, parent:section, fields,
        });
        if (accepted.version?.scope_id === version.scope_id && snapshot.scope_id === version.scope_id) adopt(snapshot);
      } catch (error) {
        report(error instanceof Error ? error.message : String(error));
        if (error instanceof MuxCallError && error.kind === "outcome_unknown" && mux.connected) connect();
      }
    });
  }
  if (boot) adopt(boot);
  return {store, displayStore, connect, disconnect, setTheme, save, saveLocale, setDisplay, adjustFontSizes};
}
