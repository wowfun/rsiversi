import { t } from "../../kernel/i18n.ts";
import type { AssembledTurn } from "./process-folding.ts";

export const TURN_RAIL_PITCH_PX = 10;
export const TURN_RAIL_MIN_WIDTH_PX = 900;
export const TURN_RAIL_MAX_HEIGHT_PX = 420;
export const TURN_RAIL_OVERSCAN = 4;

export interface TurnOutlineController {
  readonly nav: HTMLElement;
  readonly tooltip: HTMLDivElement;
  update(turns: readonly AssembledTurn[], stageWidth: number, active: boolean): void;
  setActiveTurn(turnNumber: number): void;
  getVisibleMarkCount(): number;
  refreshLabels(): void;
  dispose(): void;
}

export interface TurnOutlineOptions {
  doc: Document;
  stage: HTMLElement;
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
  tooltip.className = "rsi-turn-rail-tooltip";
  tooltip.setAttribute("role", "tooltip");
  tooltip.hidden = true;
  const tooltipPrompt = doc.createElement("div");
  tooltipPrompt.className = "rsi-turn-rail-prompt";
  const tooltipReply = doc.createElement("div");
  tooltipReply.className = "rsi-turn-rail-reply";
  tooltip.append(tooltipPrompt, tooltipReply);

  let turns: readonly AssembledTurn[] = [];
  let activeTurn = 1;
  let stageWidth = 1200;
  let active = false;
  let hoveredIndex = -1;
  let focusedIndex = -1;
  let scrollRaf: number | null = null;
  const mountedMarks = new Map<number, HTMLButtonElement>();

  function refreshLabels(): void {
    nav.setAttribute("aria-label", t("turnRail.label"));
    for (const [idx, btn] of mountedMarks) {
      const turn = turns[idx];
      if (!turn) continue;
      btn.setAttribute("aria-label", t("turnRail.jump", { turn: turn.turnNumber }));
    }
  }
  refreshLabels();

  function hideTooltip(): void {
    hoveredIndex = -1;
    tooltip.hidden = true;
  }

  function showTooltip(index: number, button: HTMLButtonElement): void {
    const turn = turns[index];
    if (!turn) {
      hideTooltip();
      return;
    }
    tooltipPrompt.textContent = turn.promptSnippet || t("turnRail.turn", { turn: turn.turnNumber });
    tooltipReply.textContent = turn.replySnippet;
    tooltipReply.hidden = !turn.replySnippet;
    tooltip.hidden = false;
    if (typeof button.getBoundingClientRect === "function" && typeof stage.getBoundingClientRect === "function") {
      const btnRect = button.getBoundingClientRect();
      const stageRect = stage.getBoundingClientRect();
      const top = Math.max(12, Math.min(stageRect.height - 112, btnRect.top - stageRect.top - 16));
      tooltip.style.top = `${Math.round(top)}px`;
    }
  }

  function renderWindow(): void {
    const visible = active && turns.length >= 2 && stageWidth > TURN_RAIL_MIN_WIDTH_PX;
    nav.hidden = !visible;
    if (!visible) {
      hideTooltip();
      if (mountedMarks.size > 0) {
        for (const btn of mountedMarks.values()) btn.remove();
        mountedMarks.clear();
      }
      nav.remove();
      tooltip.remove();
      return;
    }
    if (!nav.isConnected) stage.append(nav, tooltip);

    const totalHeight = turns.length * TURN_RAIL_PITCH_PX;
    spacer.style.height = `${totalHeight}px`;

    const viewHeight = viewport.clientHeight || Math.min(totalHeight, TURN_RAIL_MAX_HEIGHT_PX);
    const scrollTop = viewport.scrollTop || 0;
    const first = Math.max(0, Math.floor(scrollTop / TURN_RAIL_PITCH_PX) - TURN_RAIL_OVERSCAN);
    const last = Math.min(
      turns.length - 1,
      Math.ceil((scrollTop + viewHeight) / TURN_RAIL_PITCH_PX) + TURN_RAIL_OVERSCAN,
    );

    const keep = new Set<number>();
    for (let i = first; i <= last; i++) keep.add(i);
    if (focusedIndex >= 0 && focusedIndex < turns.length) {
      keep.add(focusedIndex);
      if (focusedIndex > 0) keep.add(focusedIndex - 1);
      if (focusedIndex + 1 < turns.length) keep.add(focusedIndex + 1);
    }

    for (const [idx, btn] of mountedMarks) {
      if (!keep.has(idx)) {
        btn.remove();
        mountedMarks.delete(idx);
      }
    }

    for (const idx of keep) {
      const turn = turns[idx]!;
      let btn = mountedMarks.get(idx);
      if (!btn) {
        btn = doc.createElement("button");
        btn.type = "button";
        btn.className = "rsi-turn-rail-mark";
        btn.addEventListener("click", () => {
          const current = turns[idx];
          if (current) onJumpToTurn(current);
        });
        btn.addEventListener("pointerenter", () => {
          hoveredIndex = idx;
          showTooltip(idx, btn!);
        });
        btn.addEventListener("pointerleave", () => {
          if (hoveredIndex === idx) hideTooltip();
        });
        btn.addEventListener("focus", () => {
          focusedIndex = idx;
          showTooltip(idx, btn!);
        });
        btn.addEventListener("blur", () => {
          if (focusedIndex === idx) {
            focusedIndex = -1;
            hideTooltip();
          }
        });
        spacer.append(btn);
        mountedMarks.set(idx, btn);
      }
      btn.dataset.turnNumber = String(turn.turnNumber);
      btn.style.top = `${idx * TURN_RAIL_PITCH_PX}px`;
      btn.setAttribute("aria-label", t("turnRail.jump", { turn: turn.turnNumber }));
      const isCurrent = turn.turnNumber === activeTurn;
      btn.classList.toggle("is-active", isCurrent);
      if (isCurrent) {
        btn.setAttribute("aria-current", "true");
      } else {
        btn.removeAttribute("aria-current");
      }
    }
  }

  viewport.addEventListener("scroll", () => {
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
      const resolvedW = nextStageWidth > 0 ? nextStageWidth : stageWidth;
      if (nextTurns === turns && resolvedW === stageWidth && nextActive === active) {
        return;
      }
      nav.dataset.turnCount = String(nextTurns.length);
      turns = nextTurns;
      stageWidth = resolvedW;
      active = nextActive;
      if (activeTurn > turns.length && turns.length > 0) {
        activeTurn = turns.length;
      }
      renderWindow();
    },
    setActiveTurn(turnNumber) {
      if (activeTurn === turnNumber) return;
      activeTurn = turnNumber;
      for (const [idx, btn] of mountedMarks) {
        const turn = turns[idx];
        const isCurrent = turn?.turnNumber === activeTurn;
        btn.classList.toggle("is-active", isCurrent);
        if (isCurrent) {
          btn.setAttribute("aria-current", "true");
        } else {
          btn.removeAttribute("aria-current");
        }
      }
    },
    getVisibleMarkCount: () => mountedMarks.size,
    refreshLabels,
    dispose() {
      if (scrollRaf !== null && typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(scrollRaf);
        scrollRaf = null;
      }
      mountedMarks.clear();
      nav.remove();
      tooltip.remove();
    },
  };
}
