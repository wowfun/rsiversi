import { icon } from "../primitives/icon.ts";
import { pluginControls } from "./plugin-controls.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import { t } from "../kernel/i18n.ts";
import type { MuxClient } from "../kernel/mux-client.ts";
import { probeServer, readServers, refreshServers, saveServers, type Change, type Server,
  type Servers, type Status, type StdioServer } from "../models/mcp-servers.ts";
import { sameConfigurationValue } from "../models/setup-store.ts";
import { connectorDetail, oauthEditor } from "./plugin-connectors.ts";
import { mountAccount, settingsError } from "./plugin-configuration.ts";
import { confirmStdio, serverFields } from "./plugin-server-editor.ts";
import { importServers } from "./plugin-server-import.ts";

interface Rail {
  host:HTMLElement;
  update(servers:Server[], selected?:string):void;
  showingServers():boolean;
  select(id?:string):void;
  error(message:string):void;
  back():void;
}

export function mountMcpSettings(panel:HTMLElement, mux:MuxClient, slots:SlotRegistry, rail:Rail) {
  const lifetime = new AbortController();
  const {signal} = lifetime;
  const doc = panel.ownerDocument;
  const {element,button,field,requestButton} = pluginControls(doc);
  const status = element("p","","rsi-mcp-status");
  status.setAttribute("role","status");
  const body = element("div","","rsi-plugin-detail-body");
  const title = element("h2");
  title.tabIndex = -1;
  const header = element("div","","rsi-plugin-hero");
  const heading = element("div","","rsi-plugin-heading");
  const description = element("p","","rsi-muted-note rsi-plugin-hero-desc");
  heading.append(title);
  header.append(heading,description);
  let refreshTarget: Server | null | undefined;
  const retry = button(t("browser.reload"), () => {
    if (refreshTarget === undefined) void reload();
    else void refresh(refreshTarget);
  });
  retry.hidden = true;
  const back = button(t("pluginSettings.back"), () => rail.back(), "rsi-btn-ghost rsi-plugin-back");
  back.prepend(icon(doc,"chevron-right"));
  panel.replaceChildren(back,header,status,retry,body);
  let snapshot:Servers|undefined;
  let active:string|undefined;
  let busy = false;
  let importButton:HTMLButtonElement|undefined;
  let acceptEnabled:((enabled:boolean)=>void)|undefined;
  let acceptRefresh:((updated?:Status)=>void)|undefined;
  let dismissAccount:(()=>void)|undefined;
  let detail = new AbortController();

  function message(text = "", output = status) {
    output.textContent = text;
    output.hidden = !text;
  }
  function setBusy(value:boolean) {
    busy = value;
    retry.ariaDisabled = value ? "true" : null;
    if (importButton) importButton.ariaDisabled = retry.ariaDisabled;
  }
  function failed(error:unknown) {
    const text = settingsError(error,active === undefined ? "mcp.refreshChanged" : undefined);
    if (!signal.aborted) offerReload(text);
    return text;
  }
  function offerReload(text:string, output = status) {
    message(text,output);
    if (retry.previousSibling !== output) output.after(retry);
    refreshTarget = undefined;
    retry.textContent = t("browser.reload");
    retry.hidden = false;
    if (panel.closest("[hidden]")) rail.error(text);
  }
  function dismiss() {
    dismissAccount?.();
    for (const password of body.querySelectorAll<HTMLInputElement>('input[type="password"]')) password.value = "";
    panel.querySelector("dialog")?.close();
  }
  function reset(label:string, explanation:string) {
    importButton = undefined;
    acceptEnabled = undefined;
    acceptRefresh = undefined;
    refreshTarget = undefined;
    detail.abort();
    detail = new AbortController();
    dismiss();
    dismissAccount = undefined;
    title.textContent = label;
    description.textContent = explanation;
    body.replaceChildren();
    if (snapshot) {
      retry.hidden = true;
      if (retry.parentElement !== panel) status.after(retry);
      message();
    }
  }
  function show(id?:string, focus = true) {
    active = id;
    const server = id ? snapshot?.servers.find(s => s.id === id) : undefined;
    if (id && !server) active = undefined;
    rail.select(active);
    if (!snapshot) reset(t(id === "" ? "mcp.addServer" : "plugins.connectors"),"");
    else if (active === undefined) overview(snapshot);
    else edit(snapshot,server);
    if (focus) title.focus();
  }
  async function reload() {
    if (busy) return;
    setBusy(true);
    message(t("plugin.state.loading"));
    try {
      const current = await readServers(mux,signal);
      if (signal.aborted) return;
      snapshot = current;
      rail.update(current.servers,active);
      if (rail.showingServers()) {
        show(active,doc.activeElement === retry || body.contains(doc.activeElement));
      } else {
        retry.hidden = true;
        message();
      }
    } catch (error) {failed(error);}
    finally {setBusy(false);}
  }
  function offerRefresh(server:Server|null) {
    refreshTarget = server;
    retry.textContent = server ? t("mcp.refreshServer",{name:server.id}) : t("mcp.refreshAll");
    retry.hidden = false;
  }
  function canRefreshHttp(current:Servers) {
    return current.status.settings_pending || current.status.servers.some(row => row.transport === "http" && row.enabled);
  }
  async function refreshStatus(server:Server|null, scope:AbortSignal, current = snapshot) {
    if (!current) return false;
    const result = await refreshServers(mux, server, current.version, scope);
    if (scope.aborted || !result || snapshot !== current) return false;
    if (result === "changed") {
      offerReload(t("mcp.refreshChanged"));
      return false;
    }
    current.status = result.status;
    acceptRefresh?.(result.status.settings_pending ? undefined : result.observed);
    return true;
  }
  async function refresh(server:Server|null) {
    if (busy || !snapshot || signal.aborted) return;
    const current = snapshot;
    const scope = detail.signal;
    setBusy(true);
    try {
      if (server?.transport.kind === "stdio" &&
          !await confirmStdio(panel,server as StdioServer,scope,"refresh")) return;
      message(t("mcp.checking"));
      const ready = await refreshStatus(server,scope,current);
      if (scope.aborted || refreshTarget === undefined) return;
      if (!ready || snapshot.status.settings_pending) {
        message(t(ready ? "mcp.pending" : "mcp.failure"));
        return;
      }
      message(t("mcp.refreshed"));
      if (active === undefined && rail.showingServers() && canRefreshHttp(snapshot)) {
        offerRefresh(null);
      } else {
        if (doc.activeElement === retry) title.focus({preventScroll:true});
        retry.hidden = true;
      }
    } catch (error) {
      if (!scope.aborted) failed(error);
    } finally {setBusy(false);}
  }
  function reconcileDraft(previous:Servers, saved:Servers, switched?:string) {
    if (previous.version.scope_id !== saved.version.scope_id || previous.can_manage_stdio !== saved.can_manage_stdio) return false;
    if (active === "") return true;
    const before = previous.servers.find(row => row.id === active);
    const current = saved.servers.find(row => row.id === active);
    // Only the enable flag has an independent control. Never bind a draft to a replacement.
    if (!before || !current || !sameConfigurationValue({...before,enabled:current.enabled},current)) return false;
    if (active === switched || current.enabled !== before.enabled) acceptEnabled?.(current.enabled);
    return true;
  }
  async function save(change:Change, toggle?:HTMLButtonElement) {
    if (!snapshot || busy || signal.aborted) return;
    setBusy(true);
    const origin = detail;
    const previous = snapshot;
    message(t("pluginSettings.saving"));
    try {
      const {saved,state,retained} = await saveServers(mux,previous.version,change,signal);
      if (signal.aborted) return;
      snapshot = saved;
      if (toggle && change.action === "upsert" && state !== "reconciled") {
        // A list action commits just the switch. Replacing the editor loses its draft.
        const actual = saved.servers.find(server => server.id === change.server.id);
        if (actual) toggle.setAttribute("aria-checked",String(actual.enabled));
        if (active === change.server.id && actual) acceptEnabled?.(actual.enabled);
        if (active === undefined && rail.showingServers()) overview(saved);
      } else {
        if (!toggle && detail === origin && change.action === "upsert" && active === "") active = change.server.id;
        if (change.action === "remove" && change.id === active) active = undefined;
        rail.update(saved.servers,active);
        if (rail.showingServers()) {
          const edited = change.action === "upsert" ? change.server.id : undefined;
          if (active === undefined || (!toggle && active === edited) ||
              (state === "reconciled" && !reconcileDraft(previous,saved,edited))) {
            show(active,doc.activeElement === doc.body || body.contains(doc.activeElement));
          }
        }
      }
      const review = state === "applied" && saved.status.settings_pending;
      const text = t(review ? "mcp.savedChanged" : "mcp."+state) + (retained ? " "+t("mcp.retained") : "");
      if (review) return offerReload(text);
      message(text);
      if (state === "failed" || state === "pending_reload" || saved.status.settings_pending) {
        const enabled = change.action === "upsert" && saved.servers.find(row=>row.id===change.server.id && row.enabled);
        offerRefresh(enabled || null);
      } else if (active !== undefined) retry.hidden = true;
    } finally {setBusy(false);}
  }

  function overview(current:Servers) {
    reset(t("plugins.connectors"),t("pluginSettings.mcp.hint"));
    const actions = element("div","","rsi-inline-row");
    const add = button(t("mcp.addServer"), () => show(""),"rsi-btn-primary");
    add.dataset.action = "add-mcp-server";
    actions.append(add);
    if (current.can_manage_stdio) {
      importButton = button(t("mcp.import"), () => {
        if (busy) return;
        const scope = detail.signal;
        importServers(panel,mux,scope,current.servers,servers =>
          save({action:"import",servers}).catch(error => {if (!scope.aborted) return failed(error);}));
      });
      importButton.ariaDisabled = retry.ariaDisabled;
      actions.append(importButton);
    }
    body.append(actions);
    if (current.status.settings_pending) message(t("mcp.pending"));
    if (canRefreshHttp(current)) offerRefresh(null);
    const badges = new Map<string, HTMLElement>();
    for (const server of current.servers) {
      const item = button(server.id, () => show(server.id),"rsi-btn-ghost rsi-mcp-server");
      const badge = element("span",server.enabled ? "" : t("mcp.disabled"),"rsi-pill");
      if (server.enabled) badges.set(server.id,badge);
      item.append(badge);
      body.append(item);
    }
    acceptRefresh = () => {
      if (current.status.settings_pending) {
        for (const badge of badges.values()) badge.hidden = true;
        return;
      }
      const ready = new Set<string>();
      for (const row of current.status.servers) if (row.ready) ready.add(row.id);
      for (const [id,badge] of badges) {
        badge.hidden = false;
        const label = t(ready.has(id) ? "mcp.ready" : "mcp.notReady");
        if (badge.textContent !== label) badge.textContent = label;
      }
    };
    acceptRefresh();
  }

  async function toggle(id:string, control:HTMLButtonElement) {
    if (busy || signal.aborted) return;
    const server = snapshot?.servers.find(row=>row.id===id);
    if (!server) return;
    const next = {...server,enabled:!server.enabled};
    const confirm = next.enabled && next.transport.kind === "stdio";
    control.setAttribute("aria-disabled","true");
    try {
      if (confirm && !await confirmStdio(rail.host,next as StdioServer,signal)) return;
      await save({action:"upsert",server:next,confirm_stdio:confirm},control);
    } catch (error) {failed(error);}
    finally {control.removeAttribute("aria-disabled");}
  }

  function edit(current:Servers, server?:Server) {
    reset(server?.id ?? t("mcp.addServer"),t(server ? "mcp."+server.transport.kind : "mcp.createHelp"));
    const scope = detail.signal;
    const form = element("form","","rsi-mcp-form");
    const inputs = element("fieldset","","rsi-plugin-form");
    const footer = element("footer","","rsi-inline-row");
    const submit = element("button",t("settings.save"),"rsi-btn rsi-btn-primary");
    submit.type = "submit";
    submit.disabled = !!server;
    const test = requestButton(t("mcp.test"),verify);
    test.dataset.action = "probe-mcp";
    test.disabled = !server?.enabled;
    const result = element("p","","rsi-mcp-status");
    result.setAttribute("role","status");
    result.tabIndex = -1;
    let probe:AbortController|undefined;
    function resetProbe(text = "") {
      probe?.abort();
      if (retry.parentElement === footer) {
        retry.hidden = true;
        status.after(retry);
      }
      message(text,result);
    }
    const dirty = () => {
      if (!submit.disabled) return;
      submit.disabled = false;
      test.disabled = true;
      resetProbe();
    };
    form.oninput = dirty;
    const fields = serverFields(inputs,server,current.can_manage_stdio,dirty);
    const tools = element("fieldset","","rsi-mcp-tools");
    tools.append(element("legend",t("mcp.tools")),element("p",t("mcp.toolHint"),"rsi-muted-note"));
    const selected = new Set(server?.tools);
    function choices(known?:Status) {
      const names = new Set([...selected,...(known?.tools.map(tool=>tool.name) ?? [])]);
      for (const input of tools.querySelectorAll<HTMLInputElement>("input")) {
        if (!names.delete(input.value) && !input.checked) input.parentElement!.remove();
      }
      for (const name of names) {
        const option = field("tool",name,"checkbox");
        option.input.value = name;
        option.input.checked = selected.has(name);
        tools.append(option.row);
      }
      tools.hidden = !tools.querySelector("input");
    }
    const observed = server?.enabled && !current.status.settings_pending
      ? current.status.servers.find(row=>row.id===server.id) : undefined;
    choices(observed);
    acceptRefresh = updated => { if (updated && updated.id === server?.id) choices(updated); };
    inputs.append(tools);
    footer.append(button(t("common.cancel"),()=>show()),submit);
    let updateAccount: ((enabled:boolean) => void) | undefined;
    let savedEnabled = server?.enabled ?? false;
    if (server) {
      acceptEnabled = enabled => {
        resetProbe();
        savedEnabled = enabled;
        updateAccount?.(enabled);
        fields.enabled.checked = enabled;
        test.disabled = !enabled || !submit.disabled;
      };
      const remove = button(t("mcp.removeItem"), () => {
        const cancel = button(t("common.cancel"),() => {confirm.remove();remove.hidden=false;remove.focus();});
        const confirm = element("div","","rsi-inline-row");
        confirm.append(element("span",t("mcp.remove",{name:server.id})),cancel,
          button(t("mcp.confirm"),()=>void save({action:"remove",id:server.id}).catch(failed),"rsi-btn-danger"));
        remove.hidden=true;
        footer.after(confirm);
        cancel.focus();
      },"rsi-btn-ghost");
      footer.prepend(remove,test);
      footer.append(result);
    }
    form.append(inputs,footer);
    body.append(form);
    if (server?.transport.kind === "streamable_http" && server.transport.oauth) {
      const transport = server.transport;
      dismissAccount = mountAccount(body,slots,"mcp:"+server.id,t("mcp.oauth"),(host,signal)=>{
        const saved = {...server, transport, enabled:savedEnabled};
        updateAccount = oauthEditor(host,mux,signal,saved,()=>refreshStatus(saved,signal));
        signal.addEventListener("abort", () => { updateAccount = undefined; }, {once:true});
      });
    }

    async function verify() {
      const saved = snapshot;
      if (!server || !saved || test.disabled || busy || scope.aborted) return;
      resetProbe(t("mcp.checking"));
      probe = new AbortController();
      const signal = AbortSignal.any([scope,probe.signal]);
      const isCurrent = () => !signal.aborted && !busy && snapshot === saved;
      try {
        const observed = await probeServer(mux,server,saved.version,signal);
        if (!isCurrent()) return;
        if (observed) {
          choices(observed);
          const count = observed.tools.length;
          message(t(count === 1 ? "mcp.testedOne" : "mcp.tested",{count}),result);
        } else message(t("mcp.failure"),result);
      } catch (error) { if (isCurrent()) offerReload(settingsError(error),result); }
      finally {
        probe = undefined;
        if (!isCurrent()) message("",result);
        else if (doc.activeElement === test) footer.scrollIntoView({block:"nearest"});
      }
    }

    form.onsubmit = async event => {
      event.preventDefault();
      if (busy || scope.aborted) return;
      const draft = fields.draft(Array.from(tools.querySelectorAll<HTMLInputElement>("input:checked"),input => input.value));
      if (!draft) return;
      const proposed = draft.server;
      if (!server && snapshot!.servers.some(row=>row.id===proposed.id)) {
        message(t("mcp.conflict"));fields.id.focus();return;
      }
      const secretNames = Object.keys(draft.secrets);
      const sameTransport = !secretNames.length && sameConfigurationValue(proposed.transport,server?.transport);
      if (server && sameTransport && proposed.enabled === savedEnabled &&
          proposed.resource_templates === server.resource_templates && sameConfigurationValue(proposed.tools,server.tools)) {
        message(t("mcp.unchanged"),result);
        submit.disabled = true;
        test.disabled = !savedEnabled;
        result.focus();
        return;
      }
      const confirm = proposed.transport.kind === "stdio" && proposed.enabled && (!savedEnabled || !sameTransport);
      if (confirm && !await confirmStdio(panel,proposed as StdioServer,scope,"save",secretNames)) return;
      inputs.disabled = submit.disabled = true;
      for (const password of form.querySelectorAll<HTMLInputElement>('input[type="password"]')) password.value = "";
      try {
        await save({action:"upsert",server:proposed,secrets:draft.secrets,confirm_stdio:confirm});
      } catch (error) {
        if (scope.aborted) return;
        inputs.disabled = submit.disabled = false;
        failed(error);
      }
    };
  }
  void reload();
  return {
    show, reload, toggle, dismiss,
    official(id:string, artwork:SVGSVGElement) {
      active = undefined;
      reset(t("plugins.connector."+id),t("plugins.officialConnector"));
      connectorDetail(body,mux,detail.signal,id,artwork,()=>show(""));
      title.focus();
    },
    dispose() {lifetime.abort();detail.abort();dismiss();},
  };
}
