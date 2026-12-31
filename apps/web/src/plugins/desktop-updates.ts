import type { DesktopRelease } from "../kernel/desktop-bridge.ts";
import { reviewPackage } from "./plugin-controls.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { installPackage, marketCall, selectedDigest, type Offer, type Selection, type Source } from "../models/package-market.ts";
import { icon } from "../primitives/icon.ts";
import type { DesktopUpdatePhase } from "./service-status.ts";

function sameSource(a: Source, b?: Source | null) {
  return a.name === b?.name && a.url === b.url && a.public_key === b.public_key;
}

/** One owner per managed Desktop document. The Host market owns the installation. */
export function desktopUpdates(mux: MuxClient, greeting: Promise<DesktopRelease | undefined>,
  showUpdate: (phase?: DesktopUpdatePhase) => void) {
  const owner = new AbortController();
  let release: DesktopRelease | undefined;
  let channel: Source | undefined;
  let sources: Source[] = [];
  let offer: { item: Offer; listing: { id:string; source:Source } } | undefined;
  let phase: DesktopUpdatePhase | undefined;
  let detail = "plugin.state.loading";
  let values: Record<string,string> | undefined;
  let draw: (() => void) | undefined;

  function status(message: string, state?: DesktopUpdatePhase, params?: Record<string,string>) {
    if (owner.signal.aborted) return;
    detail = message;
    values = params;
    phase = state;
    showUpdate(phase);
    draw?.();
  }

  function failed(error: unknown) {
    const issue = error instanceof MuxCallError ? error : undefined;
    const failure = issue?.detail as Record<string, string> | undefined;
    offer = undefined;
    status(failure?.kind ? "market." + failure.kind : phase === "installing" ? "market.unknown" : "market.failed",
      "failed", failure);
  }

  async function load(signal: AbortSignal) {
    release = await greeting;
    if (signal.aborted) return;
    if (!release || !release.package) {
      status(release ? "update.manual" : "update.unavailable");
      return;
    }
    try {
      const selection = await marketCall<Selection>(mux, "status", {}, signal);
      const selected = await selectedDigest(mux, release.package.name, signal, selection);
      if (signal.aborted) return;
      const {default_source: initial, sources:saved = []} = selection;
      sources = initial ? [initial, ...saved.filter(s => !sameSource(s, initial))] : saved;
      channel = sources.find(s => sameSource(s, channel)) ?? sources[0];
      if (selected && selected !== release.package.digest) {
        offer = undefined;
        status("update.reopen", "ready");
      } else if (!offer || selection.listing?.id !== offer.listing.id || !sameSource(offer.listing.source, channel)) {
        offer = undefined;
        status(channel ? "update.explain" : "update.noChannels");
      } else draw?.();
    } catch (error) {
      if (signal.aborted) return;
      channel = undefined;
      sources = [];
      failed(error);
    }
  }

  async function check() {
    if (!channel || !release?.package) return;
    status("update.status.checking", "checking");
    try {
      const {listing} = await marketCall<Selection>(mux, "discover", {source:channel}, owner.signal);
      const item = listing?.packages.find(entry => entry.name === release?.package?.name);
      if (!listing || !item) status("update.noPackage");
      else if (item.digest === item.selected) {
        if (item.digest === release.package.digest) status("update.current");
        else status("update.reopen", "ready");
      } else {
        offer = {item, listing:{id:listing.id, source:listing.source}};
        status("update.different", "available");
      }
    } catch (error) { failed(error); }
  }

  async function review(host: HTMLElement, signal: AbortSignal) {
    if (!offer) return;
    const {item,listing} = offer;
    try {
      if (signal.aborted) return;
      const plan = await reviewPackage(host, mux, signal, item, listing, item.selected, "update.scope");
      if (!plan || !("operation_id" in plan) || signal.aborted) return;
      offer = undefined;
      status("update.status.installing", "installing");
      if (await installPackage(mux, plan, owner.signal)) status("update.reopen", "ready");
      else status("market.failed", "failed");
    } catch (error) {
      if (!signal.aborted || phase === "installing") failed(error);
    }
  }

  function mount(host: HTMLElement) {
    const view = new AbortController();
    const doc = host.ownerDocument;
    const field = doc.createElement("div");
    field.className = "rsi-field rsi-desktop-update";
    field.id = "rsi-desktop-update";
    field.setAttribute("role", "group");
    field.tabIndex = -1;
    const text = doc.createElement("div");
    text.className = "rsi-field-text";
    const label = doc.createElement("label");
    const message = doc.createElement("small");
    label.id = "rsi-desktop-version";
    message.id = "rsi-desktop-update-message";
    field.setAttribute("aria-labelledby", label.id);
    field.setAttribute("aria-describedby", message.id);
    message.setAttribute("role", "status");
    text.append(label, message);
    const channels = doc.createElement("span");
    channels.className = "rsi-select-wrap";
    const select = doc.createElement("select");
    select.className = "rsi-select";
    select.id = label.htmlFor = "rsi-update-channel";
    channels.append(select, icon(doc, "chevron-down"));
    const action = doc.createElement("button");
    action.className = "rsi-btn";
    action.type = "button";
    action.dataset.action = "check-desktop-update";
    action.setAttribute("aria-describedby", message.id);
    field.append(text, channels, action);
    host.append(field);
    const busy = () => phase === "checking" || phase === "installing";
    let loading = !busy();
    let options: Source[] | undefined;
    draw = () => {
      label.textContent = release ? t("update.version", {version:release.version}) : t("update.channel");
      select.ariaLabel = t("update.channel");
      message.textContent = t(detail, values);
      message.dataset.outcome = phase ?? "";
      if (options !== sources) {
        options = sources;
        select.replaceChildren(...sources.map(source => {
          const option = doc.createElement("option");
          option.textContent = sources.some(other => other !== source && other.name === source.name)
            ? source.name + " · " + source.url + " · " + source.public_key.slice(0, 12) : source.name;
          option.title = source.url;
          return option;
        }));
      }
      select.selectedIndex = channel ? sources.indexOf(channel) : -1;
      select.title = channel?.url ?? "";
      select.disabled = loading || busy();
      channels.hidden = !channel || phase === "ready";
      action.hidden = channels.hidden && phase !== "failed";
      action.disabled = loading || busy();
      action.textContent = t(offer ? "update.review" : phase === "failed" ? "tasks.refresh" : "update.check");
    };
    select.onchange = () => {
      channel = sources[select.selectedIndex];
      offer = undefined;
      status("update.explain");
    };
    action.onclick = async () => {
      action.disabled = select.disabled = true;
      if (offer) await review(host, view.signal);
      else if (channel) await check();
      else await load(view.signal);
      if (!view.signal.aborted) draw?.();
    };
    draw();
    const stop = localeStore.subscribe(draw);
    if (loading) void load(view.signal).then(() => {
      loading = false;
      if (!view.signal.aborted) draw?.();
    });
    return () => {
      stop();
      draw = undefined;
      view.abort();
    };
  }

  return { mount, dispose() { owner.abort(); showUpdate(); } };
}
