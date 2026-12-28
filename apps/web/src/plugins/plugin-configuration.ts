import type { SlotRegistry } from "../kernel/slots.ts";
import { t } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { CONFIG_API, SETTINGS_API, type SettingsVersionWire } from "../models/setup-store.ts";

export type Configuration<T> = SettingsVersionWire & { value: T };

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

export function changeSettings<T>(mux: MuxClient, namespace: string,
    {scope_id, revision}: SettingsVersionWire, fields: Partial<T>, signal: AbortSignal) {
  return mux.call<Configuration<T>>(`/api/v2/${SETTINGS_API}/settings/set_fields/2/mutation`,
    {namespace, expected: {scope_id, revision}, fields}, signal);
}

export function resetSettingField<T>(mux: MuxClient, namespace: string,
    {scope_id, revision}: SettingsVersionWire, field: string, signal: AbortSignal) {
  return mux.call<Configuration<T>>(`/api/v2/${SETTINGS_API}/settings/reset_field/1/mutation`,
    {namespace, expected: {scope_id, revision}, field}, signal);
}

type RetrievalCredential = "exa" | "deepseek";
export interface RetrievalProviderInfo {
  id: string;
  title: string;
  description: string;
  credential: RetrievalCredential | null;
}

export interface RetrievalProviders {
  search: RetrievalProviderInfo[];
  fetch: RetrievalProviderInfo[];
}

export function readRetrievalProviders(mux: MuxClient, signal: AbortSignal) {
  return mux.call<RetrievalProviders>(`/api/v2/${CONFIG_API}/retrieval/providers/2/read`, {}, signal);
}

export function settingsError(error: unknown) {
  if (error instanceof MuxCallError) {
    if (error.kind === "outcome_unknown") return t("pluginSettings.uncertain");
    const code = (error.detail as { code?: string })?.code;
    switch (code) {
      case "conflict":
      case "concurrent_document_change":
      case "stale_registration": return t("pluginSettings.stale");
      case "read_only":
      case "unauthorized": return t("pluginSettings.denied");
      case "invalid_input": return t("pluginSettings.invalid");
      case "unknown_namespace":
      case "unsupported": return t("pluginSettings.unsupported");
    }
  }
  return t("pluginSettings.failed");
}

export function pluginControls(doc: Document) {
  function element<K extends keyof HTMLElementTagNameMap>(tag: K, text = "", style = "") {
    const node = doc.createElement(tag);
    if (text) node.textContent = text;
    if (style) node.className = style;
    return node;
  }
  function button(label: string, onClick: () => void, style = "") {
    const node = element("button", label, "rsi-btn " + style);
    node.type = "button";
    node.addEventListener("click", () => {
      if (node.isConnected) onClick();
    });
    return node;
  }
  function field(name: string, label: string, type = "text") {
    const row = element("label");
    const input = element("input");
    input.type = type;
    input.name = name;
    if (type === "checkbox") {
      row.className = "rsi-plugin-toggle";
      row.append(input, label);
    } else {
      row.className = "rsi-plugin-field";
      input.className = "rsi-input";
      row.append(element("span", label), input);
    }
    return {row, input};
  }
  return {element, button, field};
}

export interface CredentialStatus {
  availability: {kind: "configured" | "missing" | "unavailable"};
  editable: boolean;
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
  const actions = element("fieldset", "", "rsi-plugin-form");
  section.append(state, actions);
  signal.addEventListener("abort", () => clearCredential(actions), {once:true});

  function call<T>(operation: "set" | "unset" | "status", secret?: string) {
    const effect = operation === "status" ? "read" : "mutation";
    return mux.call<T>(`/api/v2/${CONFIG_API}/retrieval-credential/${operation}/1/${effect}`,
      secret ? {provider, secret} : {provider}, signal);
  }

  function controls(info: CredentialStatus) {
    const configured = info.availability.kind === "configured";
    state.textContent = t(configured ? "connector.saved"
      : info.availability.kind === "missing" ? "connector.missing" : "connector.unavailable");
    if (!info.editable) return;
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
        controls(info);
        actions.querySelector("input")?.focus();
      });
      actions.replaceChildren(cancel, button(t("connector.confirm"), () => void update("unset"), "rsi-btn-danger"));
      cancel.focus();
    }));
  }

  async function update(operation?: "set" | "unset", value?: string) {
    clearCredential(actions);
    state.textContent = t(operation ? "pluginSettings.saving" : "plugin.state.loading");
    try {
      if (operation === "set") {
        await call("set", value);
        if (!signal.aborted) controls({availability: {kind: "configured"}, editable: true});
        return;
      }
      if (operation === "unset") await call("unset");
      if (signal.aborted) return;
      const info = await call<CredentialStatus & {provider: RetrievalCredential}>("status");
      if (info.provider !== provider) throw new Error("Unexpected retrieval credential");
      if (!signal.aborted) controls(info);
    } catch (error) {
      if (signal.aborted) return;
      state.textContent = settingsError(error);
      actions.append(button(t("tasks.refresh"), () => void update()));
    }
  }
  void update();
}
