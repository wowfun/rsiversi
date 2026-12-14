import { oauthEditor } from "./plugin-connectors.ts";
import { t } from "../kernel/i18n.ts";
import type { MuxClient } from "../kernel/mux-client.ts";
import {
  changeSettings, credentialEditor, dismissCredentialEditors, mcp, pluginControls, readSettings, settingsError,
  type Configuration, type HttpServer,
} from "./plugin-configuration.ts";

interface Servers { servers: HttpServer[] }
interface Status {
  settings_pending: boolean;
  servers: { id: string; ready: boolean; tools: { name: string }[] }[];
}

export function mountMcpSettings(panel: HTMLElement, mux: MuxClient) {
  const lifetime = new AbortController();
  const {signal} = lifetime;
  const doc = panel.ownerDocument;
  const {element, button, field} = pluginControls(doc);
  const notice = element("p");
  notice.setAttribute("role", "status");
  const controls = element("fieldset", "", "rsi-plugin-form");
  const reload = button(t("browser.reload"), () => void load());
  reload.hidden = true;
  panel.append(notice, reload, controls);
  let current: Configuration<Servers>;
  let status: Status | undefined;
  let accounts: AbortController | undefined;

  function leaveList() {
    accounts?.abort();
    accounts = undefined;
    dismissCredentialEditors(controls);
  }

  function showError(error: unknown) {
    if (signal.aborted) return;
    notice.textContent = settingsError(error);
    reload.hidden = false;
  }

  async function load() {
    reload.disabled = controls.disabled = true;
    notice.textContent = t("plugin.state.loading");
    try {
      [current, status] = await Promise.all([
        readSettings<Servers>(mux, "rsi.mcp", signal),
        mcp<Status>(mux, "status", {}, signal).catch(() => undefined),
      ]);
      if (!signal.aborted) list();
    } catch (error) {
      showError(error);
    } finally {
      reload.disabled = controls.disabled = false;
    }
  }

  function list(message = "", targetId?: string) {
    leaveList();
    accounts = new AbortController();
    const scope = accounts.signal;
    reload.hidden = true;
    notice.textContent = message || (status?.settings_pending ? t("mcp.pending") : status ? "" : t("mcp.unavailable"));
    const actions = element("div", "", "rsi-inline-row");
    const add = button(t("mcp.add"), () => edit(), "rsi-btn-primary");
    const refresh = button(t("mcp.refreshAll"), async () => {
      controls.disabled = true;
      notice.textContent = t("mcp.checking");
      try {
        const ready = await refreshTools(null);
        if (scope.aborted) return;
        notice.textContent = t(ready ? "mcp.refreshed" : "mcp.failure");
      } catch (error) {
        showError(error);
      } finally {
        controls.disabled = false;
      }
      if (doc.activeElement === doc.body) (refresh.hidden ? add : refresh).focus();
    });
    actions.append(add, refresh);
    controls.replaceChildren(actions);
    const badges: [HttpServer, HTMLElement][] = [];

    function readiness() {
      const ready = new Set<string>();
      for (const item of status?.servers ?? []) if (item.ready) ready.add(item.id);
      for (const [server, badge] of badges) {
        const state = !server.enabled ? "disabled" : status?.settings_pending ? "waiting"
          : ready.has(server.id) ? "ready" : "offline";
        badge.textContent = t("mcp." + state);
        badge.classList.toggle("is-ok", state === "ready");
      }
      refresh.hidden = !!status && !status.settings_pending && !current.value.servers.some(item => item.enabled);
    }
    async function refreshTools(server: string | null) {
      const result = await mcp<{error: string | null; status: Status}>(mux, "refresh", {server}, scope);
      if (scope.aborted) return false;
      status = result.status;
      if (server) notice.textContent = "";
      readiness();
      return !result.error;
    }

    let target = add;
    for (const server of current.value.servers) {
      const row = element("section", "", "rsi-mcp-server");
      row.dataset.server = server.id;
      row.setAttribute("role", "group");
      row.setAttribute("aria-label", server.id);
      const header = element("div", "", "rsi-card-header");
      const label = element("strong", server.id);
      const badge = element("span", "", "rsi-pill");
      badges.push([server, badge]);
      header.append(label, badge);
      const buttons = element("div", "", "rsi-inline-row");
      const change = button(t("settings.models.edit"), () => edit(server));
      if (server.id === targetId) target = change;
      const remove = button(t("settings.models.remove"), () => {
        const cancel = button(t("common.cancel"), () => {
          buttons.replaceChildren(change, remove);
          remove.focus();
        });
        buttons.replaceChildren(element("span", t("mcp.remove", {name: server.id})), cancel,
          button(t("mcp.confirm"), () => void save(current.value.servers.filter(item => item !== server)), "rsi-btn-danger"));
        cancel.focus();
      });
      buttons.append(change, remove);
      row.append(header, element("p", server.transport.url, "rsi-muted-note"), buttons);
      if (server.transport.oauth) row.append(oauthEditor(doc, mux, scope, server, () => refreshTools(server.id)));
      else if (server.transport.credential) row.append(credentialEditor(doc, mux, scope, server));
      controls.append(row);
    }
    readiness();
    return target;
  }

  async function save(servers: HttpServer[], targetId?: string) {
    let target;
    controls.disabled = true;
    notice.textContent = t("pluginSettings.saving");
    try {
      current = await changeSettings<Servers>(mux, "rsi.mcp", current, { servers }, signal);
      if (signal.aborted) return;
      status = { servers: status?.servers ?? [], settings_pending: true };
      target = list(t("mcp.saved"), targetId);
    } catch (error) {
      showError(error);
    } finally {
      controls.disabled = false;
    }
    if (doc.activeElement === doc.body) target?.focus();
  }

  function edit(server?: HttpServer) {
    notice.textContent = "";
    const form = element("form", "", "rsi-plugin-form");
    form.autocomplete = "off";
    const transport = server?.transport;
    const name = field("id", t("mcp.id"));
    name.input.required = true;
    name.input.maxLength = 64;
    name.input.pattern = "[a-zA-Z0-9._\\-]+";
    name.input.readOnly = !!server;
    name.input.value = server?.id ?? "";
    const address = field("url", t("mcp.url"), "url");
    address.input.required = true;
    address.input.placeholder = "https://example.org/mcp";
    address.input.value = transport?.url ?? "";
    const enabled = field("enabled", t("mcp.enable"), "checkbox");
    enabled.input.checked = !!server?.enabled;
    const templates = field("resource_templates", t("mcp.templates"), "checkbox");
    templates.input.checked = !!server?.resource_templates;
    form.append(name.row, address.row, enabled.row, templates.row);

    const authentication = element("label", "", "rsi-plugin-field");
    const method = element("select", "", "rsi-input");
    method.name = "authentication";
    for (const id of ["none", "bearer", "oauth"]) {
      const option = element("option", t("mcp." + id));
      option.value = id;
      method.append(option);
    }
    method.value = transport?.oauth ? "oauth" : transport?.credential ? "bearer" : "none";
    authentication.append(t("mcp.authentication"), method);
    const slot = field("slot", t("mcp.slot"));
    slot.input.value = transport?.credential?.slot ?? "";
    slot.input.required = true;
    const client = field("client_id", t("mcp.client"));
    const authorization = field("authorization_endpoint", t("mcp.authorization"), "url");
    const token = field("token_endpoint", t("mcp.token"), "url");
    const scope = field("scope", t("mcp.scope"));
    client.input.value = transport?.oauth?.client_id ?? "";
    authorization.input.value = transport?.oauth?.authorization_endpoint ?? "";
    token.input.value = transport?.oauth?.token_endpoint ?? "";
    scope.input.value = transport?.oauth?.scope ?? "";
    client.input.required = authorization.input.required = token.input.required = true;
    const oauth = element("fieldset", "", "rsi-plugin-form");
    oauth.append(client.row, authorization.row, token.row, scope.row);
    function choose() {
      slot.row.hidden = slot.input.disabled = method.value === "none";
      oauth.hidden = oauth.disabled = method.value !== "oauth";
      if (!slot.input.value && !slot.input.disabled) slot.input.value = name.input.value;
    }
    method.addEventListener("change", choose);
    choose();
    form.append(authentication, slot.row, oauth);

    const selected = new Set(server?.tools);
    const verified = status?.servers.find(item => item.id === server?.id)?.tools ?? [];
    const tools = new Set([...selected, ...verified.map(tool => tool.name)]);
    const choices = element("fieldset", "", "rsi-plugin-form");
    choices.append(element("legend", t("mcp.tools")), element("p", t("mcp.toolHint"), "rsi-muted-note"));
    for (const tool of tools) {
      const option = field("tool", tool, "checkbox");
      option.input.value = tool;
      option.input.checked = selected.has(tool);
      option.input.addEventListener("change", () => {
        if (option.input.checked) selected.add(tool);
        else selected.delete(tool);
      });
      choices.append(option.row);
    }
    const actions = element("div", "", "rsi-inline-row");
    const submit = element("button", t("preset.save"), "rsi-btn rsi-btn-primary");
    submit.type = "submit";
    actions.append(submit, button(t("common.cancel"), () => {
      list("", server?.id).focus();
    }));
    form.append(choices, actions);
    form.addEventListener("submit", event => {
      event.preventDefault();
      const id = name.input.value;
      const next: HttpServer = {
        id, enabled: enabled.input.checked, tools: [...selected], resource_templates: templates.input.checked,
        transport: { kind: "streamable_http", url: address.input.value.trim() },
      };
      if (!slot.input.disabled) next.transport.credential = {owner: "rsi.mcp", slot: slot.input.value.trim()};
      if (!oauth.disabled) next.transport.oauth = {
        client_id: client.input.value.trim(), authorization_endpoint: authorization.input.value.trim(),
        token_endpoint: token.input.value.trim(), scope: scope.input.value.trim() || undefined,
      };
      const servers = current.value.servers;
      void save(server ? servers.map(item => item === server ? next : item) : [...servers, next], id);
    });
    leaveList();
    controls.replaceChildren(form);
    (server ? address : name).input.focus();
  }

  void load();
  return () => { lifetime.abort(); accounts?.abort(); };
}
