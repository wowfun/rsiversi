import { localeStore, t } from "../../kernel/i18n.ts";
import type { SlotRegistry } from "../../kernel/slots.ts";
import type { PerformanceUsageMode } from "../../models/client-preferences.ts";
import { cacheHitPercent, isCount, outputSpeed, type SessionMetrics, type TokenCounts } from "../../models/usage.ts";
import { slotList } from "../../plugins/slot-list.ts";
import { icon } from "../../primitives/icon.ts";
import { contextReading, formatGroupedCount, formatTokenCount } from "./usage-labels.ts";

type Stat = "activity" | "usage" | "context";
type Source = Stat | {turnNumber: number; tokens: TokenCounts};

function headingFor(source: Source) {
  if (source === "activity") return t("stats.activity");
  if (source === "usage") return t("stats.sessionUsage");
  if (source === "context") return t("sessionPanel.context");
  return t("stats.turnUsage", {n:source.turnNumber});
}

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

function sameContext(a: SessionMetrics["context"], b: SessionMetrics["context"]) {
  return a?.used === b?.used && a?.window === b?.window &&
    a?.composition?.system === b?.composition?.system &&
    a?.composition?.tools === b?.composition?.tools &&
    a?.composition?.messages === b?.composition?.messages;
}

function createContextRingSvg(doc: Document, percent: number): SVGSVGElement {
  const ns = "http://www.w3.org/2000/svg";
  const svg = doc.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 14 14");
  svg.setAttribute("width", "14");
  svg.setAttribute("height", "14");
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("class", "rsi-context-ring");

  const radius = 5.5;
  const circumference = 2 * Math.PI * radius;
  const track = doc.createElementNS(ns, "circle");
  track.setAttribute("cx", "7");
  track.setAttribute("cy", "7");
  track.setAttribute("r", String(radius));
  track.setAttribute("fill", "none");
  track.setAttribute("stroke", "currentColor");
  track.setAttribute("stroke-opacity", "0.2");
  track.setAttribute("stroke-width", "2");

  const arc = doc.createElementNS(ns, "circle");
  arc.setAttribute("cx", "7");
  arc.setAttribute("cy", "7");
  arc.setAttribute("r", String(radius));
  arc.setAttribute("fill", "none");
  arc.setAttribute("stroke", "currentColor");
  arc.setAttribute("stroke-width", "2");
  arc.setAttribute("stroke-linecap", "round");
  arc.setAttribute("transform", "rotate(-90 7 7)");
  const filled = (circumference * percent) / 100;
  arc.setAttribute("stroke-dasharray", `${filled.toFixed(2)} ${circumference.toFixed(2)}`);

  svg.append(track, arc);
  return svg;
}

export function createUsageControls(doc: Document, slots?: SlotRegistry) {
  const dock = doc.createElement("div");
  dock.className = "rsi-stat-dock";
  const popup = doc.createElement("section");
  popup.className = "rsi-stat-popup";
  popup.popover = "auto";
  popup.setAttribute("role", "dialog");
  let opener: HTMLButtonElement | undefined;
  popup.addEventListener("beforetoggle", event => {
    if ((event as ToggleEvent).newState === "closed") {
      opener?.closest(".rsi-entry-actions")?.removeAttribute("data-usage-active");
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

  function renderReadings(details: HTMLElement, source: Source) {
    if (source === "context") return renderContext(details, snapshot!.context!);

    // Rows always arrive in display order, including absent readings.
    let next = details.firstElementChild;
    function row(label: string, value?: number | string | null) {
      const text = typeof value === "number" ? formatGroupedCount(value) : value;
      if (next?.textContent === label) {
        const term = next;
        const count = term.nextElementSibling!;
        next = count.nextElementSibling;
        if (!text) {
          term.remove();
          count.remove();
        } else if (count.textContent !== text) count.textContent = text;
      } else if (text) {
        const term = doc.createElement("dt");
        term.textContent = label;
        const count = doc.createElement("dd");
        count.textContent = text;
        details.insertBefore(term, next);
        details.insertBefore(count, next);
      }
    }

    if (source === "activity") {
      const {timing, attempts, failedAttempts} = snapshot!;
      row(t("stats.turnCount"), isCount(timing?.turns) ? timing.turns : undefined);
      row(t("stats.attempts"), attempts);
      row(t("stats.failed"), failedAttempts || undefined);
      row(t("stats.speed"), speedText(snapshot!));
      row(t("stats.modelTime"), timing && timing.timed_attempts > 0 && isCount(timing.model_ms)
        ? t("stats.ms", {n:timing.model_ms}) : undefined);
      row(t("stats.firstToken"), timing && timing.first_token_attempts > 0 && isCount(timing.first_token_ms)
        ? t("stats.ms", {n:Math.round(timing.first_token_ms / timing.first_token_attempts)}) : undefined);
      return;
    }

    const session = source === "usage";
    const tokens = session ? snapshot!.tokens! : source.tokens;
    const hit = cacheHitPercent(tokens, session ? 0 : 1);
    const writes = tokens.cache_write_tokens;
    row(t("stats.total"), tokens.input_tokens + tokens.output_tokens);
    row(t("sessionPanel.tokensInput"), tokens.input_tokens);
    row(t("stats.cacheRead"), tokens.cache_read_tokens);
    row(t("stats.cacheWrite"), session && !writes ? undefined : writes);
    row(t("sessionPanel.tokensOutput"), tokens.output_tokens);
    row(t("sessionPanel.tokensReasoning"), tokens.reasoning_tokens);
    row(t("stats.cacheRatio"), hit === undefined ? undefined : `${hit}%`);
  }

  function renderContext(details: HTMLElement, context: NonNullable<SessionMetrics["context"]>) {
    details.replaceChildren();
    const {percent, counts, label} = contextReading(context);
    const total = doc.createElement("dt");
    total.textContent = t("sessionPanel.contextAria", {percent:label});
    const observed = doc.createElement("dd");
    observed.textContent = counts;
    const track = doc.createElement("dd");
    track.className = "rsi-context-track";
    track.setAttribute("aria-hidden", "true");
    const fill = doc.createElement("span");
    fill.style.width = percent + "%";
    track.append(fill);
    details.append(total, observed, track);
    const mix = context.composition;
    if (!mix) return;
    const bytes = mix.system + mix.tools + mix.messages;
    if (!bytes) return;
    for (const key of ["system", "tools", "messages"] as const) {
      if (mix[key]) {
        const segment = doc.createElement("span");
        segment.dataset.contextPart = key;
        segment.style.flexGrow = String(mix[key]);
        fill.append(segment);
      }
      const term = doc.createElement("dt");
      term.dataset.contextKey = key;
      term.textContent = t(`stats.${key}`);
      const value = doc.createElement("dd");
      value.textContent = "≈" + formatGroupedCount(Math.round(context.used * mix[key] / bytes));
      details.append(term, value);
    }
  }

  function updateReading(control: HTMLElement, source: Source, label: string, extra = "", detail = "") {
    const suffix = extra && " · " + extra;
    const description = headingFor(source) + " · " + label + detail + suffix;
    if (control.title !== description) {
      if (!control.firstChild) control.append(icon(doc, source === "activity" ? "gauge" : "tokens"), doc.createElement("span"));
      const amount = control.lastElementChild!;
      amount.textContent = label;
      if (detail) {
        const attempts = doc.createElement("small");
        attempts.textContent = detail;
        amount.append(attempts);
      }
      if (suffix) {
        const secondary = doc.createElement("span");
        secondary.textContent = suffix;
        amount.append(secondary);
      }
      control.title = description;
      if (control.tagName === "BUTTON") control.setAttribute("aria-label", description);
    }
    if (control === opener) renderReadings(popup.querySelector("dl")!, source);
  }

  function readingButton(source: Source) {
    const button = doc.createElement("button");
    button.type = "button";
    button.popoverTargetElement = popup;
    button.setAttribute("aria-haspopup", "dialog");
    button.setAttribute("aria-expanded", "false");
    button.onclick = () => {
      if (!button.isConnected || opener === button) return;
      if (opener) popup.hidePopover();
      const heading = doc.createElement("strong");
      const title = headingFor(source);
      heading.textContent = title;
      const close = doc.createElement("button");
      close.type = "button";
      close.autofocus = true;
      close.className = "rsi-btn-ghost";
      close.setAttribute("aria-label", t("surface.close"));
      close.append(icon(doc, "close"));
      close.onclick = dismiss;
      const details = doc.createElement("dl");
      renderReadings(details, source);
      popup.toggleAttribute("data-anchored", typeof source === "string");
      popup.replaceChildren(heading, close, details);
      popup.setAttribute("aria-label", title);
      opener = button;
      button.closest(".rsi-entry-actions")?.setAttribute("data-usage-active", "");
      button.setAttribute("aria-expanded", "true");
    };
    return button;
  }

  let session: string | null = null;
  let snapshot: SessionMetrics | null = null;
  let mode: PerformanceUsageMode = "detailed";
  let locale = localeStore.getSnapshot();
  const hosts = new Map<Stat, HTMLElement>();

  function clearReading(host: HTMLElement) {
    release(host);
    if (host.firstChild) host.replaceChildren();
  }

  function showContext(host: HTMLElement) {
    const context = snapshot?.context;
    if (host.hidden !== !context) host.hidden = !context;
    if (!context) return clearReading(host);
    let meter = host.querySelector("button");
    if (!meter) {
      meter = readingButton("context");
      meter.className = "rsi-stat";
      meter.dataset.contextMeter = "true";
      host.append(meter);
    }
    const {percent, label, counts} = contextReading(context);
    const aria = t("sessionPanel.contextAria", {percent:label});
    const title = counts + " · " + aria;
    if (meter.title !== title) {
      meter.replaceChildren(createContextRingSvg(doc, percent), doc.createTextNode(label + "%"));
      meter.setAttribute("aria-label", aria);
      meter.title = title;
    }
    if (opener === meter) renderReadings(popup.querySelector("dl")!, "context");
  }

  function showReading(id: Stat, host: HTMLElement) {
    if (id === "context") return showContext(host);
    const data = snapshot;
    const compact = mode === "compact";
    let primary = "";
    let rate = "";
    let detail = "";
    if (data && id === "activity") {
      rate = speedText(data);
      if (!compact && data.attempts && isCount(data.timing?.turns)) {
        primary = t(data.timing.turns === 1 ? "stats.turn" : "stats.turns", {n:data.timing.turns});
        detail = " " + t(data.attempts === 1 ? "stats.attempt" : "stats.attemptCount", {n:data.attempts});
      }
    } else if (data?.tokens && (data.tokens.input_tokens || data.tokens.output_tokens)) {
      rate = cacheText(data.tokens);
      if (!compact) primary = tokenLabel(data.tokens);
    }
    const label = primary || rate;
    if (host.hidden !== !label) host.hidden = !label;
    if (!label) return clearReading(host);
    let control = host.firstElementChild as HTMLElement | null;
    if (control?.tagName !== (compact ? "SPAN" : "BUTTON")) {
      control = compact ? doc.createElement("span") : readingButton(id);
      control.className = "rsi-stat";
      host.replaceChildren(control);
    }
    updateReading(control, id, label, primary && rate, detail);
  }

  const ids = ["activity", "usage", "context"] as const;
  let show: ((id: string | undefined) => void) | undefined;
  const remove: Array<() => void> = [];
  if (slots) {
    const plugin = "rsi.chat.statistics";
    const slot = "conversation.composer.dock";
    const registrar = slots.forGeneration(plugin, plugin);
    ids.forEach((id,order) => remove.push(registrar.register({
      slot, id, order,
      render(host) {
        hosts.set(id, host);
        showReading(id, host);
        return () => {
          release(host);
          hosts.delete(id);
        };
      },
    })));
    show = slotList<string>(dock, slots, slot, (item, host) => {
      host.dataset.composerStat = item.id;
      return slots.mountContribution(item, host, `stat:${item.pluginId}:${item.id}`);
    }, {fallbackPlugin:plugin});
  } else {
    dock.hidden = true;
    for (const id of ids) {
      const host = doc.createElement("span");
      host.dataset.composerStat = id;
      hosts.set(id,host);
      dock.append(host);
    }
  }

  return {
    dock, popup, release,
    appendTurnControls(actions: Element, turn: {sessionNumber:number; tokens?:TokenCounts}, comparison?: HTMLButtonElement) {
      if (!turn.tokens && !comparison) return;
      const end = actions.querySelector(":scope > time, :scope > .rsi-entry-readings");
      if (comparison) actions.insertBefore(comparison, end);
      if (!turn.tokens) return;
      const source = {turnNumber:turn.sessionNumber, tokens:turn.tokens};
      const button = readingButton(source);
      button.className = "rsi-message-action";
      button.dataset.action = "turn-usage";
      button.dataset.messageAction = "tokens";
      updateReading(button, source, tokenLabel(turn.tokens));
      if (!end) actions.append(button);
      else if (end.tagName === "TIME") {
        const pair = doc.createElement("span");
        pair.className = "rsi-entry-readings";
        end.replaceWith(pair);
        pair.append(button, end);
      } else end.prepend(button);
    },
    update(id: string | null, data: SessionMetrics | null, nextMode: PerformanceUsageMode) {
      const next = data?.sessionId === id ? data : null;
      const language = localeStore.getSnapshot();
      const moved = session !== id;
      const changed = nextMode !== mode || language !== locale;
      if (!moved && !changed && next === snapshot) return;
      const keepMeter = !moved && !changed && sameContext(snapshot?.context, next?.context);
      if (opener && (moved || changed)) popup.hidePopover();
      session = id;
      snapshot = next;
      mode = nextMode;
      locale = language;
      if (moved && show) show(id ?? undefined);
      else for (const [key, host] of hosts) {
        if (key !== "context" || !keepMeter) showReading(key, host);
      }
      if (!show) dock.hidden = ids.every(key => hosts.get(key)!.hidden);
    },
    dispose() {
      if (opener) popup.hidePopover();
      show?.(undefined);
      for (const dispose of remove) dispose();
    },
  };
}
