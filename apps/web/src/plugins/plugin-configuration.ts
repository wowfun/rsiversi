import type { SlotRegistry } from "../kernel/slots.ts";
import { t } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { CONFIG_API, MODELS_API, SETTINGS_API, type ModelRefWire, type SettingsVersionWire } from "../models/setup-store.ts";

export interface HttpServer {
  id: string;
  enabled?: boolean;
  tools?: string[];
  resource_templates?: boolean;
  transport: {
    kind: "streamable_http";
    url: string;
    credential?: { owner: "rsi.mcp"; slot: string };
    oauth?: { authorization_endpoint: string; token_endpoint: string; client_id: string; scope?: string };
  };
}
export type Configuration<T> = SettingsVersionWire & { value: T };

export interface SettingsDescription<T = Record<string, unknown>> {
  namespace: string;
  version: SettingsVersionWire;
  defaults: T;
  overridden?: string[];
  writable: boolean;
}

export function readSettings<T>(mux: MuxClient, namespace: string, signal: AbortSignal) {
  return mux.call<Configuration<T>>(`/api/v2/${SETTINGS_API}/settings/read/1/read`, { namespace }, signal);
}

export function describeSettings<T>(mux: MuxClient, namespace: string, signal: AbortSignal) {
  return mux.call<SettingsDescription<T>>(`/api/v2/${SETTINGS_API}/settings/describe/2/read`, { namespace }, signal);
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

export interface RetrievalProviderInfo {
  id: string;
  title: string;
  description: string;
  requires_credential: boolean;
}

export interface RetrievalProviders {
  search: RetrievalProviderInfo[];
  fetch: RetrievalProviderInfo[];
}

export function readRetrievalProviders(mux: MuxClient, signal: AbortSignal) {
  return mux.call<RetrievalProviders>(`/api/v2/${CONFIG_API}/retrieval/providers/1/read`, {}, signal);
}

export async function readModelRoutes(mux: MuxClient, signal: AbortSignal): Promise<ModelRefWire[]> {
  const routes: ModelRefWire[] = [];
  let after: ModelRefWire | null = null;
  for (;;) {
    const page: { models: ModelRefWire[]; has_more: boolean } = await mux.call(
      `/api/v2/${MODELS_API}/models/list/1/read`, { after, limit: 256 }, signal,
    );
    if (signal.aborted) return routes;
    if (!Array.isArray(page?.models) || page.models.length > 256 || typeof page.has_more !== "boolean" ||
        (page.has_more && page.models.length !== 256)) {
      throw new Error("Invalid model catalog page");
    }
    for (const route of page.models) {
      if (typeof route?.deployment !== "string" || typeof route.model !== "string") {
        throw new Error("Invalid model catalog route");
      }
      routes.push(route);
    }
    if (!page.has_more) return routes;
    const next = page.models[page.models.length - 1]!;
    if (after && (next.deployment < after.deployment ||
        (next.deployment === after.deployment && next.model <= after.model))) {
      throw new Error("Model catalog cursor did not advance");
    }
    after = next;
  }
}

export function mcp<T>(mux: MuxClient, operation: string, request: unknown, signal?: AbortSignal) {
  const effect = ["status", "credential-status", "oauth-wait"].includes(operation) ? "read" : "mutation";
  return mux.call<T>(`/api/v2/${CONFIG_API}/mcp-configuration/${operation}/1/${effect}`, request, signal);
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

export function credentialEditor(section: HTMLElement, mux: MuxClient, signal: AbortSignal, server?: HttpServer) {
  const {element, field, button} = pluginControls(section.ownerDocument);
  const target = server ? {server: server.id, reference: server.transport.credential} : undefined;
  const state = element("p");
  state.setAttribute("role", "status");
  const actions = element("fieldset", "", "rsi-plugin-form");
  section.append(state, actions);
  signal.addEventListener("abort", () => clearCredential(actions), {once:true});

  function call<T>(operation: "set" | "unset" | "status", secret?: string) {
    if (target) return mcp<T>(mux, "credential-" + operation, secret ? {target, secret} : target, signal);
    const effect = operation === "status" ? "read" : "mutation";
    return mux.call<T>('/api/v2/' + CONFIG_API + '/exa-credential/' + operation + '/1/' + effect,
      secret ? {secret} : {}, signal);
  }

  function controls(info: CredentialStatus) {
    const configured = info.availability.kind === "configured";
    state.textContent = t(configured ? "connector.saved"
      : info.availability.kind === "missing" ? "connector.missing" : "connector.unavailable");
    if (!info.editable) return;
    const secret = field("secret", t(server ? "mcp.secret" : "pluginSettings.exa"), "password");
    secret.input.autocomplete = "new-password";
    const put = button(t("settings.models.saveKey"), () => {
      const value = secret.input.value;
      void update("set", value);
    });
    put.disabled = true;
    secret.input.addEventListener("input", () => { put.disabled = !secret.input.value; });
    actions.append(secret.row, put);
    if (configured) actions.append(button(t("connector.disconnect"), () => {
      secret.input.value = "";
      state.textContent = t("connector.remove", {name: server?.id ?? "Exa"});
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
      if (operation) await call(operation, value);
      if (signal.aborted) return;
      const info = await call<CredentialStatus>("status");
      if (!signal.aborted) controls(info);
    } catch (error) {
      if (signal.aborted) return;
      state.textContent = settingsError(error);
      actions.append(button(t("tasks.refresh"), () => void update()));
    }
  }
  void update();
}
