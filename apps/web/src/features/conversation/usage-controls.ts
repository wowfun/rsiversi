import { localeStore, t } from "../../kernel/i18n.ts";
import type { SlotRegistry } from "../../kernel/slots.ts";
import type { PerformanceUsageMode } from "../../models/client-preferences.ts";
import { cacheHitPercent, isCount, outputSpeed, type SessionMetrics, type TokenCounts } from "../../models/usage.ts";
import { slotList } from "../../plugins/slot-list.ts";
import { icon } from "../../primitives/icon.ts";
import { formatTokenCount } from "./session-panel.ts";

type Reading = [string, number | string | null | undefined];
type Stat = "activity" | "usage";

function speedText(snapshot: SessionMetrics) {
  const speed = outputSpeed(snapshot.timing);
  if (speed === undefined) return "";
  return t("stats.rate", {rate: speed >= 10 ? Math.round(speed) : Math.round(speed * 10) / 10});
}

function cacheText(tokens: TokenCounts) {
  const percent = cacheHitPercent(tokens);
  return percent === undefined ? "" : t("stats.hit", {percent});
}

function tokenLabel(tokens: TokenCounts) {
  return t("stats.tokens", {count: formatTokenCount(tokens.input_tokens + tokens.output_tokens)});
}

function tokenRows(tokens: TokenCounts, places: 0 | 1 = 0): Reading[] {
  const hit = cacheHitPercent(tokens, places);
  return [
    [t("stats.total"), tokens.input_tokens + tokens.output_tokens],
    [t("sessionPanel.tokensInput"), tokens.input_tokens],
    [t("stats.cacheRead"), tokens.cache_read_tokens],
    [t("stats.cacheWrite"), tokens.cache_write_tokens],
    [t("sessionPanel.tokensOutput"), tokens.output_tokens],
    [t("sessionPanel.tokensReasoning"), tokens.reasoning_tokens],
    [t("stats.cacheRatio"), hit === undefined ? "" : `${hit}%`],
  ];
}

function activityRows(snapshot: SessionMetrics): Reading[] {
  const {timing, attempts, failedAttempts} = snapshot;
  const rows: Reading[] = [
    [t("stats.turnCount"), timing?.turns],
    [t("stats.attempts"), attempts],
    [t("stats.failed"), failedAttempts || undefined],
    [t("stats.speed"), speedText(snapshot)],
  ];
  if (timing && timing.timed_attempts > 0 && isCount(timing.model_ms)) {
    rows.push([t("stats.modelTime"), t("stats.ms", {n:timing.model_ms})]);
  }
  if (timing && timing.first_token_attempts > 0 && isCount(timing.first_token_ms)) {
    rows.push([t("stats.firstToken"), t("stats.ms", {n:Math.round(timing.first_token_ms / timing.first_token_attempts)})]);
  }
  return rows;
}

export function createUsageControls(doc: Document, slots: SlotRegistry, contextMeter: HTMLButtonElement) {
  const dock = doc.createElement("div");
  dock.className = "rsi-stat-dock";
  const popup = doc.createElement("section");
  popup.className = "rsi-stat-popup";
  popup.popover = "auto";
  popup.setAttribute("role", "dialog");
  let opener: HTMLButtonElement | undefined;
  popup.addEventListener("beforetoggle", event => {
    if ((event as ToggleEvent).newState === "closed") {
      opener?.setAttribute("aria-expanded", "false");
      opener = undefined;
      popup.replaceChildren();
    }
  });

  function dismiss() {
    const target = opener;
    popup.hidePopover();
    target?.focus({preventScroll:true});
  }

  function release(container: HTMLElement, fallback?: HTMLElement) {
    if (!opener || !container.contains(opener)) return;
    const restore = fallback && popup.contains(doc.activeElement);
    popup.hidePopover();
    if (restore) fallback.focus({preventScroll:true});
  }

  popup.onkeydown = event => {
    if (event.key !== "Escape") return;
    event.stopPropagation();
    event.preventDefault();
    dismiss();
  };

  function renderReadings(details: HTMLElement, rows: Reading[]) {
    details.replaceChildren();
    for (const [key, value] of rows) {
      if (typeof value === "number" ? !isCount(value) : !value) continue;
      const term = doc.createElement("dt");
      term.textContent = key;
      const count = doc.createElement("dd");
      count.textContent = value!.toLocaleString(locale);
      details.append(term, count);
    }
  }

  function bind(button: HTMLButtonElement, label: string, title: string, rows: () => Reading[]) {
    const description = title + " · " + label;
    button.type = "button";
    button.popoverTargetElement = popup;
    button.title = description;
    button.setAttribute("aria-label", description);
    button.setAttribute("aria-haspopup", "dialog");
    button.setAttribute("aria-expanded", String(button === opener));
    if (button === opener) renderReadings(popup.querySelector("dl")!, rows());
    button.onclick = () => {
      if (!button.isConnected || opener === button) return;
      if (opener) popup.hidePopover();
      const heading = doc.createElement("strong");
      heading.textContent = title;
      const close = doc.createElement("button");
      close.type = "button";
      close.autofocus = true;
      close.className = "rsi-btn-ghost";
      close.setAttribute("aria-label", t("surface.close"));
      close.append(icon(doc, "close"));
      close.onclick = dismiss;
      const details = doc.createElement("dl");
      renderReadings(details, rows());
      popup.replaceChildren(heading, close, details);
      popup.setAttribute("aria-label", title);
      opener = button;
      button.setAttribute("aria-expanded", "true");
    };
  }

  let session: string | null = null;
  let snapshot: SessionMetrics | null = null;
  let mode: PerformanceUsageMode = "detailed";
  let locale = localeStore.getSnapshot();
  const hosts = new Map<Stat, HTMLElement>();

  function showReading(id: Stat, host: HTMLElement) {
    const data = snapshot;
    const compact = mode === "compact";
    let label = "";
    if (data && id === "activity") {
      label = speedText(data);
      if (!compact && data.attempts && isCount(data.timing?.turns)) {
        const turns = t(data.timing.turns === 1 ? "stats.turn" : "stats.turns", {n:data.timing.turns});
        label = label ? turns + " · " + label : turns;
      }
    } else if (data?.tokens) {
      label = cacheText(data.tokens);
      if (!compact) label = label ? tokenLabel(data.tokens) + " · " + label : tokenLabel(data.tokens);
    }
    host.hidden = !label;
    if (!label || compact) {
      release(host);
      host.textContent = host.title = label;
      return;
    }
    let button = host.querySelector("button");
    if (!button) {
      button = doc.createElement("button");
      button.className = "rsi-stat";
      host.removeAttribute("title");
      host.replaceChildren(button);
    }
    button.textContent = label;
    if (id === "activity") bind(button, label, t("stats.activity"), () => activityRows(data!));
    else bind(button, label, t("stats.sessionUsage"), () => tokenRows(data!.tokens!));
  }

  const plugin = "rsi.chat.statistics";
  const slot = "conversation.composer.dock";
  const registrar = slots.forGeneration(plugin, plugin);
  const remove = (["activity", "usage", "context"] as const).map((id, order) => registrar.register({
    slot, id, order,
    render(host) {
      if (id === "context") {
        host.append(contextMeter);
        return;
      }
      hosts.set(id, host);
      showReading(id, host);
      return () => {
        release(host);
        hosts.delete(id);
      };
    },
  }));
  const show = slotList<string>(dock, slots, slot, (item, host) => {
    host.dataset.composerStat = item.id;
    return slots.mountContribution(item, host, `stat:${item.pluginId}:${item.id}`);
  }, {fallbackPlugin:plugin});

  return {
    dock, popup, release,
    turnButton(tokens: TokenCounts, turnNumber: number) {
      const label = tokenLabel(tokens);
      const button = doc.createElement("button");
      button.className = "rsi-message-action";
      button.dataset.action = "turn-usage";
      button.dataset.messageAction = "tokens";
      const amount = doc.createElement("span");
      amount.textContent = label;
      button.append(icon(doc, "tokens"), amount);
      bind(button, label, t("stats.turnUsage", {n:turnNumber}), () => tokenRows(tokens, 1));
      return button;
    },
    update(id: string | null, data: SessionMetrics | null, nextMode: PerformanceUsageMode) {
      const next = data?.sessionId === id ? data : null;
      const language = localeStore.getSnapshot();
      const moved = session !== id;
      const changed = nextMode !== mode || language !== locale;
      if (!moved && !changed && next === snapshot) return;
      if (opener && (moved || changed)) popup.hidePopover();
      session = id;
      snapshot = next;
      mode = nextMode;
      locale = language;
      if (moved) show(id ?? undefined);
      else for (const [key, host] of hosts) showReading(key, host);
    },
    dispose() {
      if (opener) popup.hidePopover();
      show(undefined);
      for (const dispose of remove) dispose();
    },
  };
}
