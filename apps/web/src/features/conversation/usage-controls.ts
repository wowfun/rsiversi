import { localeStore, t } from "../../kernel/i18n.ts";
import type { SlotRegistry } from "../../kernel/slots.ts";
import type { PerformanceUsageMode } from "../../models/client-preferences.ts";
import { cacheHit, isCount, outputSpeed, type SessionMetrics, type TokenCounts } from "../../models/usage.ts";
import { slotList } from "../../plugins/slot-list.ts";
import { icon } from "../../primitives/icon.ts";
import { formatTokenCount } from "./session-panel.ts";

type Reading = [string, number | string | null | undefined];
type Stat = "activity" | "usage";

function speedText(snapshot: SessionMetrics) {
  const speed = outputSpeed(snapshot.timing);
  return speed === undefined ? "" : t("stats.rate", {rate: speed.toFixed(1)});
}

function cacheText(tokens: TokenCounts) {
  const hit = cacheHit(tokens);
  return hit === undefined ? "" : t("stats.hit", {percent: hit.toFixed(1)});
}

function tokenLabel(tokens: TokenCounts) {
  return t("stats.tokens", {count: formatTokenCount(tokens.input_tokens + tokens.output_tokens)});
}

function tokenRows(tokens: TokenCounts): Reading[] {
  const hit = cacheHit(tokens);
  return [
    [t("stats.total"), tokens.input_tokens + tokens.output_tokens],
    [t("sessionPanel.tokensInput"), tokens.input_tokens],
    [t("stats.cacheRead"), tokens.cache_read_tokens],
    [t("stats.cacheWrite"), tokens.cache_write_tokens],
    [t("sessionPanel.tokensOutput"), tokens.output_tokens],
    [t("sessionPanel.tokensReasoning"), tokens.reasoning_tokens],
    [t("stats.cacheRatio"), hit === undefined ? "" : `${hit.toFixed(1)}%`],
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

  popup.onkeydown = event => {
    if (event.key !== "Escape") return;
    event.stopPropagation();
    event.preventDefault();
    dismiss();
  };

  function control(label: string, title: string, rows: () => Reading[], turn = false) {
    const button = doc.createElement("button");
    button.type = "button";
    const description = title + " · " + label;
    if (turn) {
      button.className = "rsi-message-action";
      button.dataset.action = "turn-usage";
      button.dataset.messageAction = "tokens";
      const amount = doc.createElement("span");
      amount.textContent = label;
      button.append(icon(doc, "tokens"), amount);
    } else {
      button.className = "rsi-stat";
      button.textContent = label;
    }
    button.title = description;
    button.setAttribute("aria-label", description);
    button.setAttribute("aria-haspopup", "dialog");
    button.setAttribute("aria-expanded", "false");
    button.onclick = () => {
      const same = opener === button;
      if (opener) popup.hidePopover();
      if (same) return;
      const heading = doc.createElement("strong");
      heading.textContent = title;
      const close = doc.createElement("button");
      close.type = "button";
      close.className = "rsi-btn-ghost";
      close.setAttribute("aria-label", t("surface.close"));
      close.append(icon(doc, "close"));
      close.onclick = dismiss;
      const details = doc.createElement("dl");
      for (const [key, value] of rows()) {
        if (typeof value === "number" ? !isCount(value) : !value) continue;
        const term = doc.createElement("dt");
        term.textContent = key;
        const count = doc.createElement("dd");
        count.textContent = value!.toLocaleString(localeStore.getSnapshot());
        details.append(term, count);
      }
      popup.replaceChildren(heading, close, details);
      popup.setAttribute("aria-label", title);
      const rect = button.getBoundingClientRect();
      popup.style.setProperty("--trigger-x", (rect.left + rect.width / 2) + "px");
      popup.style.setProperty("--trigger-y", rect.top + "px");
      popup.style.setProperty("--trigger-bottom", rect.bottom + "px");
      popup.classList.toggle("is-below", rect.top < doc.documentElement.clientHeight - rect.bottom);
      opener = button;
      button.setAttribute("aria-expanded", "true");
      popup.showPopover();
      close.focus({preventScroll:true});
    };
    return button;
  }

  let snapshot: SessionMetrics | null = null;
  let mode: PerformanceUsageMode = "detailed";
  let locale = localeStore.getSnapshot();
  const hosts = new Map<Stat, HTMLElement>();

  function showReading(id: Stat, host: HTMLElement) {
    host.replaceChildren();
    host.hidden = true;
    if (!snapshot) return;
    const data = snapshot;
    const compact = mode === "compact";
    let label: string;
    if (id === "activity") {
      label = speedText(data);
      if (!compact && data.attempts && isCount(data.timing?.turns)) {
        const turns = t(data.timing.turns === 1 ? "stats.turn" : "stats.turns", {n:data.timing.turns});
        label = label ? turns + " · " + label : turns;
      }
    } else {
      if (!data.tokens) return;
      label = cacheText(data.tokens);
      if (!compact) label = label ? tokenLabel(data.tokens) + " · " + label : tokenLabel(data.tokens);
    }
    if (!label) return;
    host.hidden = false;
    if (compact) {
      host.textContent = host.title = label;
    } else {
      host.removeAttribute("title");
      host.append(id === "activity"
        ? control(label, t("stats.activity"), () => activityRows(data))
        : control(label, t("stats.sessionUsage"), () => tokenRows(data.tokens!)));
    }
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
      return () => hosts.delete(id);
    },
  }));
  const show = slotList<string>(dock, slots, slot, (item, host) => {
    host.dataset.composerStat = item.id;
    return slots.mountContribution(item, host, `stat:${item.pluginId}:${item.id}`);
  }, "span", plugin);

  return {
    dock, popup,
    turnButton(tokens: TokenCounts, turnNumber: number) {
      return control(tokenLabel(tokens), t("stats.turnUsage", {n:turnNumber}), () => tokenRows(tokens), true);
    },
    update(id: string | null, data: SessionMetrics | null, nextMode: PerformanceUsageMode) {
      const next = data?.sessionId === id ? data : null;
      if (next !== snapshot || nextMode !== mode || locale !== localeStore.getSnapshot()) {
        if (opener) popup.hidePopover();
        snapshot = next;
        mode = nextMode;
        locale = localeStore.getSnapshot();
        for (const [key, host] of hosts) showReading(key, host);
      }
      show(id ?? undefined);
    },
    dispose() {
      if (opener) popup.hidePopover();
      show(undefined);
      for (const dispose of remove) dispose();
    },
  };
}
