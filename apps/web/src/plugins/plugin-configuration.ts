import type { SlotRegistry } from "../kernel/slots.ts";
import { pluginControls } from "./plugin-controls.ts";
import { t } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { utf8Bytes } from "../kernel/utf8.ts";
import { CONFIG_API, SETTINGS_API, credentialStatus, type CredentialStatusWire, type SettingsVersionWire } from "../models/setup-store.ts";

export interface SettingsDescription<T = Record<string, unknown>> {
  namespace: string;
  version: SettingsVersionWire;
  value: T;
  overridden?: string[];
  writable: boolean;
  metadata?: { schema: boolean | { properties?: Record<string, {maxItems?: unknown}> } };
}

export function describeSettings<T>(mux: MuxClient, namespace: string, signal: AbortSignal) {
  return mux.call<SettingsDescription<T>>(`/api/v2/${SETTINGS_API}/settings/describe/3/read`, { namespace }, signal);
}

type RetrievalCredential = "exa" | "deepseek";
export interface RetrievalProviderInfo {
  id: string;
  title: string;
  description: string;
}

function providerChoices(items: unknown): RetrievalProviderInfo[] {
  if (!Array.isArray(items) || items.length > 32) throw Error("Invalid retrieval provider list");
  const ids = new Set(["disabled"]);
  for (const item of items) {
    if (typeof item?.id !== "string" || !/^[a-z0-9_-]{1,64}$/.test(item.id) || ids.has(item.id) ||
        typeof item.title !== "string" || !item.title || utf8Bytes(item.title, 128) > 128 ||
        typeof item.description !== "string" || utf8Bytes(item.description, 512) > 512 ||
        /[\p{Cc}\p{Cs}]/u.test(item.title) || /[\p{Cc}\p{Cs}]/u.test(item.description)) {
      throw Error("Invalid retrieval provider");
    }
    ids.add(item.id);
  }
  return items;
}

export async function readRetrievalProviders(mux: MuxClient, signal: AbortSignal) {
  const { search, fetch } = await mux.call<{search:unknown; fetch:unknown}>(
    `/api/v2/${CONFIG_API}/retrieval/providers/2/read`, {}, signal);
  return { search: providerChoices(search), fetch: providerChoices(fetch) };
}

export function settingsError(error: unknown, conflict = "pluginSettings.stale") {
  if (error instanceof MuxCallError) {
    if (error.kind === "outcome_unknown") return t("pluginSettings.uncertain");
    const code = (error.detail as { code?: string })?.code;
    switch (code) {
      case "conflict":
      case "concurrent_document_change":
      case "stale_registration": return t(conflict);
      case "read_only":
      case "unauthorized": return t("pluginSettings.denied");
      case "invalid_input": return t("pluginSettings.invalid");
      case "unknown_namespace":
      case "unsupported": return t("pluginSettings.unsupported");
    }
  }
  return t("pluginSettings.failed");
}

function clearCredential(actions: HTMLFieldSetElement) {
  const input = actions.querySelector("input");
  if (input) input.value = "";
  actions.replaceChildren();
}

export function mountAccount(
  parent: HTMLElement, slots: SlotRegistry, account: string, label: string,
  open: (host: HTMLElement, signal: AbortSignal) => void,
) {
  const {element} = pluginControls(parent.ownerDocument);
  const section = element("details", "", "rsi-connector");
  const summary = element("summary", label);
  section.append(summary);
  parent.append(section);
  let release: (() => void) | undefined;
  function dismiss() {
    section.open = false;
    if (!release) return;
    release();
    release = undefined;
    section.replaceChildren(summary);
  }
  section.addEventListener("toggle", () => {
    if (!section.open) return dismiss();
    if (release || !section.isConnected) return;
    const body = element("div");
    section.append(body);
    let active: AbortController | undefined;
    release = slots.mountFactory("connector.account", body, valid => ({
      account, presentation:"section",
      placeContent(host: HTMLElement) {
        if (active || !valid()) return;
        active = new AbortController();
        open(host, active.signal);
      },
    }), {
      focusOnRemoval:() => summary.focus(),
      releaseContent() {
        active?.abort();
        active = undefined;
      },
    });
  });
  return dismiss;
}

export function credentialEditor(section: HTMLElement, mux: MuxClient, signal: AbortSignal, provider: RetrievalCredential) {
  const {element, field, button} = pluginControls(section.ownerDocument);
  const state = element("p");
  state.setAttribute("role", "status");
  state.tabIndex = -1;
  const actions = element("fieldset", "", "rsi-plugin-form");
  section.append(state, actions);
  signal.addEventListener("abort", () => clearCredential(actions), {once:true});

  function call<T>(operation: "set" | "unset" | "status", secret?: string) {
    const effect = operation === "status" ? "read" : "mutation";
    return mux.call<T>(`/api/v2/${CONFIG_API}/retrieval-credential/${operation}/1/${effect}`,
      secret ? {provider, secret} : {provider}, signal);
  }

  function controls(kind: CredentialStatusWire["availability"]["kind"], editable: boolean) {
    const configured = kind === "configured";
    state.textContent = t(configured ? "connector.saved"
      : kind === "missing" ? "connector.missing" : "connector.unavailable");
    if (!editable) return;
    const secret = field("secret", t("pluginSettings." + provider), "password");
    secret.input.autocomplete = "new-password";
    const put = button(t("settings.models.saveKey"), () => {
      const value = secret.input.value;
      void update("set", value);
    });
    put.disabled = true;
    secret.input.addEventListener("input", () => { put.disabled = !secret.input.value; });
    secret.input.addEventListener("keydown", event => {
      if (event.key !== "Enter" || event.isComposing) return;
      event.preventDefault();
      put.click();
    });
    actions.append(secret.row, put);
    if (configured) actions.append(button(t("connector.disconnect"), () => {
      secret.input.value = "";
      state.textContent = t("connector.remove", {name: provider === "exa" ? "Exa" : "DeepSeek Web"});
      const cancel = button(t("common.cancel"), () => {
        actions.replaceChildren();
        controls(kind, editable);
        actions.querySelector("input")?.focus();
      });
      actions.replaceChildren(cancel, button(t("connector.confirm"), () => void update("unset"), "rsi-btn-danger"));
      cancel.focus();
    }));
  }

  async function update(operation?: "set" | "unset", value?: string) {
    state.textContent = t(operation ? "pluginSettings.saving" : "plugin.state.loading");
    if (actions.contains(section.ownerDocument.activeElement)) state.focus();
    clearCredential(actions);
    try {
      if (operation) {
        const receipt = await call<{removed:boolean|null}>(operation, value);
        if (signal.aborted) return;
        if (operation === "set" ? receipt?.removed !== null : typeof receipt?.removed !== "boolean") {
          throw new MuxCallError("outcome_unknown", "Unexpected retrieval credential receipt");
        }
        if (operation === "set") return controls("configured", true);
      }
      const reply = await call<{provider: RetrievalCredential}>("status");
      if (signal.aborted) return;
      const info = credentialStatus(reply);
      if (!info || reply.provider !== provider) throw new Error("Unexpected retrieval credential");
      controls(info.availability.kind, info.editable);
    } catch (error) {
      if (signal.aborted) return;
      state.textContent = settingsError(error);
      actions.append(button(t("tasks.refresh"), () => void update()));
    }
  }
  void update();
}
