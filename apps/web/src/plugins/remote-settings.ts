import type { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import { getClientInfo } from "../kernel/device-info.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { DEVICE_API } from "../kernel/wire-contracts.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";
import { icon } from "../primitives/icon.ts";

type Invitation = { id: number; label: string; remaining_ms: number } & (
  | { status: "waiting"; code: string }
  | { status: "pending"; confirmation: string }
  | { status: "saving" | "approved" | "cancelled" | "expired" | "exhausted" | "revoked" }
);
interface Listener { id: number; origin: string; invitation: Invitation | null; requests: Invitation[] }
interface Presence {
  name: string | null;
  major: number | null;
  platform: string | null;
  form_factor: string | null;
  since_ms: number;
  secure: boolean;
}
interface Device { id: string; label: string; browser?: Presence }
interface Snapshot { listeners: Listener[]; devices: Device[] }
const path = `/api/v2/${DEVICE_API}/browser-pairing/`;

function drawCode(doc: Document, link: string) {
  const canvas = doc.createElement("canvas");
  canvas.setAttribute("role", "img");
  canvas.setAttribute("aria-label", t("remote.qr"));
  canvas.hidden = true;
  void import("uqr").then(({ encode }) => {
    const { data, size } = encode(link, { border: 4 });
    const scale = Math.max(1, Math.floor(168 / size));
    canvas.width = canvas.height = size * scale;
    const context = canvas.getContext("2d");
    if (!context) return;
    context.fillStyle = "white";
    context.fillRect(0, 0, canvas.width, canvas.height);
    context.fillStyle = "black";
    for (const [y, row] of data.entries()) {
      for (const [x, black] of row.entries()) {
        if (black) context.fillRect(x * scale, y * scale, scale, scale);
      }
    }
    canvas.hidden = false;
  });
  return canvas;
}

function active(invitation: Invitation | null | undefined) {
  return invitation?.status === "waiting" || invitation?.status === "pending" || invitation?.status === "saving";
}

export function createRemoteSettingsSection(
  handles: InstalledWorkbenchComposition["handles"],
  mux: MuxClient,
  bridge: DesktopBridgeClient,
  shell: HTMLElement,
) {
  // Clipboard writes may finish after the settings modal has been removed.
  let latest: Promise<void> | undefined;
  let notice: HTMLElement | undefined;
  function moveNotice() {
    if (notice) shell.append(notice);
  }
  function dismiss() {
    notice?.parentElement?.removeEventListener("close", moveNotice);
    notice?.remove();
    notice = undefined;
  }
  async function copyInvitation(link: string, copy: HTMLButtonElement) {
    if (latest) return;
    copy.setAttribute("aria-busy", "true");
    const job = latest = bridge.copyText(link);
    let copied = false;
    try {
      await job;
      copy.parentElement?.querySelector("input")?.remove();
      copied = true;
    } catch {
      if (latest === job && copy.isConnected) {
        const row = copy.parentElement!;
        const field = row.querySelector("input") ?? row.ownerDocument.createElement("input");
        field.className = "rsi-input";
        field.setAttribute("aria-label", t("remote.link"));
        field.readOnly = true;
        field.value = link;
        row.prepend(field);
        field.focus();
        field.select();
      }
    } finally {
      copy.removeAttribute("aria-busy");
    }
    if (latest !== job) return;
    latest = undefined;
    showOutcome(copied);
  }
  function showOutcome(copied: boolean) {
    dismiss();
    const doc = shell.ownerDocument;
    const bar = notice = doc.createElement("div");
    bar.className = "rsi-pairing-notice";
    const feedback = doc.createElement("span");
    feedback.setAttribute("role", "status");
    const close = doc.createElement("button");
    close.type = "button";
    close.className = "rsi-btn-ghost";
    close.setAttribute("aria-label", t("settings.close"));
    close.append(icon(doc, "close"));
    close.onclick = () => {
      dismiss();
      const target = doc.querySelector<HTMLElement>('[data-action="copy-invitation"]') ??
        doc.querySelector<HTMLElement>('dialog[open] [aria-selected="true"]') ??
        shell.querySelector<HTMLElement>('.rsi-sidebar-footer [data-action="open-settings"]') ??
        shell.querySelector<HTMLElement>('[data-composer-input]');
      target?.focus();
    };
    bar.append(feedback, close);
    const dialog = doc.querySelector<HTMLDialogElement>("dialog.rsi-modal[open]");
    (dialog ?? shell).append(bar);
    dialog?.addEventListener("close", moveNotice, { once: true });
    feedback.textContent = t(copied ? "remote.linkCopied" : "remote.linkFailed");
  }
  function render(host: HTMLElement, ctx: { props?: unknown }) {
    const doc = host.ownerDocument;
    const {close} = ctx.props as {close(): void};
    const props = (valid: () => boolean) => ({close() { if (valid()) close(); }});
    const focusOnRemoval = () => doc.querySelector<HTMLElement>('[data-settings-tab="remote-connection"][aria-selected="true"]')?.focus();
    const mountFallback = (body: HTMLElement) => mountRemoteSettings(body, mux, bridge, copyInvitation);
    const body = doc.createElement("div");
    const after = doc.createElement("div");
    host.className = "rsi-remote-settings";
    host.append(body, after);
    const content = handles["settings.remoteConnection.content"];
    const release = content ? content.mountOutlet(body, {props, focusOnRemoval, mountFallback}).dispose : mountFallback(body);
    const extensions = handles["settings.remoteConnection.extensions"]?.mountOutlet(after, {props, focusOnRemoval});
    return () => {
      extensions?.dispose();
      release();
    };
  }
  return {
    render,
    dispose() {
      latest = undefined;
      dismiss();
    },
  };
}


function localDeviceName(doc: Document, isDesktop: boolean): string {
  const {browserName, platform} = getClientInfo(doc.defaultView?.navigator);
  const browser = isDesktop ? t("remote.localDesktop") : browserName ?? t("remote.localBrowser");
  return platform ? t("remote.browserOnPlatform", { browser, platform }) : browser;
}

function renderCaution(box: HTMLElement, doc: Document, message: string) {
  box.replaceChildren();
  box.hidden = !message;
  if (!message) return;
  const [first, ...steps] = message.split("\n").map(line => line.trim()).filter(Boolean);
  if (!first) return;
  const glyph = doc.createElement("span");
  glyph.className = "rsi-remote-caution-icon";
  glyph.setAttribute("aria-hidden", "true");
  glyph.append(icon(doc, "alert", "medium"));
  const body = doc.createElement("div");
  body.className = "rsi-remote-caution-body";
  const lead = doc.createElement("p");
  lead.textContent = first;
  body.append(lead);
  if (steps.length > 0) {
    const list = doc.createElement("ol");
    for (const step of steps) {
      const li = doc.createElement("li");
      li.textContent = step.replace(/^\d+\.\s*/, "");
      list.append(li);
    }
    body.append(list);
  }
  box.append(glyph, body);
}

function mountRemoteSettings(host: HTMLElement, mux: MuxClient, bridge: DesktopBridgeClient,
  copyInvitation: (link: string, button: HTMLButtonElement) => Promise<void>) {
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
    btn.onclick = () => { if (host.contains(btn)) run(); };
    return btn;
  }

  const section = element("section", "", "rsi-remote");
  const title = element("h3", t("remote.title"), "rsi-settings-title");
  title.tabIndex = -1;
  const refresh = button("remote.refresh", () => {
    title.focus();
    observe();
  });
  const notice = element("p");
  notice.setAttribute("role", "status");
  const controls = element("fieldset");
  controls.setAttribute("aria-label", t("remote.title"));
  const hint = element("div", "", "rsi-remote-hint");
  hint.setAttribute("role", "note");
  hint.hidden = true;
  const address = element("section", "", "rsi-remote-card");
  const endpointWrap = element("div", "", "rsi-remote-link-preview");
  const endpoint = element("code");
  endpointWrap.append(endpoint);
  const origins = element("select", "", "rsi-select");
  origins.setAttribute("aria-label", t("remote.address"));
  const addressRow = element("div", "", "rsi-remote-address");
  addressRow.append(endpointWrap, origins);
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
  const invite = button("remote.invite", () => {
    if (selected) void request("invite", { listener: selected.id });
  });
  invite.dataset.action = "create-qr";
  addressRow.append(invite);
  const pairing = element("section", "", "rsi-remote-card");
  const pairDesc = element("p", t("remote.pairDescription"), "rsi-remote-pair-desc");
  const applicants = element("div", "", "rsi-remote-requests");
  const approvedOnly = element("div", "", "rsi-remote-hint");
  renderCaution(approvedOnly, doc, t("remote.pending"));
  approvedOnly.hidden = true;
  const risk = element("div", "", "rsi-remote-hint");
  renderCaution(risk, doc, t("remote.shareRisk"));
  const offer = element("div");
  const countdown = element("span");
  const devices = element("ul");
  devices.setAttribute("aria-label", t("remote.devices"));
  const local = element("li");
  const owner = element("div", "", "rsi-remote-owner");
  const identity = element("div");
  const ownerName = element("span", localDeviceName(doc, bridge.isDesktop), "rsi-remote-device-name");
  const ownerLive = element("span", t("remote.online"), "rsi-remote-presence");
  ownerLive.dataset.live = "true";
  const ownerCurrent = element("span", t("remote.ownerLabel"), "rsi-remote-current");
  const ownerSince = element("time");
  identity.append(ownerName, ownerLive, ownerCurrent, ownerSince);
  owner.append(icon(doc, bridge.isDesktop ? "system" : "globe"), identity);
  local.append(owner);
  devices.append(local);
  const guidance = element("p");
  guidance.setAttribute("role", "status");
  address.append(guidance, risk, offer);
  pairing.append(element("h4", t("remote.pair")), pairDesc, approvedOnly, applicants);
  controls.append(hint, address, pairing, element("h4", t("remote.devices")), devices);
  section.append(title, notice, controls);
  host.append(section);

  let selected: Listener | undefined;
  let timer: number | undefined;
  let received = 0;
  let unsubscribe: (() => void) | undefined;
  let current: AbortController | undefined;
  let listeners: Listener[] = [];
  const rows = new Map<string, ReturnType<typeof deviceRow>>();
  let clock: Intl.DateTimeFormat | undefined;

  function since(start: number) {
    clock ??= new Intl.DateTimeFormat(localeStore.getSnapshot(), {dateStyle:"short", timeStyle:"short"});
    return t("remote.since", {time:clock.format(start)});
  }

  function deviceRow({ id, label, browser }: Device) {
    const item = element("li", "", "rsi-remote-row");
    const info = element("div", label);
    const suffix = id.slice(-8);
    const state = element("small");
    const detail = element("small");
    info.append(state, detail);
    const revoke = button("remote.revoke", () => {
      const confirm = button("remote.confirm", () => {
        void request("revoke", { id });
        item.replaceChildren(info, revoke);
      }, "rsi-btn-danger");
      const cancel = button("common.cancel", () => {
        item.replaceChildren(info, revoke);
        revoke.focus();
      });
      item.replaceChildren(info, cancel, confirm);
      cancel.focus();
    });
    revoke.setAttribute("aria-label", t("remote.revokeNamed", { label: label + " " + suffix }));
    item.append(info, revoke);
    devices.append(item);
    return { item, state, detail, suffix, since: browser?.since_ms };
  }

  function renderDevices(records: Device[]) {
    for (const record of records) {
      const peer = record.browser;
      let row = rows.get(record.id);
      if (!row) {
        row = deviceRow(record);
        rows.set(record.id, row);
      } else if (row.since === peer?.since_ms) {
        continue;
      }
      row.since = peer?.since_ms;
      row.state.dataset.connected = String(!!peer);
      if (!peer) {
        row.state.textContent = t("remote.noBrowser");
        row.detail.textContent = row.suffix;
        continue;
      }
      row.state.textContent = [
        t("remote.connected"), [peer.name, peer.major].filter(Boolean).join(" "), peer.platform,
        peer.form_factor && t("remote." + peer.form_factor),
      ].filter(Boolean).join(" · ");
      row.detail.textContent = [since(peer.since_ms),
        peer.secure ? "HTTPS" : "HTTP", row.suffix].join(" · ");
    }
    if (rows.size === records.length) return;
    const keep = new Set(records.map(record => record.id));
    for (const [id, row] of rows) {
      if (keep.has(id)) continue;
      if (row.item.contains(doc.activeElement)) title.focus();
      row.item.remove();
      rows.delete(id);
    }
  }

  function comparison(listener: number, id: number, code: string) {
    const approve = button("remote.approve", () =>
      request("decide", { listener, invitation:id, decision:{kind:"approve", confirmation:code} }), "rsi-btn-primary");
    const deny = button("remote.deny", () =>
      request("decide", { listener, invitation:id, decision:{kind:"cancel"} }));
    const actions = element("div", "", "rsi-remote-row");
    actions.append(approve, deny);
    return actions;
  }

  const pending = new Map<number, HTMLElement>();
  function renderRequests() {
    const keep = new Set<number>();
    for (const listener of listeners) {
      for (const item of listener.requests) {
        if (item.status !== "pending") continue;
        keep.add(item.id);
        if (pending.has(item.id)) continue;
        const row = element("div");
        row.dataset.state = "requested";
        const code = element("strong", item.confirmation);
        code.setAttribute("role", "group");
        code.setAttribute("aria-label", t("remote.comparison"));
        row.append(element("b", item.label), code, comparison(listener.id, item.id, item.confirmation));
        pending.set(item.id, row);
        applicants.append(row);
      }
    }
    for (const [id, row] of pending) {
      if (keep.has(id)) continue;
      if (row.contains(doc.activeElement)) title.focus();
      row.remove();
      pending.delete(id);
    }
    approvedOnly.hidden = !pending.size;
  }

  function renderInvitation(listener: Listener | undefined) {
    const next = listener?.invitation;
    const previous = selected?.invitation;
    const same = selected?.id === listener?.id && previous?.id === next?.id && previous?.status === next?.status;
    selected = listener;
    countdownTick();
    if (same && (listener || address.hidden)) return;
    guidance.textContent = next ? t("remote." + next.status, { label: next.label }) : "";
    risk.hidden = next?.status !== "waiting";
    address.hidden = pairing.hidden = !listener;
    renderCaution(hint, doc, !listener ? t("remote.empty") :
      /\/{2}(?:localhost|127\.[\d.]+|\[::1\])(?::|$)/.test(listener.origin) ? t("remote.loopback") :
      listener.origin.startsWith("http:") ? t("remote.httpRisk") : "");
    const restore = offer.contains(doc.activeElement) || invite === doc.activeElement;
    invite.hidden = !listener || active(next);
    offer.replaceChildren();
    offer.dataset.state = next?.status ?? "";
    if (!listener || !next) return;
    if (next.status !== "pending" && next.status !== "waiting") {
      if (restore) (invite.hidden ? title : invite).focus();
      return;
    }

    const pending = next.status === "pending";
    const body = element("div");
    const number = element("strong", pending ? next.confirmation : next.code);
    number.setAttribute("role", "group");
    number.setAttribute("aria-label", t(pending ? "remote.comparison" : "remote.code"));
    if (pending) {
      body.append(element("b", next.label), number, countdown, comparison(listener.id, next.id, next.confirmation));
    } else {
      const link = listener.origin + "/#rsi-pair=" + next.code;
      offer.append(drawCode(doc, link));
      const actions = element("div", "", "rsi-remote-row");
      const copy = button("remote.copyLink", () => copyInvitation(link, copy), "rsi-btn-primary");
      copy.dataset.action = "copy-invitation";
      actions.append(copy, button("remote.cancel", () =>
        request("decide", { listener:listener.id, invitation:next.id, decision:{kind:"cancel"} })));
      body.append(number, countdown, actions);
    }
    offer.append(body);
    if (restore) body.querySelector<HTMLButtonElement>("button:last-child")?.focus();
  }

  function countdownTick() {
    window.clearTimeout(timer);
    const invite = selected?.invitation;
    if (doc.hidden || !invite || (invite.status !== "pending" && invite.status !== "waiting")) return;
    const left = invite.remaining_ms - (performance.now() - received);
    const seconds = Math.max(0, Math.ceil(left / 1000));
    const time = Math.floor(seconds / 60) + ":" + String(seconds % 60).padStart(2, "0");
    countdown.textContent = t("remote.expire", { time });
    if (left > 0) timer = window.setTimeout(countdownTick, Math.min(1000, left));
  }

  function render(result: Snapshot) {
    received = performance.now();
    if (controls.hidden) notice.textContent = "";
    controls.hidden = false;
    controls.disabled = !!current;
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
      endpointWrap.hidden = multiple;
      if (multiple) {
        origins.replaceChildren(...listeners.map(row => new Option(row.origin, String(row.id))));
        origins.value = String(listener.id);
      } else {
        endpoint.textContent = endpoint.title = listener.origin;
      }
    }
    renderDevices(result.devices);
    renderRequests();
    renderInvitation(listener);
  }

  function unavailable(error?: MuxCallError) {
    window.clearTimeout(timer);
    unsubscribe = undefined;
    const restore = section.contains(doc.activeElement);
    const denied = (error?.detail as {code?: string})?.code === "unauthorized";
    controls.disabled = controls.hidden = true;
    offer.replaceChildren();
    selected = undefined;
    listeners = [];
    notice.textContent = t(denied ? "remote.owner" : "remote.unavailable");
    if (denied) refresh.remove();
    else notice.after(refresh);
    if (restore) (denied ? title : refresh).focus();
  }

  function observe() {
    unsubscribe?.();
    if (doc.activeElement === refresh) title.focus();
    refresh.remove();
    controls.hidden = true;
    notice.textContent = t("remote.loading");
    if (!mux.connected) return unavailable();
    const opened = mux.connectedSince;
    ownerSince.hidden = opened === undefined;
    if (opened !== undefined) {
      ownerSince.dateTime = new Date(opened).toISOString();
      ownerSince.textContent = since(opened);
    }
    unsubscribe = mux.subscribe<Snapshot>(path + "observe/1/stream", null, {
      onItem: render, onError: unavailable, onEnd: unavailable,
    });
  }

  async function request(action: "invite" | "decide" | "revoke", input: object) {
    const job = new AbortController();
    current = job;
    const invitation = doc.activeElement === invite || offer.contains(doc.activeElement);
    if (controls.contains(doc.activeElement)) title.focus({ preventScroll: invitation });
    controls.disabled = refresh.disabled = true;
    refresh.remove();
    notice.textContent = "";
    try {
      await mux.call(path + action + "/1/mutation", input, job.signal);
    } catch {
      if (job.signal.aborted || !unsubscribe) return;
      notice.textContent = t("remote.unknown");
      notice.after(refresh);
    } finally {
      current = undefined;
      controls.disabled = !unsubscribe;
      refresh.disabled = false;
      if (doc.activeElement === title) {
        if (refresh.isConnected) refresh.focus();
        else if (invitation && !controls.hidden) {
          (offer.querySelector<HTMLButtonElement>("button:last-child") ?? (invite.hidden ? title : invite)).focus();
        }
      }
    }
  }

  origins.onchange = () => renderInvitation(listeners.find(row => row.id === Number(origins.value)));
  doc.addEventListener("visibilitychange", countdownTick);
  observe();
  const offStatus = mux.onStatusChange(connected => {
    if (connected && !unsubscribe) observe();
  });
  return () => {
    offStatus();
    origins.onchange = null;
    window.clearTimeout(timer);
    unsubscribe?.();
    current?.abort();
    doc.removeEventListener("visibilitychange", countdownTick);
  };
}
