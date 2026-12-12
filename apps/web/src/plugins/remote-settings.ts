import { encode } from "uqr";
import type { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import { t } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import { icon } from "../primitives/icon.ts";

type Invitation = { id: number; label: string; remaining_ms: number } & (
  | { status: "waiting"; code: string }
  | { status: "pending"; confirmation: string }
  | { status: "saving" | "approved" | "cancelled" | "expired" | "exhausted" | "revoked" }
);
interface Listener { id: number; origin: string; invitation: Invitation | null }
interface Device { id: string; label: string }
interface Snapshot { listeners: Listener[]; devices?: Device[] }
const path = "/api/v2/rsi-api-device-api/4/browser-pairing/";

function drawCode(doc: Document, origin: string, invitation: Invitation & { status: "waiting" }) {
  const { data, size } = encode(origin + "/#rsi-pair=" + invitation.code, { border: 4 });
  const canvas = doc.createElement("canvas");
  canvas.setAttribute("role", "img");
  canvas.setAttribute("aria-label", t("remote.qr", { label: invitation.label }));
  const scale = Math.max(1, Math.floor(168 / size));
  canvas.width = canvas.height = size * scale;
  const context = canvas.getContext("2d")!;
  context.fillStyle = "white";
  context.fillRect(0, 0, canvas.width, canvas.height);
  context.fillStyle = "black";
  for (const [y, row] of data.entries()) {
    for (const [x, black] of row.entries()) {
      if (black) context.fillRect(x * scale, y * scale, scale, scale);
    }
  }
  return canvas;
}

function active(invitation: Invitation | null | undefined) {
  return invitation?.status === "waiting" || invitation?.status === "pending" || invitation?.status === "saving";
}

export function registerRemoteSettings(slots: SlotRegistry, mux: MuxClient, bridge: DesktopBridgeClient) {
  return slots.forGeneration("rsi.remote", "rsi.remote").register({
    slot: "settings.section", id: "remote", order: 30, title: t("remote.title"),
    render: host => mountRemoteSettings(host, mux, bridge),
  });
}

function mountRemoteSettings(host: HTMLElement, mux: MuxClient, bridge: DesktopBridgeClient) {
  const doc = host.ownerDocument;
  function element<K extends keyof HTMLElementTagNameMap>(tag: K, text = "", className = "") {
    const el = doc.createElement(tag);
    if (text) el.textContent = text;
    if (className) el.className = className;
    return el;
  }
  function button(key: string, run: () => void, style = "") {
    const btn = element("button", t(key), "rsi-btn " + style);
    btn.type = "button";
    btn.onclick = run;
    return btn;
  }

  const section = element("section", "", "rsi-remote");
  const header = element("div", "", "rsi-remote-row");
  const refresh = button("remote.refresh", () => request(), "rsi-btn-ghost");
  refresh.title = refresh.textContent!;
  refresh.setAttribute("aria-label", refresh.title);
  refresh.replaceChildren(icon(doc, "refresh-sm"));
  header.append(element("h3", t("remote.title"), "rsi-settings-title"), refresh);
  const notice = element("p", t("remote.loading"));
  notice.setAttribute("role", "status");
  const controls = element("fieldset");
  controls.setAttribute("aria-label", t("remote.title"));
  controls.hidden = true;
  const hint = element("p", "", "rsi-remote-hint");
  hint.setAttribute("role", "note");
  const address = element("section", "", "rsi-remote-card");
  const endpoint = element("code");
  const origins = element("select", "", "rsi-select");
  origins.setAttribute("aria-label", t("remote.address"));
  const addressRow = element("div", "", "rsi-remote-address");
  addressRow.append(endpoint, origins);
  address.append(element("h4", t("remote.address")), addressRow);
  const outcome = element("p");
  outcome.setAttribute("role", "status");
  if (bridge.isDesktop || doc.defaultView?.navigator.clipboard) {
    const copy = button("remote.copy", async () => {
      const origin = selected!.origin;
      let message;
      try {
        await bridge.copyText(origin);
        message = t("remote.copied");
      } catch {
        message = t("remote.copyFailed");
      }
      if (doc.activeElement === copy && selected?.origin === origin) outcome.textContent = message;
    });
    copy.onblur = () => { outcome.textContent = ""; };
    addressRow.append(copy);
    address.append(outcome);
  }
  const pairing = element("section", "", "rsi-remote-card");
  const form = element("form", "", "rsi-remote-row");
  const label = element("label", t("remote.label"));
  const name = element("input", "", "rsi-input");
  name.autocomplete = "off";
  name.placeholder = t("remote.example");
  name.required = true;
  label.append(name);
  const invite = element("button", t("remote.invite"), "rsi-btn rsi-btn-primary");
  form.append(label, invite);
  const offer = element("div");
  const countdown = element("span");
  const devices = element("ul");
  const local = element("li");
  const owner = element("div", "", "rsi-remote-owner");
  owner.append(icon(doc, "system"), t(bridge.isDesktop ? "remote.localDesktop" : "remote.localBrowser"),
    element("span", t("remote.ownerLabel")));
  const empty = element("p", t("remote.none"));
  local.append(owner, empty);
  const guidance = element("p");
  guidance.setAttribute("role", "status");
  pairing.append(element("h4", t("remote.pair")), guidance, offer, form);
  controls.append(hint, address, pairing, element("h4", t("remote.devices")), devices);
  section.append(header, notice, controls);
  host.append(section);

  let selected: Listener | undefined;
  let timer: number | undefined;
  let current: AbortController | undefined;
  let listeners: Listener[] = [];

  function renderDevices(rows: Device[]) {
    devices.replaceChildren(local);
    empty.hidden = rows.length > 0;
    for (const row of rows) {
      const item = element("li", "", "rsi-remote-row");
      const info = element("div", row.label);
      const suffix = row.id.slice(-8);
      info.append(element("small", suffix));
      const revoke = button("remote.revoke", () => {
        const confirm = button("remote.confirm", () => request("revoke", { id: row.id }), "rsi-btn-danger");
        const cancel = button("common.cancel", () => {
          item.replaceChildren(info, revoke);
          revoke.focus();
        });
        item.replaceChildren(info, cancel, confirm);
        cancel.focus();
      });
      revoke.setAttribute("aria-label", t("remote.revokeNamed", { label: row.label + " " + suffix }));
      item.append(info, revoke);
      devices.append(item);
    }
  }

  function renderInvitation(listener: Listener | undefined) {
    const next = listener?.invitation;
    const previous = selected?.invitation;
    const same = selected?.id === listener?.id && previous?.id === next?.id && previous?.status === next?.status;
    selected = listener;
    if (next && active(next)) {
      const seconds = Math.ceil(next.remaining_ms / 1000);
      const time = Math.floor(seconds / 60) + ":" + String(seconds % 60).padStart(2, "0");
      countdown.textContent = t("remote.expire", { time });
    }
    if (same && (listener || address.hidden)) return;
    guidance.textContent = next ? t("remote." + next.status, { label: next.label }) : "";
    address.hidden = pairing.hidden = !listener;
    hint.textContent = !listener ? t("remote.empty") :
      /\/{2}(?:localhost|127\.[\d.]+|\[::1\])(?::|$)/.test(listener.origin) ? t("remote.loopback") : "";
    form.hidden = !listener || active(next);
    const restore = offer.contains(doc.activeElement);
    offer.replaceChildren();
    offer.dataset.state = next?.status ?? "";
    if (!listener || !next) return;
    if (next.status !== "pending" && next.status !== "waiting") {
      if (restore) name.focus();
      return;
    }

    const pending = next.status === "pending";
    const body = element("div");
    const number = element("strong", pending ? next.confirmation : next.code);
    number.setAttribute("role", "group");
    number.setAttribute("aria-label", t(pending ? "remote.comparison" : "remote.code"));
    const actions = element("div", "", "rsi-remote-row");
    const decide = (decision: { kind: "cancel" } | { kind: "approve"; confirmation: string }) =>
      request("decide", { listener: listener.id, invitation: next.id, decision });
    const cancel = button("remote.cancel", () => decide({ kind: "cancel" }));
    if (pending) {
      actions.append(button("remote.approve", () => decide({ kind: "approve", confirmation: next.confirmation }), "rsi-btn-primary"));
    } else {
      offer.append(drawCode(doc, listener.origin, next));
    }
    actions.append(cancel);
    body.append(element("b", next.label), number, countdown, actions);
    offer.append(body);
    if (restore) cancel.focus();
  }

  function schedule() {
    window.clearTimeout(timer);
    if (!doc.hidden && active(selected?.invitation)) {
      timer = window.setTimeout(() => request("status", {}), 2000);
    }
  }

  async function request(action: "status" | "invite" | "decide" | "revoke" = "status", input: object = { devices: true }) {
    window.clearTimeout(timer);
    current?.abort();
    const job = new AbortController();
    current = job;
    const write = action !== "status";
    if (write) controls.disabled = refresh.disabled = true;
    try {
      const route = path + action + (write ? "/1/mutation" : "/1/read");
      const result = await mux.call<Snapshot>(route, input, job.signal);
      if (job.signal.aborted) return;
      controls.disabled = refresh.disabled = controls.hidden = false;
      if (notice.textContent) notice.textContent = "";
      const changed = listeners.length !== result.listeners.length ||
        result.listeners.some((row, index) => row.id !== listeners[index]!.id);
      listeners = result.listeners;
      const listener = listeners.find(row => row.id === selected?.id)
        ?? listeners.find(row => active(row.invitation))
        ?? listeners.find(row => row.origin.startsWith("https://"))
        ?? listeners[0];
      if (listener && changed) {
        outcome.textContent = "";
        const multiple = listeners.length > 1;
        origins.hidden = !multiple;
        endpoint.hidden = multiple;
        if (multiple) {
          origins.replaceChildren(...listeners.map(row => new Option(row.origin, String(row.id))));
          origins.value = String(listener.id);
        } else {
          endpoint.textContent = listener.origin;
        }
      }
      if (result.devices) renderDevices(result.devices);
      if (action === "invite") name.value = "";
      renderInvitation(listener);
      if (write) (offer.querySelector<HTMLButtonElement>("button:last-child") ?? (form.hidden ? refresh : name)).focus();
      schedule();
    } catch (error) {
      if (job.signal.aborted) return;
      controls.disabled = refresh.disabled = false;
      const code = error instanceof MuxCallError ? (error.detail as { code?: string })?.code : undefined;
      if (code === "unauthorized") {
        controls.hidden = refresh.hidden = true;
        notice.textContent = t("remote.owner");
      } else if (action === "invite" && code === "invalid") {
        notice.textContent = t("remote.invalid");
        name.focus();
      } else {
        notice.textContent = t(write ? "remote.unknown" : "remote.unavailable");
        controls.disabled = true;
        refresh.focus();
      }
    } finally {
      if (current === job) current = undefined;
    }
  }

  form.onsubmit = event => {
    event.preventDefault();
    if (selected) void request("invite", { listener: selected.id, label: name.value.trim() });
  };
  origins.onchange = () => {
    current?.abort();
    current = undefined;
    renderInvitation(listeners.find(row => row.id === Number(origins.value)));
    schedule();
  };
  const onVisibility = () => {
    window.clearTimeout(timer);
    if (!doc.hidden && !current && !controls.disabled && active(selected?.invitation)) void request("status", {});
  };
  doc.addEventListener("visibilitychange", onVisibility);
  void request();
  return () => {
    window.clearTimeout(timer);
    current?.abort();
    doc.removeEventListener("visibilitychange", onVisibility);
  };
}
