import { t } from "../../kernel/i18n.ts";
import { compactSnippet, type AssembledTurn } from "./process-folding.ts";
import type { SessionViewController, TurnOutlineEntry } from "../../models/session-store.ts";
import type { createUserText } from "../secret-mask/user-message.ts";

export const TURN_RAIL_PITCH_PX = 10;
export const TURN_RAIL_MIN_WIDTH_PX = 900;
export const TURN_RAIL_MAX_HEIGHT_PX = 420;
export const TURN_RAIL_OVERSCAN = 4;
const TURN_RAIL_FIRST_WINDOW = TURN_RAIL_MAX_HEIGHT_PX / TURN_RAIL_PITCH_PX + TURN_RAIL_OVERSCAN;

export interface TurnOutlineController {
  readonly nav: HTMLElement;
  readonly tooltip: HTMLDivElement;
  /** Whether the visible outline needs its active turn refreshed. */
  update(turns: readonly AssembledTurn[], stageWidth: number, active: boolean): boolean;
  setActiveTurn(turnNumber: number): void;
  getVisibleMarkCount(): number;
  refreshLabels(): void;
  dispose(): void;
}

type OutlineView = Pick<SessionViewController, "earlierTurns" | "partialHistory" | "runningTurn" | "turnOutline" | "loadThroughTurn">;

export interface TurnOutlineOptions {
  view: () => OutlineView | undefined;
  doc: Document;
  stage: HTMLElement;
  promptPrefix: ReturnType<typeof createUserText>["prefix"];
  onJumpToTurn: (turn: AssembledTurn) => void;
}

export function createTurnOutlineRail(options: TurnOutlineOptions): TurnOutlineController {
  const { doc, stage, onJumpToTurn } = options;

  const nav = doc.createElement("nav");
  nav.className = "rsi-turn-rail";
  nav.dataset.turnRail = "true";
  nav.hidden = true;

  const viewport = doc.createElement("div");
  viewport.className = "rsi-turn-rail-viewport";
  const spacer = doc.createElement("div");
  spacer.className = "rsi-turn-rail-spacer";
  viewport.append(spacer);
  nav.append(viewport);

  const tooltip = doc.createElement("div");
  tooltip.id = "rsi-turn-preview";
  tooltip.className = "rsi-turn-rail-tooltip";
  tooltip.setAttribute("role", "tooltip");
  tooltip.hidden = true;
  const tooltipPrompt = doc.createElement("div");
  tooltipPrompt.className = "rsi-turn-rail-prompt";
  const tooltipReply = doc.createElement("div");
  tooltipReply.className = "rsi-turn-rail-reply";
  tooltip.append(tooltipPrompt, tooltipReply);

  const gutter = doc.createElement("div");
  gutter.className = "rsi-turn-gutter";
  gutter.append(nav, tooltip);

  let turns: readonly AssembledTurn[] = [];
  let view: OutlineView | undefined;
  let offset = 0;
  let count = 0;
  let latestOpen: string | undefined;
  let request: {index:number; scope:AbortController; read:Promise<TurnOutlineEntry>; jumping:boolean} | undefined;
  let hoverTimer: ReturnType<typeof setTimeout> | undefined;
  let activeTurn = 1;
  let visible = false;
  let previewIndex = -1;
  let focusedIndex = -1;
  let scrollRaf: number | null = null;
  const mountedMarks = new Map<number, HTMLButtonElement>();
  let tabStop: HTMLButtonElement | undefined;
  function setTabStop(button: HTMLButtonElement | undefined) {
    if (tabStop === button) return;
    if (tabStop) tabStop.tabIndex = -1;
    tabStop = button;
    if (button) button.tabIndex = 0;
  }

  function refreshLabels(): void {
    nav.setAttribute("aria-label", t("turnRail.label"));
    for (const [idx, btn] of mountedMarks) {
      btn.setAttribute("aria-label", t("turnRail.jump", { turn: idx + 1 }));
    }
  }
  refreshLabels();

  function retireRequest(cancelJump = false) {
    if (hoverTimer !== undefined) clearTimeout(hoverTimer);
    hoverTimer = undefined;
    if (request && (cancelJump || !request.jumping)) {
      request.scope.abort();
      request = undefined;
    }
  }

  function hideTooltip(): void {
    retireRequest();
    mountedMarks.get(previewIndex)?.removeAttribute("aria-describedby");
    previewIndex = -1;
    tooltip.hidden = true;
  }

  function preview(index: number, prompt: string, response: string) {
    if (index !== previewIndex) return;
    const { prefix, continued } = options.promptPrefix(prompt, 100);
    tooltipPrompt.textContent = compactSnippet(prefix, 50, continued) || t("turnRail.turn", { turn: index + 1 });
    tooltipReply.textContent = compactSnippet(response, 120);
    tooltipReply.hidden = !tooltipReply.textContent;
  }

  function turnAt(index:number) {
    let low = index - offset;
    if (low < 0) return;
    const ordinal = low + 1;
    // Usually a direct lookup. After standalone compact commands, choose
    // the first row for this ordinal, ahead of any subsequent command.
    if (turns[low]?.ordinal === ordinal) return turns[low];
    let high = turns.length;
    while (low < high) {
      const mid = Math.floor((low + high) / 2);
      if (turns[mid]!.ordinal < ordinal) low = mid + 1;
      else high = mid;
    }
    return turns[low];
  }

  function loaded(index: number) {
    const turn = turnAt(index);
    // The oldest visible Turn may start before the first scanned Fact.
    if (index === offset && !turn?.userEntries.length && view?.partialHistory) return;
    return turn;
  }

  function readPreview(index:number) {
    if (request?.index === index) return request;
    if (!view || request?.jumping) return;
    retireRequest();
    const scope = new AbortController();
    const read = view.turnOutline(index + 1, scope.signal);
    request = {index, scope, read, jumping:false};
    void read.then(row => {
      if (!scope.signal.aborted) preview(index, row.prompt, row.response);
    }, () => {
      if (scope.signal.aborted) return;
      request = undefined;
      if (index === previewIndex) tooltipPrompt.textContent = t("history.unavailable");
    });
    return request;
  }

  async function jump(index: number) {
    if (request?.jumping && request.index === index) return;
    if (request?.index !== index) retireRequest(true);
    const current = loaded(index);
    if (current) return onJumpToTurn(current);
    const host = view;
    const pending = readPreview(index);
    if (!host || !pending) return;
    pending.jumping = true;
    nav.setAttribute("aria-busy", "true");
    try {
      const row = await pending.read.catch(() => undefined);
      if (!row || !await host.loadThroughTurn(row.seq, pending.scope.signal)) return;
      const turn = turnAt(index);
      if (turn && !pending.scope.signal.aborted) onJumpToTurn(turn);
    } finally {
      pending.jumping = false;
      if (!request?.jumping) nav.removeAttribute("aria-busy");
      if (pending === request) retireRequest();
    }
  }

  function showTooltip(index: number, button: HTMLButtonElement, hover = false): void {
    if (previewIndex !== index) {
      hideTooltip();
      previewIndex = index;
      button.setAttribute("aria-describedby", tooltip.id);
    }
    const turn = loaded(index);
    if (turn) {
      const user = turn.userEntries[0];
      preview(index, user?.promptText ?? user?.text ?? "",
        latestOpen && latestOpen === turn.turnId ? "" : turn.finalAssistantEntry?.text ?? "");
    } else if (request?.index !== index) {
      preview(index, "", "");
      if (hover) hoverTimer = setTimeout(() => readPreview(index), 100);
      else readPreview(index);
    }
    tooltip.hidden = false;
    if (typeof button.getBoundingClientRect === "function" && typeof stage.getBoundingClientRect === "function") {
      const btnRect = button.getBoundingClientRect();
      const stageRect = stage.getBoundingClientRect();
      const top = Math.max(12, Math.min(stageRect.height - 112, btnRect.top - stageRect.top - 16));
      tooltip.style.top = `${Math.round(top)}px`;
    }
  }

  function renderWindow(): void {
    if (!visible) return;
    const start = count <= TURN_RAIL_FIRST_WINDOW ? 0 : Math.floor((viewport.scrollTop || 0) / TURN_RAIL_PITCH_PX);
    const first = Math.max(0, start - TURN_RAIL_OVERSCAN);
    const end = Math.min(count, start + TURN_RAIL_FIRST_WINDOW);

    for (const [idx, btn] of mountedMarks) {
      if (idx < count && (idx === focusedIndex || (idx >= first && idx < end))) continue;
      if (idx === previewIndex) hideTooltip();
      if (idx === focusedIndex) focusedIndex = -1;
      btn.remove();
      mountedMarks.delete(idx);
    }

    for (let idx = first; idx < end; idx++) {
      if (mountedMarks.has(idx)) continue;
      const btn = doc.createElement("button");
      btn.tabIndex = -1;
      btn.type = "button";
      btn.className = "rsi-turn-rail-mark";
      btn.addEventListener("click", () => void jump(idx));
      btn.addEventListener("pointerenter", () => showTooltip(idx, btn, true));
      btn.addEventListener("pointerleave", () => {
        if (previewIndex === idx) hideTooltip();
      });
      btn.addEventListener("focus", () => {
        focusedIndex = idx;
        setTabStop(btn);
        showTooltip(idx, btn);
      });
      btn.addEventListener("blur", () => {
        if (focusedIndex === idx) {
          focusedIndex = -1;
          if (previewIndex === idx) hideTooltip();
        }
      });
      spacer.append(btn);
      mountedMarks.set(idx, btn);
      btn.dataset.turnNumber = String(idx + 1);
      btn.style.top = `${idx * TURN_RAIL_PITCH_PX}px`;
      btn.setAttribute("aria-label", t("turnRail.jump", { turn: idx + 1 }));
      if (idx + 1 === activeTurn) btn.setAttribute("aria-current", "true");
    }
    setTabStop(mountedMarks.get(focusedIndex) ?? mountedMarks.get(activeTurn - 1) ?? mountedMarks.get(start));
  }

  function reveal(index: number) {
    const y = index * TURN_RAIL_PITCH_PX;
    const height = viewport.clientHeight;
    const top = viewport.scrollTop;
    if (height && (y < top || y + TURN_RAIL_PITCH_PX > top + height)) {
      viewport.scrollTop = Math.max(0, y - (height - TURN_RAIL_PITCH_PX) / 2);
    } else if (mountedMarks.size) return;
    renderWindow();
  }

  nav.addEventListener("keydown", event => {
    if (focusedIndex < 0 || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    if (event.key === "Escape" && previewIndex >= 0) {
      event.preventDefault();
      event.stopPropagation();
      hideTooltip();
      return;
    }
    let index = focusedIndex;
    switch (event.key) {
      case "ArrowUp": index = Math.max(0, index - 1); break;
      case "ArrowDown": index = Math.min(count - 1, index + 1); break;
      case "Home": index = 0; break;
      case "End": index = count - 1; break;
      default: return;
    }
    event.preventDefault();
    reveal(index);
    mountedMarks.get(index)?.focus({preventScroll:true});
  });

  viewport.addEventListener("scroll", () => {
    if (count <= TURN_RAIL_FIRST_WINDOW) return;
    if (typeof requestAnimationFrame !== "function") {
      renderWindow();
      return;
    }
    if (scrollRaf !== null) return;
    scrollRaf = requestAnimationFrame(() => {
      scrollRaf = null;
      renderWindow();
    });
  }, { passive: true });

  return {
    nav,
    tooltip,
    update(nextTurns, nextStageWidth, nextActive) {
      const nextView = options.view();
      const nextOffset = nextView?.earlierTurns ?? 0;
      const total = (nextTurns.at(-1)?.ordinal ?? 0) + nextOffset;
      const show = nextActive && total >= 2 && nextStageWidth > TURN_RAIL_MIN_WIDTH_PX;
      const changedView = view !== nextView;
      if (!changedView && nextTurns === turns && nextOffset === offset && show === visible && latestOpen === view?.runningTurn) return false;
      if (changedView || !show) {
        retireRequest(true);
        hideTooltip();
      }
      view = nextView;
      latestOpen = view?.runningTurn;
      const refresh = changedView || count !== total || visible !== show;
      turns = nextTurns;
      offset = nextOffset;
      count = total;
      if (refresh) {
        visible = show;
        nav.dataset.turnCount = String(count);
        if (activeTurn > count) {
          activeTurn = Math.max(1, count);
          mountedMarks.get(activeTurn - 1)?.setAttribute("aria-current", "true");
        }
        nav.hidden = !show;
        if (!show) {
          setTabStop(undefined);
          focusedIndex = -1;
          if (count === 0) {
            mountedMarks.clear();
            spacer.replaceChildren();
          }
          gutter.remove();
          return false;
        }
        spacer.style.height = `${count * TURN_RAIL_PITCH_PX}px`;
        if (!gutter.isConnected) stage.append(gutter);
        // The first active turn chooses the initial window.
        if (mountedMarks.size) renderWindow();
      }
      const button = mountedMarks.get(previewIndex);
      if (button) showTooltip(previewIndex, button);
      return refresh;
    },
    setActiveTurn(localTurn) {
      const turnNumber = Math.max(1,(turns[localTurn-1]?.ordinal ?? localTurn) + offset);
      if (activeTurn === turnNumber && mountedMarks.has(turnNumber - 1)) return;
      const previous = mountedMarks.get(activeTurn - 1);
      activeTurn = turnNumber;
      if (visible && focusedIndex < 0 && previewIndex < 0) reveal(activeTurn - 1);
      previous?.removeAttribute("aria-current");
      if (!visible) return;
      const current = mountedMarks.get(activeTurn - 1);
      current?.setAttribute("aria-current", "true");
      if (current && focusedIndex < 0) setTabStop(current);
    },
    getVisibleMarkCount: () => (visible ? mountedMarks.size : 0),
    refreshLabels,
    dispose() {
      retireRequest(true);
      if (scrollRaf !== null && typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(scrollRaf);
        scrollRaf = null;
      }
      mountedMarks.clear();
      gutter.remove();
    },
  };
}
