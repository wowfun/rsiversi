import { t } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { createStore } from "../kernel/store.ts";
import { SETTINGS_API, type SettingsVersionWire } from "./setup-store.ts";

export type ComposerKeys = {submit_key: "enter" | "mod_enter"; busy_submit: "queue" | "steer"};
export type Delivery = "next_turn" | "steer";
type Snapshot = SettingsVersionWire & {value: {web: ComposerKeys}};
const defaults: ComposerKeys = {submit_key: "enter", busy_submit: "queue"};
const namespace = "rsi.client";

export function submitDelivery(web: ComposerKeys, busy: boolean, alternate: boolean): Delivery {
  if (!busy) return "next_turn";
  return (web.busy_submit === "steer") !== alternate ? "steer" : "next_turn";
}

export function composerPreferences(mux: MuxClient, report: (error: string) => void) {
  const store = createStore<{web: ComposerKeys; version: SettingsVersionWire | null}>({web: defaults, version: null});
  let stop: (() => void) | undefined;
  let lastSave: Promise<void> = Promise.resolve();
  function adopt(snapshot: Snapshot) {
    const web = snapshot?.value?.web;
    if (typeof snapshot?.scope_id !== "string" || !Number.isSafeInteger(snapshot.revision) ||
        (web?.submit_key !== "enter" && web?.submit_key !== "mod_enter") ||
        (web.busy_submit !== "queue" && web.busy_submit !== "steer")) {
      report(t("settings.composerInvalid"));
      return;
    }
    const previous = store.getSnapshot().version;
    if (previous?.scope_id === snapshot.scope_id && previous.revision >= snapshot.revision) return;
    store.setState({web, version: {scope_id: snapshot.scope_id, revision: snapshot.revision}});
  }
  function disconnect() {
    stop?.();
    stop = undefined;
    store.setState(state => state.version ? {...state, version:null} : state);
  }
  function connect() {
    disconnect();
    stop = mux.subscribe<Snapshot>(`/api/v2/${SETTINGS_API}/settings/observe/1/stream`, {namespace}, {
      onItem: adopt,
      onError(error) {
        const code = error.kind === "domain" && (error.detail as {code?: string} | null)?.code;
        if (code === "stale_registration" && store.getSnapshot().version && mux.connected) {
          connect();
          return;
        }
        disconnect();
        if (code === "unknown_namespace") {
          store.setState({web: defaults, version:null});
        } else if (error.kind !== "disconnected") report(error.message);
      },
      onEnd() { disconnect(); report(t("settings.composerEnded")); },
    });
  }
  function save<K extends keyof ComposerKeys>(key: K, value: ComposerKeys[K]) {
    const scope = store.getSnapshot().version?.scope_id;
    return lastSave = lastSave.then(() => write(scope, key, value));
  }
  async function write<K extends keyof ComposerKeys>(scope: string | undefined, key: K, value: ComposerKeys[K]) {
    const {web, version} = store.getSnapshot();
    if (!version || version.scope_id !== scope || web[key] === value) return;
    try {
      const snapshot = await mux.call<Snapshot>(`/api/v2/${SETTINGS_API}/settings/set_fields/1/mutation`, {
        namespace, expected:version, fields:{web:{...web, [key]:value}},
      });
      if (store.getSnapshot().version?.scope_id === version.scope_id && snapshot.scope_id === version.scope_id) adopt(snapshot);
    } catch (error) {
      report(error instanceof Error ? error.message : String(error));
      if (error instanceof MuxCallError && error.kind === "outcome_unknown" && mux.connected) connect();
    }
  }
  return {store, connect, disconnect, save};
}
