import { t } from "../../kernel/i18n.ts";
import { compactSnippet, type AssembledTurn } from "./process-folding.ts";
import type { createUserText } from "../secret-mask/user-message.ts";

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
      const turn = turns[idx];
      if (!turn) continue;
      btn.setAttribute("aria-label", t("turnRail.jump", { turn: turn.turnNumber }));
    }
  }
  refreshLabels();

  function hideTooltip(): void {
    mountedMarks.get(previewIndex)?.removeAttribute("aria-describedby");
    previewIndex = -1;
    tooltip.hidden = true;
  }

  function showTooltip(index: number, button: HTMLButtonElement): void {
    const turn = turns[index];
    if (!turn) {
      hideTooltip();
      return;
    }
    if (previewIndex !== index) {
      mountedMarks.get(previewIndex)?.removeAttribute("aria-describedby");
      previewIndex = index;
      button.setAttribute("aria-describedby", tooltip.id);
    }
    const user = turn.userEntries[0];
    const { prefix, continued } = options.promptPrefix(user?.promptText ?? user?.text ?? "", 100);
    tooltipPrompt.textContent = compactSnippet(prefix, 50, continued) || t("turnRail.turn", { turn: turn.turnNumber });
    const reply = compactSnippet(turn.finalAssistantEntry?.text ?? "", 120);
    tooltipReply.textContent = reply;
    tooltipReply.hidden = !reply;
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
    const start = Math.floor((viewport.scrollTop || 0) / TURN_RAIL_PITCH_PX);
    const first = Math.max(0, start - TURN_RAIL_OVERSCAN);
    const end = Math.min(turns.length, start + TURN_RAIL_MAX_HEIGHT_PX / TURN_RAIL_PITCH_PX + TURN_RAIL_OVERSCAN);

    for (const [idx, btn] of mountedMarks) {
      if (idx < turns.length && (idx === focusedIndex || (idx >= first && idx < end))) continue;
      if (idx === previewIndex) hideTooltip();
      if (idx === focusedIndex) focusedIndex = -1;
      btn.remove();
      mountedMarks.delete(idx);
    }

    for (let idx = first; idx < end; idx++) {
      if (mountedMarks.has(idx)) continue;
      const turn = turns[idx]!;
      const btn = doc.createElement("button");
      btn.tabIndex = -1;
      btn.type = "button";
      btn.className = "rsi-turn-rail-mark";
      btn.addEventListener("click", () => {
        const current = turns[idx];
        if (current) onJumpToTurn(current);
      });
      btn.addEventListener("pointerenter", () => showTooltip(idx, btn));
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
      btn.dataset.turnNumber = String(turn.turnNumber);
      btn.style.top = `${idx * TURN_RAIL_PITCH_PX}px`;
      btn.setAttribute("aria-label", t("turnRail.jump", { turn: turn.turnNumber }));
      if (turn.turnNumber === activeTurn) btn.setAttribute("aria-current", "true");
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
      case "ArrowDown": index = Math.min(turns.length - 1, index + 1); break;
      case "Home": index = 0; break;
      case "End": index = turns.length - 1; break;
      default: return;
    }
    event.preventDefault();
    reveal(index);
    mountedMarks.get(index)?.focus({preventScroll:true});
  });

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
      const show = nextActive && nextTurns.length >= 2 && nextStageWidth > TURN_RAIL_MIN_WIDTH_PX;
      if (nextTurns === turns && show === visible) return;
      const turnsChanged = turns !== nextTurns;
      const resized = turns.length !== nextTurns.length || visible !== show;
      turns = nextTurns;
      if (resized || turnsChanged) {
        visible = show;
        nav.dataset.turnCount = String(turns.length);
        if (activeTurn > turns.length) {
          activeTurn = Math.max(1, turns.length);
          mountedMarks.get(activeTurn - 1)?.setAttribute("aria-current", "true");
        }
        nav.hidden = !show;
        if (!show) {
          hideTooltip();
          setTabStop(undefined);
          focusedIndex = -1;
          if (turns.length === 0) {
            mountedMarks.clear();
            spacer.replaceChildren();
          }
          gutter.remove();
          return;
        }
        spacer.style.height = `${turns.length * TURN_RAIL_PITCH_PX}px`;
        if (!gutter.isConnected) stage.append(gutter);
        // The first measured transcript position chooses the initial window.
        if (mountedMarks.size) renderWindow();
      }
      const button = mountedMarks.get(previewIndex);
      if (button) showTooltip(previewIndex, button);
    },
    setActiveTurn(turnNumber) {
      if (activeTurn === turnNumber && mountedMarks.has(turnNumber - 1)) return;
      mountedMarks.get(activeTurn - 1)?.removeAttribute("aria-current");
      activeTurn = turnNumber;
      if (!visible) return;
      if (focusedIndex < 0 && previewIndex < 0) reveal(activeTurn - 1);
      const current = mountedMarks.get(activeTurn - 1);
      current?.setAttribute("aria-current", "true");
      if (current && focusedIndex < 0) setTabStop(current);
    },
    getVisibleMarkCount: () => (visible ? mountedMarks.size : 0),
    refreshLabels,
    dispose() {
      if (scrollRaf !== null && typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(scrollRaf);
        scrollRaf = null;
      }
      mountedMarks.clear();
      gutter.remove();
    },
  };
}
