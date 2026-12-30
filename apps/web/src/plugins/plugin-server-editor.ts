import { t } from "../kernel/i18n.ts";
import { pluginControls } from "./plugin-controls.ts";
import type { Environment, HttpServer, Server, StdioServer } from "../models/mcp-servers.ts";

export function confirmStdio(panel: HTMLElement, server: StdioServer, signal: AbortSignal,
    operation:"save"|"refresh" = "save", secretNames:string[] = []) {
  const {element, button} = pluginControls(panel.ownerDocument);
  const dialog = element("dialog", "", "rsi-dialog rsi-mcp-dialog");
  const title = element("h2", t("mcp.launch", {name:server.id}));
  title.id = "rsi-mcp-launch-title";
  dialog.setAttribute("aria-labelledby", title.id);
  const warning = element("p", t("mcp.risk"));
  warning.id = "rsi-mcp-launch-risk";
  dialog.setAttribute("aria-describedby", warning.id);
  const {program, arguments:argv, cwd, environment} = server.transport;
  const facts = element("dl");
  function fact(label:string, value:string) {
    facts.append(element("dt", t(label)), element("dd", value));
  }
  fact("mcp.program", program);
  fact("mcp.cwd", cwd);
  if (argv.length) fact("mcp.arguments", argv.map(arg => JSON.stringify(arg)).join(" "));
  const names = Object.keys(environment).concat(secretNames);
  if (names.length) fact("mcp.environment", names.join(", "));
  const actions = element("footer");
  const cancel = button(t("common.cancel"), () => dialog.close());
  actions.append(cancel, button(t(operation === "refresh" ? "mcp.refreshRun" : "mcp.trust"),
    () => dialog.close("allow"), "rsi-btn-primary"));
  dialog.append(title, warning, facts, actions);
  panel.append(dialog);
  const abort = () => dialog.close();
  signal.addEventListener("abort", abort, {once:true});
  dialog.showModal();
  cancel.focus();
  return new Promise<boolean>(resolve => {
    dialog.addEventListener("close", () => {
      signal.removeEventListener("abort", abort);
      dialog.remove();
      resolve(!signal.aborted && dialog.returnValue === "allow");
    }, {once:true});
  });
}

function selector(host:HTMLElement, key:string, labels:string[], selected:string) {
  const {element} = pluginControls(host.ownerDocument);
  const row = element("label", "", "rsi-plugin-field");
  const select = element("select", "", "rsi-input");
  select.name = key;
  for (const value of labels) {
    const option = element("option", t("mcp." + value));
    option.value = value;
    select.append(option);
  }
  select.value = selected;
  row.append(element("span",t("mcp." + key)), select);
  host.append(row);
  return select;
}

function httpFields(host:HTMLElement, stored?:HttpServer["transport"]) {
  const {element,field} = pluginControls(host.ownerDocument);
  const url = field("url", t("mcp.url"), "url");
  url.input.value = stored?.url ?? "";
  url.input.required = true;
  url.input.placeholder = "https://example.org/mcp";
  host.append(url.row);
  const method = selector(host, "authentication", ["none","bearer","oauth"],
    stored?.oauth ? "oauth" : stored?.credential ? "bearer" : "none");
  const token = field("secret", t("mcp.secret"), "password");
  token.input.autocomplete = "new-password";
  const oauth = element("fieldset", "", "rsi-plugin-form");
  const client = field("client_id", t("mcp.client"));
  const authorization = field("authorization_endpoint", t("mcp.authorization"), "url");
  const exchange = field("token_endpoint", t("mcp.token"), "url");
  const scope = field("scope", t("mcp.scope"));
  for (const item of [client, authorization, exchange, scope]) {
    item.input.value = stored?.oauth?.[item.input.name as keyof typeof stored.oauth] ?? "";
    item.input.required = item !== scope;
    oauth.append(item.row);
  }
  host.append(token.row, oauth);
  function update() {
    const canKeep = !!stored?.credential && !stored.oauth && stored.url === url.input.value.trim();
    token.row.hidden = token.input.disabled = method.value !== "bearer";
    token.input.required = !canKeep;
    token.input.placeholder = canKeep ? t("mcp.keepSecret") : "";
    if (token.input.disabled) token.input.value = "";
    oauth.hidden = oauth.disabled = method.value !== "oauth";
  }
  method.onchange = url.input.oninput = update;
  update();
  return (secrets:Record<string,string>):HttpServer["transport"] => {
    const endpoint:HttpServer["transport"] = {kind:"streamable_http", url:url.input.value.trim()};
    if (method.value === "bearer") {
      if (token.input.value) secrets.bearer = token.input.value;
      else if (stored?.credential) endpoint.credential = stored.credential;
    }
    if (method.value === "oauth") {
      endpoint.oauth = {client_id:client.input.value.trim(), authorization_endpoint:authorization.input.value.trim(),
        token_endpoint:exchange.input.value.trim()};
      if (scope.input.value.trim()) endpoint.oauth.scope = scope.input.value.trim();
      if (stored?.credential && stored.url === endpoint.url && stored.oauth?.client_id === endpoint.oauth.client_id &&
          stored.oauth.authorization_endpoint === endpoint.oauth.authorization_endpoint &&
          stored.oauth.token_endpoint === endpoint.oauth.token_endpoint && stored.oauth.scope === endpoint.oauth.scope) {
        endpoint.credential = stored.credential;
      }
    }
    return endpoint;
  };
}

function stdioFields(host:HTMLElement, dirty:()=>void, stored?:StdioServer["transport"]) {
  const {element,button,field} = pluginControls(host.ownerDocument);
  const program = field("program",t("mcp.program"));
  const cwd = field("cwd",t("mcp.cwd"));
  program.input.value = stored?.program ?? "";
  cwd.input.value = stored?.cwd ?? "";
  program.input.required = cwd.input.required = true;
  const args = element("div", "", "rsi-mcp-rows");
  const env = element("div", "", "rsi-mcp-rows");
  const argv = args.getElementsByTagName("input");
  const savedFields = new Set<() => void>();
  let sameCommand = true;
  function commandEdited() {
    if (!stored || !savedFields.size) return;
    const same = program.input.value === stored.program && cwd.input.value === stored.cwd &&
      argv.length === stored.arguments.length && stored.arguments.every((arg,i) => argv[i]!.value === arg);
    if (same === sameCommand) return;
    sameCommand = same;
    for (const update of savedFields) update();
  }
  const addArg = button(t("mcp.addArg"), () => { argument("").focus(); commandEdited(); dirty(); });
  const addVariable = button(t("mcp.addVariable"), () => { variable("").focus(); dirty(); });
  host.append(program.row, cwd.row, element("h3",t("mcp.arguments")), args, addArg,
    element("h3",t("mcp.environment")), env, addVariable);
  function remove(row:HTMLElement, focus:HTMLButtonElement, removed:()=>void) {
    return button(t("mcp.removeItem"), () => { row.remove(); removed(); focus.focus(); dirty(); }, "rsi-btn-ghost");
  }
  function argument(text:string) {
    const row = element("div", "", "rsi-mcp-pair");
    const input = element("input", "", "rsi-input");
    input.name = "argument";
    input.setAttribute("aria-label", t("mcp.argument"));
    input.value = text;
    row.append(input, remove(row,addArg,commandEdited));
    args.append(row);
    return input;
  }
  function variable(name:string, initial?:Environment) {
    const row = element("div", "", "rsi-mcp-pair");
    const key = element("input", "", "rsi-input");
    key.name = "variable";
    key.placeholder = t("mcp.key");
    key.setAttribute("aria-label", key.placeholder);
    key.value = name;
    key.required = true;
    const value = element("input", "", "rsi-input");
    value.name = "value";
    value.setAttribute("aria-label", t("mcp.value"));
    value.autocomplete = "new-password";
    const secret = field("private", t("mcp.private"), "checkbox");
    secret.input.checked = initial?.kind !== "literal";
    function update() {
      const saved = secret.input.checked && initial?.kind === "credential";
      const keep = saved && sameCommand && key.value === name;
      value.type = secret.input.checked ? "password" : "text";
      value.required = secret.input.checked && !keep;
      value.placeholder = t(keep ? "mcp.keepSecret" : saved ? "mcp.replaceSecret" : "mcp.value");
    }
    secret.input.onchange = () => { value.value = ""; update(); };
    key.oninput = () => { key.setCustomValidity(""); update(); };
    update();
    if (initial?.kind === "credential") savedFields.add(update);
    else if (initial) value.value = initial.value;
    row.append(key, value, secret.row, remove(row,addVariable,() => savedFields.delete(update)));
    env.append(row);
    return key;
  }
  for (const arg of stored?.arguments ?? []) argument(arg);
  for (const [key,value] of Object.entries(stored?.environment ?? {})) variable(key,value);
  if (savedFields.size) program.input.oninput = cwd.input.oninput = args.oninput = commandEdited;
  return (secrets:Record<string,string>):StdioServer["transport"] | undefined => {
    const environment:Record<string,Environment> = Object.create(null);
    for (const row of env.children) {
      const key = row.querySelector<HTMLInputElement>('[name="variable"]')!;
      if (key.value in environment || key.value in secrets) {
        key.setCustomValidity(t("mcp.duplicate"));
        key.reportValidity();
        return;
      }
      const value = row.querySelector<HTMLInputElement>('[name="value"]')!.value;
      if (!row.querySelector<HTMLInputElement>('[name="private"]')!.checked) environment[key.value] = {kind:"literal", value};
      else if (value) secrets[key.value] = value;
      else environment[key.value] = stored!.environment[key.value]!;
    }
    return {kind:"stdio", program:program.input.value, cwd:cwd.input.value, environment,
      arguments:Array.from(argv, input => input.value)};
  };
}

export function serverFields(host:HTMLElement, current:Server|undefined, canManageStdio:boolean, dirty:()=>void) {
  const {element,field} = pluginControls(host.ownerDocument);
  const id = field("id",t("mcp.id"));
  id.input.value = current?.id ?? "";
  id.input.required = true;
  id.input.pattern = "[a-zA-Z0-9._\\-]{1,64}";
  id.input.readOnly = !!current;
  const enable = field("enabled",t("mcp.enable"),"checkbox");
  let enabled = current?.enabled ?? false;
  enable.input.checked = enabled;
  const templates = field("resource_templates",t("mcp.templates"),"checkbox");
  templates.input.checked = current?.resource_templates ?? false;
  host.append(id.row);
  const transport = canManageStdio && !current ? selector(host, "transport", ["streamable_http","stdio"],"streamable_http") : null;
  const details = element("div","","rsi-plugin-form");
  host.append(details,enable.row,templates.row);
  let commandChanged = false;
  const changed = () => {commandChanged = true;dirty();};
  details.oninput = changed;
  function fields() {
    details.replaceChildren();
    const saved = current?.transport;
    return (saved?.kind ?? transport?.value) === "stdio"
      ? stdioFields(details,changed,saved?.kind === "stdio" ? saved : undefined)
      : httpFields(details,saved?.kind === "streamable_http" ? saved : undefined);
  }
  let read = fields();
  if (transport) transport.onchange = () => {read = fields();changed();};
  return {
    id:id.input,
    acceptEnabled(value:boolean) {
      enabled = enable.input.checked = value;
    },
    draft(tools:string[]) {
      const secrets:Record<string,string> = Object.create(null);
      const transport = read(secrets);
      if (!transport) return;
      const server = {id:id.input.value,enabled:enable.input.checked,resource_templates:templates.input.checked,
        tools, transport} as Server;
      const confirm = server.transport.kind === "stdio" && server.enabled && (!enabled || commandChanged);
      return {server,secrets,confirm};
    },
  };
}
