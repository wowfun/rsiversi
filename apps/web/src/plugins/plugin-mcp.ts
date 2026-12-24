import type { SlotRegistry } from "../kernel/slots.ts";
import { oauthEditor } from "./plugin-connectors.ts";
import { t } from "../kernel/i18n.ts";
import type { MuxClient } from "../kernel/mux-client.ts";
import {
  changeSettings, credentialEditor, mountAccount, mcp, pluginControls, readSettings, settingsError,
  type Configuration, type HttpServer,
} from "./plugin-configuration.ts";

interface Servers { servers: HttpServer[] }
interface Candidate { id: string; url: string; codex: boolean; project: boolean; disabled: boolean }
interface Review { candidates: Candidate[]; skipped: boolean; unreadable: boolean }
interface Status {
  settings_pending: boolean;
  servers: { id: string; ready: boolean; tools: { name: string }[] }[];
}

export function mountMcpSettings(panel: HTMLElement, mux: MuxClient, slots: SlotRegistry) {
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
  let listing: AbortController | undefined;
  const accounts: (() => void)[] = [];

  function dismiss() {
    for (const close of accounts) close();
  }

  function leaveList() {
    listing?.abort();
    listing = undefined;
    dismiss();
    accounts.length = 0;
  }

  function showError(error: unknown) {
    if (signal.aborted) return;
    notice.textContent = settingsError(error);
    reload.hidden = false;
  }

  const readStatus = (signal: AbortSignal) => mcp<Status>(mux, "status", {}, signal).catch(() => undefined);
  const statusNote = () => !status ? t("mcp.unavailable") : status.settings_pending ? t("mcp.pending") : "";

  async function load() {
    reload.disabled = controls.disabled = true;
    notice.textContent = t("plugin.state.loading");
    try {
      [current, status] = await Promise.all([
        readSettings<Servers>(mux, "rsi.mcp", signal),
        readStatus(signal),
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
    listing = new AbortController();
    const scope = listing.signal;
    reload.hidden = true;
    notice.textContent = message || statusNote();
    const actions = element("div", "", "rsi-inline-row");
    const add = button(t("mcp.add"), () => edit(), "rsi-btn-primary");
    add.dataset.action = "add-http-server";
    const refresh = button("", async () => {
      controls.disabled = true;
      try {
        if (status) {
          notice.textContent = t("mcp.checking");
          const ready = await refreshTools(null);
          if (scope.aborted) return;
          notice.textContent = t(ready ? "mcp.refreshed" : "mcp.failure");
        } else {
          notice.textContent = t("plugin.state.loading");
          const next = await readStatus(scope);
          if (scope.aborted) return;
          status = next;
          notice.textContent = statusNote();
          readiness();
        }
      } catch (error) {
        showError(error);
      } finally {
        controls.disabled = false;
      }
      if (doc.activeElement === doc.body) (refresh.hidden ? add : refresh).focus();
    });
    const files = element("input");
    files.type = "file";
    files.accept = ".toml,.json";
    files.multiple = true;
    files.hidden = true;
    const importer = button(t("mcp.import"), () => files.click());
    importer.title = "Codex (config.toml), Claude Code (.claude.json)";
    files.onchange = () => {
      if (!files.files?.length || scope.aborted) return;
      controls.disabled = true;
      notice.textContent = t("plugin.state.loading");
      const reader = new Worker("/assets/mcp-import.js");
      const stop = () => reader.terminate();
      scope.addEventListener("abort", stop);
      function finish(message: Review | {error: string}) {
        stop();
        scope.removeEventListener("abort", stop);
        if (scope.aborted) return;
        controls.disabled = false;
        if ("error" in message) {
          notice.textContent = t(message.error === "limit" ? "mcp.importLimit" : "mcp.importInvalid");
        } else if (review(message)) return;
        importer.focus();
      }
      reader.onmessage = event => finish(event.data);
      reader.onerror = () => finish({error: "invalid"});
      reader.postMessage([...files.files]);
      files.value = "";
    };
    actions.append(add, importer, files, refresh);
    controls.replaceChildren(actions);
    const badges: [HttpServer, HTMLElement][] = [];

    function readiness() {
      const ready = new Set<string>();
      if (status && !status.settings_pending) {
        for (const item of status.servers) if (item.ready) ready.add(item.id);
      }
      for (const [server, badge] of badges) {
        badge.hidden = !!server.enabled && !status;
        if (badge.hidden) continue;
        const state = !server.enabled ? "disabled" : status?.settings_pending ? "waiting"
          : ready.has(server.id) ? "ready" : "notReady";
        badge.textContent = t("mcp." + state);
        badge.classList.toggle("is-ok", state === "ready");
      }
      refresh.textContent = t(status ? "mcp.refreshAll" : "mcp.retryStatus");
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
      if (server.transport.oauth) {
        accounts.push(mountAccount(row, slots, "mcp:" + server.id, t("mcp.oauth"), (section, signal) =>
          oauthEditor(section, mux, signal, server, () => refreshTools(server.id))));
      } else if (server.transport.credential) {
        accounts.push(mountAccount(row, slots, "mcp:" + server.id, t("mcp.bearer"), (section, signal) =>
          credentialEditor(section, mux, signal, server)));
      }
      controls.append(row);
    }
    readiness();
    return {target, importer};
  }

  function review({candidates, skipped, unreadable}: Review) {
    const saved = new Map(current.value.servers.map(item => [item.id, item.transport.url]));
    const choices = candidates.filter(item => saved.get(item.id) !== item.url);
    const notes = [];
    if (unreadable) notes.push(t("mcp.importInvalid"));
    if (skipped) notes.push(t("mcp.skipped"));
    if (!choices.length && candidates.length) notes.push(t("mcp.imported"));
    notice.textContent = notes.join(" ");
    if (!choices.length) {
      if (!notes.length) notice.textContent = t("mcp.importEmpty");
      return false;
    }
    leaveList();
    const group = element("fieldset", "", "rsi-plugin-form");
    group.append(element("legend", t("mcp.review")), element("p", t("mcp.importHint"), "rsi-muted-note"));
    const selected = new Map<string, HTMLInputElement>();
    const limit = 64 - saved.size;
    const warning = element("span", t("mcp.pickLimit", {count: limit}));
    warning.setAttribute("role", "status");
    const submit = button("", () => {
      const next: HttpServer[] = Array.from(selected, ([id, input]) => ({
        id, enabled: true, tools: [], resource_templates: false,
        transport: {kind: "streamable_http", url: input.value},
      }));
      void save([...current.value.servers, ...next], next[0]?.id);
    }, "rsi-btn-primary");
    function update() {
      warning.hidden = selected.size <= limit;
      submit.disabled = !selected.size || !warning.hidden;
      submit.textContent = t("mcp.importSelected", {count: selected.size});
    }
    for (const {id, url, codex, project, disabled} of choices) {
      const {row, input} = field("candidate", "", "checkbox");
      const info = element("span", "", "rsi-mcp-choice");
      const labels = [codex ? "Codex" : "Claude Code"];
      if (project) labels.push(t("mcp.project"));
      if (disabled) labels.push(t("mcp.disabled"));
      if (saved.has(id)) {
        input.disabled = true;
        labels.push(t("mcp.conflict"));
      } else if (!project && !disabled && !url.includes("?") && !selected.has(id)) {
        input.checked = true;
        selected.set(id, input);
      }
      input.value = url;
      input.onchange = () => {
        if (input.checked) {
          const previous = selected.get(id);
          if (previous) previous.checked = false;
          selected.set(id, input);
        } else selected.delete(id);
        update();
      };
      info.append(element("strong", id), element("bdi", url), element("small", labels.join(" · ")));
      row.append(info);
      group.append(row);
    }
    update();
    const actions = element("div", "", "rsi-inline-row rsi-mcp-actions");
    const cancel = button(t("common.cancel"), () => list().importer.focus());
    actions.append(submit, cancel, warning);
    group.append(actions);
    controls.replaceChildren(group);
    (group.querySelector<HTMLInputElement>("input:enabled") ?? cancel).focus();
    return true;
  }

  async function save(servers: HttpServer[], targetId?: string) {
    let target;
    controls.disabled = true;
    notice.textContent = t("pluginSettings.saving");
    try {
      current = await changeSettings<Servers>(mux, "rsi.mcp", current, { servers }, signal);
      if (signal.aborted) return;
      status = { servers: status?.servers ?? [], settings_pending: true };
      target = list(t("mcp.saved"), targetId).target;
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

    const choices = element("fieldset", "", "rsi-plugin-form");
    choices.append(element("legend", t("mcp.tools")), element("p", t("mcp.toolHint"), "rsi-muted-note"));
    function appendTool(tool: string, checked: boolean) {
      const option = field("tool", tool, "checkbox");
      option.input.value = tool;
      option.input.checked = checked;
      choices.append(option.row);
    }
    if (server) {
      const saved = new Set(server.tools);
      for (const name of saved) appendTool(name, true);
      const verified = status?.servers.find(item => item.id === server.id);
      for (const tool of verified?.tools ?? []) {
        if (!saved.has(tool.name)) appendTool(tool.name, false);
      }
    }
    const actions = element("div", "", "rsi-inline-row");
    const submit = element("button", t("preset.save"), "rsi-btn rsi-btn-primary");
    submit.type = "submit";
    actions.append(submit, button(t("common.cancel"), () => {
      list("", server?.id).target.focus();
    }));
    form.append(choices, actions);
    form.addEventListener("submit", event => {
      event.preventDefault();
      const id = name.input.value;
      const next: HttpServer = {
        id, enabled: enabled.input.checked, resource_templates: templates.input.checked,
        tools: Array.from(choices.querySelectorAll<HTMLInputElement>("input:checked"), input => input.value),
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
  return {dismiss, dispose() { lifetime.abort(); leaveList(); }};
}
