import { t } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { pluginControls, mcp, type CredentialStatus, type HttpServer } from "./plugin-configuration.ts";

interface Attempt { server: string; request_nonce: string }
type Outcome = "connected" | "denied" | "changed" | "revoked" | "expired" | "cancelled" | "unavailable";

export function oauthEditor(doc: Document, mux: MuxClient, signal: AbortSignal, server: HttpServer,
    refreshTools: () => Promise<boolean>) {
  const { button: action, element } = pluginControls(doc);
  function button(key: string, run: () => void, style = "") {
    return action(t(key), run, style);
  }
  function showError(error: unknown, notice: HTMLElement) {
    const code = error instanceof MuxCallError ? (error.detail as { code?: string })?.code : undefined;
    notice.textContent = t(code === "unauthorized" ? "connector.revoked"
      : code === "capacity" ? "connector.busy" : "connector.unavailable");
  }

  const { id, transport } = server;
  const target = { server: id, reference: transport.credential };
  const section = element("details", "", "rsi-connector");
  const summary = element("summary", t("mcp.oauth"));
  const notice = doc.createElement("p");
  notice.setAttribute("role", "status");
  const actions = doc.createElement("div");
  actions.className = "rsi-inline-row";
  let pending: Attempt | undefined;
  let configured = false;

  function focusAction() {
    if (doc.activeElement === doc.body) actions.querySelector<HTMLElement>("a, button")?.focus();
  }
  function controls() {
    if (!configured) {
      actions.replaceChildren(button("connector.start", connect, "rsi-btn-primary"));
      return;
    }
    actions.replaceChildren(button("connector.reconnect", connect), button("connector.disconnect", confirmRemoval));
    if (server.enabled) actions.prepend(button("mcp.refresh", refresh, "rsi-btn-primary"));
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
        await mcp(mux, "credential-unset", target, signal);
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
      const current = await mcp<CredentialStatus>(mux, "credential-status", target, signal);
      if (signal.aborted) return;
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
      notice.textContent = t(result.status === "connected" && !server.enabled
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
  section.addEventListener("toggle", () => {
    if (section.open && !notice.textContent) void read();
  });
  signal.addEventListener("abort", stop, { once: true });
  section.append(summary, notice, actions);
  return section;
}
