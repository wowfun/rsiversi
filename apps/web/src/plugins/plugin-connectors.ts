import { t } from "../kernel/i18n.ts";
import { pluginControls, reviewPackage } from "./plugin-controls.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { connectorCredential, mcp, type HttpServer } from "../models/mcp-servers.ts";
import { credentialStatus } from "../models/setup-store.ts";
import { packageOffer, installPackage } from "../models/package-market.ts";
import { settingsError } from "./plugin-configuration.ts";

interface Attempt { server: string; request_nonce: string }
type Outcome = "connected" | "denied" | "changed" | "revoked" | "expired" | "cancelled" | "unavailable";

export function oauthEditor(section: HTMLElement, mux: MuxClient, signal: AbortSignal, server: HttpServer,
    refreshTools: () => Promise<boolean>) {
  const doc = section.ownerDocument;
  const {button: action} = pluginControls(doc);
  function button(key: string, run: () => void, style = "") {
    return action(t(key), run, style);
  }
  function showError(error: unknown, notice: HTMLElement) {
    const code = error instanceof MuxCallError ? (error.detail as { code?: string })?.code : undefined;
    notice.textContent = t(code === "unauthorized" ? "connector.revoked"
      : code === "capacity" ? "connector.busy" : "connector.unavailable");
  }

  const { id } = server;
  const notice = doc.createElement("p");
  notice.setAttribute("role", "status");
  const actions = doc.createElement("div");
  actions.className = "rsi-inline-row";
  let pending: Attempt | undefined;
  let configured = false;
  const refreshAction = button("mcp.refresh", refresh, "rsi-btn-primary");
  function acceptEnabled(enabled:boolean) {
    refreshAction.disabled = refreshAction.hidden = !enabled;
  }
  acceptEnabled(server.enabled);

  function focusAction() {
    if (doc.activeElement === doc.body) actions.querySelector<HTMLElement>("a, button:enabled")?.focus();
  }
  function controls() {
    if (!configured) {
      actions.replaceChildren(button("connector.start", connect, "rsi-btn-primary"));
      return;
    }
    actions.replaceChildren(refreshAction, button("connector.reconnect", connect), button("connector.disconnect", confirmRemoval));
  }
  async function refresh() {
    notice.textContent = t("connector.checking");
    actions.replaceChildren();
    try {
      const ready = await refreshTools();
      if (signal.aborted) return;
      notice.textContent = t(ready ? "mcp.refreshed" : "connector.checkFailed");
      controls();
      focusAction();
    } catch (error) {
      retry(error);
    }
  }
  function confirmRemoval() {
    notice.textContent = t("connector.remove", { name: id });
    const cancel = button("common.cancel", () => {
      notice.textContent = t("connector.saved");
      controls();
      actions.querySelector<HTMLButtonElement>("button:last-child")?.focus();
    });
    actions.replaceChildren(cancel, button("connector.confirm", async () => {
      actions.replaceChildren();
      try {
        await connectorCredential(mux, "credential-unset", server, signal);
        if (signal.aborted) return;
        configured = false;
        notice.textContent = t("connector.missing");
        controls();
        focusAction();
      } catch (error) {
        retry(error);
      }
    }, "rsi-btn-danger"));
    cancel.focus();
  }
  function retry(error: unknown) {
    if (signal.aborted) return;
    showError(error, notice);
    actions.replaceChildren(button("tasks.refresh", read));
    focusAction();
  }
  async function read() {
    notice.textContent = t("plugin.state.loading");
    actions.replaceChildren();
    try {
      const current = credentialStatus(await connectorCredential(mux, "credential-status", server, signal));
      if (signal.aborted) return;
      if (!current) throw new Error("Invalid connector credential status");
      configured = current.availability.kind === "configured";
      notice.textContent = t(configured ? "connector.saved"
        : current.availability.kind === "missing" ? "connector.missing" : "connector.unavailable");
      if (current.editable) controls();
    } catch (error) {
      retry(error);
    }
  }
  function stop() {
    const request = pending;
    pending = undefined;
    if (request) void mcp(mux, "oauth-cancel", request).catch(() => {});
  }
  async function connect() {
    const bytes = crypto.getRandomValues(new Uint8Array(16));
    const request = { server: id, request_nonce: Array.from(bytes, byte => byte.toString(16).padStart(2, "0")).join("") };
    notice.textContent = t("plugin.state.loading");
    actions.replaceChildren();
    try {
      const { authorization_url } = await mcp<{authorization_url: string}>(mux, "oauth-start", request);
      pending = request;
      if (signal.aborted) return stop();
      const link = doc.createElement("a");
      link.className = "rsi-btn rsi-btn-primary";
      link.href = authorization_url;
      link.rel = "noopener noreferrer";
      link.target = "_blank";
      link.textContent = t("connector.signIn", { site: new URL(authorization_url).host });
      notice.textContent = t("connector.waiting");
      actions.append(link, button("common.cancel", () => {
        actions.replaceChildren();
        stop();
      }));
      focusAction();
      const result = await mcp<{status: Outcome}>(mux, "oauth-wait", request, signal);
      pending = undefined;
      if (signal.aborted) return;
      notice.textContent = t(result.status === "connected" && refreshAction.disabled
        ? "connector.saved" : "connector." + result.status);
      if (result.status === "connected") configured = true;
      if (["revoked", "unavailable", "changed"].includes(result.status)) {
        actions.replaceChildren(button("tasks.refresh", read));
      } else controls();
      focusAction();
    } catch (error) {
      stop();
      retry(error);
    }
  }
  signal.addEventListener("abort", stop, { once: true });
  section.append(notice, actions);
  void read();
  return acceptEnabled;
}

/** Resolve by package identity only after the operator chooses Review. */
export function connectorDetail(host:HTMLElement, mux:MuxClient, signal:AbortSignal,
    id:string, artwork:SVGSVGElement, addServer:()=>void) {
  const {element,button} = pluginControls(host.ownerDocument);
  const title = t("plugins.connector."+id);
  const hero = element("div","","rsi-connector-detail");
  const preview = element("div","","rsi-connector-preview");
  preview.append(artwork);
  const subtitle = element("p",t("plugins.connectorHelp."+id),"rsi-muted-note");
  const notice = element("p");
  notice.setAttribute("role","status");
  const review = button(t("card.review"),()=>void open(),"rsi-btn-primary");
  const setup = button(t("mcp.addServer"),addServer);
  const controls = element("div","","rsi-inline-row");
  controls.append(review,setup);
  hero.append(preview,subtitle,controls,notice);
  host.append(hero);
  async function open() {
    review.disabled = true;
    notice.textContent = t("market.resolving");
    try {
      const name = "rsi.connector."+id.replace(/[A-Z]/g,letter=>"-"+letter.toLowerCase());
      const offer = await packageOffer(mux,name,signal);
      if (signal.aborted) return;
      if (!offer) { notice.textContent = t("plugins.connectorUnavailable",{name:title});return; }
      if (offer.item.selected === offer.item.digest) {
        notice.textContent = t("market.installed",{name:title});
        return;
      }
      const plan = await reviewPackage(host,mux,signal,offer.item,offer.listing,offer.item.selected);
      if (!plan || !("operation_id" in plan)) {notice.textContent = "";return;}
      const installed = await installPackage(mux,plan,signal);
      if (!signal.aborted) notice.textContent = t(installed ? "market.installed" : "market.failed",{name:title});
    } catch (error) {
      if (!signal.aborted) notice.textContent = settingsError(error);
    } finally {review.disabled = false;}
  }
}
