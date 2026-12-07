import { t } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { createStore } from "../kernel/store.ts";
import { defaultAppearance, fontSizeRoles, type Appearance } from "../kernel/theme.ts";
import { SETTINGS_API, type SettingsVersionWire } from "./setup-store.ts";

export type ComposerKeys = {submit_key: "enter" | "mod_enter"; busy_submit: "queue" | "steer"};
export type Delivery = "next_turn" | "steer";
type Values = {web: ComposerKeys; appearance: Appearance};
export type ClientPreferenceSnapshot = SettingsVersionWire & {value: Values};
const defaults: ComposerKeys = {submit_key: "enter", busy_submit: "queue"};
const namespace = "rsi.client";

export function submitDelivery(web: ComposerKeys, busy: boolean, alternate: boolean): Delivery {
  if (!busy) return "next_turn";
  return (web.busy_submit === "steer") !== alternate ? "steer" : "next_turn";
}

export function clientPreferences(mux: MuxClient, report: (error: string) => void, boot?: ClientPreferenceSnapshot) {
  const initial = {web: defaults, appearance:defaultAppearance, version:null};
  const store = createStore<Values & {version: SettingsVersionWire | null}>(initial);
  let stop: (() => void) | undefined;
  let lastSave: Promise<void> = Promise.resolve();
  function adopt(snapshot: ClientPreferenceSnapshot) {
    const web = snapshot?.value?.web;
    if (typeof snapshot?.scope_id !== "string" || !Number.isSafeInteger(snapshot.revision) ||
        (web?.submit_key !== "enter" && web?.submit_key !== "mod_enter") ||
        (web.busy_submit !== "queue" && web.busy_submit !== "steer")) {
      report(t("settings.composerInvalid"));
      return;
    }
    const previous = store.getSnapshot().version;
    if (previous?.scope_id === snapshot.scope_id && previous.revision >= snapshot.revision) return;
    store.setState({web, appearance:snapshot.value.appearance ?? defaultAppearance,
      version: {scope_id: snapshot.scope_id, revision: snapshot.revision}});
  }
  function disconnect() {
    stop?.();
    stop = undefined;
    store.setState(state => state.version ? {...state, version:null} : state);
  }
  function connect() {
    if (stop) disconnect();
    stop = mux.subscribe<ClientPreferenceSnapshot>(`/api/v2/${SETTINGS_API}/settings/observe/1/stream`, {namespace}, {
      onItem: adopt,
      onError(error) {
        const code = error.kind === "domain" && (error.detail as {code?: string} | null)?.code;
        if (code === "stale_registration" && store.getSnapshot().version && mux.connected) {
          connect();
          return;
        }
        disconnect();
        if (code === "unknown_namespace") {
          store.setState(initial);
        } else if (error.kind !== "disconnected") report(error.message);
      },
      onEnd() { disconnect(); report(t("settings.composerEnded")); },
    });
  }
  function save<S extends keyof Values, K extends keyof Values[S]>(section: S, key: K, value: Values[S][K]) {
    return edit(section, current => current[key] === value ? undefined : {[key]:value});
  }
  function adjustFontSizes(delta: 1 | -1) {
    return edit("appearance", current => {
      let fields: Record<string,number> | undefined;
      for (const {field,min,max} of fontSizeRoles) {
        const value = Math.max(min, Math.min(max, current[field] + delta));
        if (value !== current[field]) (fields ??= {})[field] = value;
      }
      return fields;
    });
  }
  function edit<S extends keyof Values>(section: S, changes: (current: Values[S]) => Record<string,unknown> | undefined) {
    const scope = store.getSnapshot().version?.scope_id;
    return lastSave = lastSave.then(async () => {
      const current = store.getSnapshot();
      const {version} = current;
      if (!version || version.scope_id !== scope) return;
      const fields = changes(current[section]);
      if (!fields) return;
      try {
        const snapshot = await mux.call<ClientPreferenceSnapshot>(`/api/v2/${SETTINGS_API}/settings/set_fields/2/mutation`, {
          namespace, expected:version, parent:section, fields,
        });
        if (store.getSnapshot().version?.scope_id === version.scope_id && snapshot.scope_id === version.scope_id) adopt(snapshot);
      } catch (error) {
        report(error instanceof Error ? error.message : String(error));
        if (error instanceof MuxCallError && error.kind === "outcome_unknown" && mux.connected) connect();
      }
    });
  }
  if (boot) adopt(boot);
  return {store, connect, disconnect, save, adjustFontSizes};
}
