import { t } from "../kernel/i18n.ts";
import { pluginControls } from "./plugin-controls.ts";
import type { MuxClient } from "../kernel/mux-client.ts";
import { mcp, type Scan, type Server } from "../models/mcp-servers.ts";
import { settingsError } from "./plugin-configuration.ts";

const tools = {codex:"Codex",claude_code:"Claude Code",kimi_code:"Kimi Code",zcode:"ZCode",antigravity:"Antigravity"};
const absolute = (value:string) => /^(?:\/|[a-z]:[\\/]|\\\\)/i.test(value);

export function importServers(panel:HTMLElement, mux:MuxClient, signal:AbortSignal, current:Server[],
    save:(servers:Server[])=>Promise<void|string>) {
  const {element,button,field} = pluginControls(panel.ownerDocument);
  const dialog = element("dialog","","rsi-dialog rsi-mcp-dialog");
  dialog.dataset.mcpImport = "true";
  const heading = element("h2",t("mcp.review"));
  heading.id = "rsi-mcp-import-title";
  dialog.setAttribute("aria-labelledby",heading.id);
  const list = element("div","","rsi-mcp-scan");
  const content = element("fieldset");
  list.append(content);
  const notice = element("p", t("plugin.state.loading"));
  notice.setAttribute("role","status");
  const footer = element("footer");
  const cancel = button(t("common.cancel"), () => dialog.close());
  const confirm = button(t("mcp.importSelected",{count:0}), () => void commit(), "rsi-btn-primary");
  confirm.disabled = true;
  footer.append(cancel,confirm);
  dialog.append(heading,element("p",t("mcp.importHint"),"rsi-muted-note"),list,notice,footer);
  panel.append(dialog);
  const lifetime = new AbortController();
  const abort = () => dialog.close();
  signal.addEventListener("abort",abort,{once:true});
  dialog.addEventListener("close", () => {
    signal.removeEventListener("abort",abort);
    lifetime.abort();
    dialog.remove();
  }, {once:true});
  dialog.showModal();
  cancel.focus();

  const saved = new Set(current.map(s=>s.id));
  const selected = new Map<string,Server>();
  const limit = 64 - current.length;
  function review() {
    let invalid = false;
    for (const {transport} of selected.values()) {
      if (transport.kind === "stdio" && (!absolute(transport.program) || !absolute(transport.cwd))) {
        invalid = true;
        break;
      }
    }
    const warning = invalid ? t("mcp.absolute") : selected.size > limit ? t("mcp.pickLimit",{count:limit}) : "";
    if (notice.textContent !== warning) notice.textContent = warning;
    confirm.disabled = invalid || !selected.size || selected.size > limit;
  }

  function source(row:Scan) {
    const section = element("section");
    section.append(element("h3",tools[row.source]));
    if (row.state !== "read" || !row.candidates.length) section.append(element("p",
      t(row.state === "missing" ? "mcp.fileMissing" : row.state === "read" ? "mcp.importEmpty" : "mcp.importInvalid"),"rsi-muted-note"));
    for (const {server,disabled,project} of row.candidates) {
      const entry = element("div","","rsi-mcp-candidate");
      const {input:check,row:choice} = field(server.id,server.id,"checkbox");
      entry.append(choice);
      if (saved.has(server.id)) {
        check.disabled = true;
        entry.append(element("span",t("mcp.conflict"),"rsi-pill"));
      }
      if (project) entry.append(element("span",t("mcp.project"),"rsi-pill"));
      if (disabled) entry.append(element("span",t("mcp.disabled"),"rsi-pill"));
      const transport = server.transport;
      if (transport.kind === "streamable_http") entry.append(element("code",transport.url));
      else {
        entry.append(element("code",[transport.program,...transport.arguments.map(v=>JSON.stringify(v))].join(" ")));
        for (const key of ["program","cwd"] as const) {
          if (absolute(transport[key])) {
            if (key==="cwd") entry.append(element("small",transport.cwd));
            continue;
          }
          const {row,input} = field(key,t("mcp."+key));
          input.value = transport[key];
          input.disabled = true;
          input.oninput = () => {
            const previous = transport[key];
            transport[key] = input.value;
            if (absolute(previous) !== absolute(transport[key])) review();
          };
          entry.append(row);
        }
      }
      check.onchange = () => {
        if (check.checked) selected.set(server.id,server);
        else selected.delete(server.id);
        for (const path of entry.querySelectorAll<HTMLInputElement>('input[type=text]')) path.disabled = !check.checked;
        const peers = content.querySelectorAll<HTMLInputElement>(`input[type=checkbox][name="${CSS.escape(server.id)}"]`);
        for (const peer of peers) if (peer !== check) peer.disabled = check.checked;
        confirm.textContent = t("mcp.importSelected",{count:selected.size});
        review();
      };
      section.append(entry);
    }
    if (row.skipped) section.append(element("p",t("mcp.skipped"),"rsi-muted-note"));
    content.append(section);
  }

  async function commit() {
    confirm.disabled = content.disabled = true;
    const failure = await save([...selected.values()]);
    if (lifetime.signal.aborted) return;
    if (!failure) return dialog.close();
    confirm.disabled = content.disabled = false;
    notice.textContent = failure;
  }

  void mcp<Scan[]>(mux,"scan",{},lifetime.signal).then(scans=>{
    if (lifetime.signal.aborted) return;
    for (const row of scans) source(row);
    notice.textContent = scans.some(row => row.candidates.length) ? "" : t("mcp.importEmpty");
  },error=>{ if (!lifetime.signal.aborted) notice.textContent = settingsError(error); });
}
