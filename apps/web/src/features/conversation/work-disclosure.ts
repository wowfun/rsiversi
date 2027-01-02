import { localeStore, t, type LocaleCode } from "../../kernel/i18n.ts";
import {inlineImages,recordedImages} from "./inline-images.ts";
import type { ConversationEntry,SessionViewController } from "../../models/session-store.ts";
import type { TurnUsagePart } from "../../models/usage.ts";
import type { AppendClock } from "../../plugins/message-clock.ts";
import { icon } from "../../primitives/icon.ts";
import type { SlotAuthorityHandle } from "../../kernel/slots.ts";
import { activityIcon, toolSeat } from "./tool-activity.ts";
import { renderTurnTrigger, type NoticeReader } from "./recorded-notice.ts";
import { completedDuration, formatReasoningLine, stepLabel, stepSummary, turnOutcome, type FoldedChatItem } from "./process-folding.ts";

type Disclosure = Extract<FoldedChatItem, {kind: "turn-trigger" | "turn-fold" | "step-fold" | "tool-fold"}>;

export function syncTurnOutcome(
  host: HTMLElement, status: HTMLElement | undefined, result: Readonly<TurnUsagePart> | undefined,
  placement: "before" | "after" | "record" | "footer" = "before",
) {
  const end = result?.end;
  const failure = end && "code" in end ? end : undefined;
  const atFooter = !!failure || end?.status === "interrupted";
  const show = placement === "record" || (placement === "footer" ? atFooter : !atFooter);
  const label = show && result && turnOutcome(result);
  if (!label) {
    status?.remove();
    return;
  }
  if (!status) {
    status = host.ownerDocument.createElement("div");
    status.className = "rsi-turn-outcome";
    status.setAttribute("role", "status");
  }
  const detail = failure?.diagnostic?.trim() || undefined;
  if (status.firstChild?.nodeValue !== label || status.lastElementChild?.lastElementChild?.textContent !== detail) {
    status.classList.toggle("rsi-turn-failure", !!failure);
    status.textContent = label;
    if (detail) {
      const doc = host.ownerDocument;
      const details = doc.createElement("details");
      const summary = doc.createElement("summary");
      summary.textContent = t("failure.details");
      const body = doc.createElement("div");
      body.textContent = detail;
      details.append(summary, body);
      status.append(details);
    }
  }
  if (!status.parentNode) {
    if (placement === "footer") host.before(status);
    else if (placement === "after") host.append(status);
    else host.prepend(status);
  }
  return status;
}

export function workDisclosures(
  doc: Document,
  choices: Map<string, boolean | number>,
  refresh: () => void,
  resultFor: (id: string) => Readonly<TurnUsagePart> | undefined,
  appendClock: AppendClock,
  reader: NoticeReader | undefined,
  inspect?: (entry: ConversationEntry) => void,
  annotation?:SlotAuthorityHandle,
  current?:()=>SessionViewController | undefined,
) {
  const programs = new WeakMap<HTMLElement, {
    disposeImages?:()=>void; entry: ConversationEntry; locale: LocaleCode; seat: ReturnType<typeof toolSeat>;
  }>();
  function release(el:HTMLElement) {
    const record = programs.get(el);
    if (!record) return;
    record.disposeImages?.();
    record.seat?.setMounted(false);
    record.seat?.element.remove();
    programs.delete(el);
  }
  function render(item: Disclosure, existing?: HTMLElement, joined = false): HTMLElement {
    if (item.kind === "turn-trigger") {
      const card = renderTurnTrigger(doc, item.entry, appendClock, reader, existing);
      let previous = card.querySelector<HTMLElement>(":scope > .rsi-turn-fold, :scope > .rsi-turn-outcome");
      if (previous && previous.classList.contains("rsi-turn-fold") !== !!item.work) {
        previous.remove();
        previous = null;
      }
      if (item.work) {
        const work = render(item.work, previous ?? undefined, true);
        if (!previous) card.append(work);
      } else if (item.outcome && item.entry.turnId) {
        syncTurnOutcome(card, previous ?? undefined, resultFor(item.entry.turnId), "after");
      } else previous?.remove();
      return card;
    }
    const step = item.kind === "step-fold" ? item : undefined;
    const turn = item.kind === "turn-fold" ? item : undefined;
    const disclosureKey = turn?.turnKey ?? item.key;
    const result = turn?.turnId ? resultFor(turn.turnId) : undefined;
    const duration = result && completedDuration(result);
    const failure = result?.end && "code" in result.end ? result : undefined;
    const outcome = failure ? t("fold." + failure.end!.status) : result && turnOutcome(result, duration);
    const limit = item.kind === "tool-fold" ? item.limit : undefined;
    const program = item.kind === "tool-fold" ? item.program : undefined;
    const summary = item.kind === "tool-fold"
      ? limit ? t("tool.showMore", {count:item.count}) : t("tool.activity." + program!.activity) + (item.count > 1 ? " ×" + item.count : "")
      : item.kind === "step-fold" ? stepLabel(item) : stepSummary(item, outcome);
    const el = existing ?? doc.createElement("div");
    if (!existing) {
      el.className = turn ? "rsi-turn-fold" : step ? "rsi-step-fold" : "rsi-tool-fold";
      el.dataset.turnKey = disclosureKey;
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.className = "rsi-turn-fold-toggle";
      btn.dataset.action = turn ? "toggle-turn-fold" : step ? "toggle-step-fold" : "toggle-subcalls";
      if (step) {
        el.dataset.stepProcess = "";
        btn.dataset.processActivity = "";
      }
      btn.dataset.turnKey = disclosureKey;
      const coordinator = !!program;
      btn.addEventListener("click", () => {
        btn.focus({preventScroll: true});
        if (coordinator && btn.getAttribute("aria-expanded") === "true") choices.delete("more:" + disclosureKey);
        choices.set(disclosureKey, btn.dataset.limit
          ? Number(btn.dataset.limit) * 2 : btn.getAttribute("aria-expanded") !== "true");
        refresh();
      });
      const labelEl = doc.createElement("span");
      labelEl.className = "rsi-turn-fold-label";
      const chevronEl = icon(doc, "chevron-down");
      chevronEl.classList.add("rsi-turn-fold-chevron");
      if (step) btn.append(chevronEl, labelEl);
      else btn.append(labelEl, chevronEl);
      el.append(btn);
    }
    const btn = el.firstElementChild as HTMLButtonElement;
    const labelEl = btn.querySelector<HTMLElement>(".rsi-turn-fold-label")!;
    if (program) {
      const {activity, entry, locked} = program;
      if (btn.dataset.activity !== activity) {
        btn.dataset.activity = activity;
        btn.querySelector(".rsi-tool-icon-base")?.remove();
        const glyph = activityIcon(doc, activity);
        glyph.classList.add("rsi-tool-icon-base");
        btn.prepend(glyph);
      }
      btn.disabled = locked;
      const previous = programs.get(el);
      const locale = localeStore.getSnapshot();
      if (previous?.entry !== entry || previous.locale !== locale) {
        if (previous) {
          btn.querySelectorAll(".rsi-process-sep, .rsi-process-summary, [data-tool-failure]").forEach(node => node.remove());
        }
        const description = entry.toolMeta?.description;
        let last = labelEl;
        if (description) {
          const sep = doc.createElement("span");
          sep.className = "rsi-process-sep";
          sep.setAttribute("aria-hidden","true");
          const detail = doc.createElement("bdi");
          detail.className = "rsi-process-summary rsi-program-desc-seat";
          detail.textContent = description;
          labelEl.after(sep,detail);
          last = detail;
        }
        if (entry.isError && !entry.review?.startsWith("AUTO_REVIEW_")) {
          const failure = doc.createElement("span");
          failure.dataset.toolFailure = "";
          failure.textContent = t("tool.failed");
          last.after(failure);
        }
        const open = inspect && !entry.toolPhase && entry.factSeq ? () => inspect(entry) : undefined;
        let seat = previous?.seat;
        // The fold key already binds this Turn and effect. The outlet also owns the entry and Tool.
        if (seat && previous?.entry.id === entry.id && previous.entry.toolName === entry.toolName) {
          seat.update(entry.review, open);
        } else {
          release(el);
          seat = toolSeat(doc, entry, btn, annotation, open);
          btn.classList.toggle("rsi-disclosure-row", !!seat);
          if (seat) {
            el.append(seat.element);
            seat.setMounted(true);
          }
        }
        previous?.disposeImages?.();
        programs.set(el, {entry, locale, seat});
      }
      const record = programs.get(el)!;
      if (item.expanded) {
        record.disposeImages?.();
        record.disposeImages = undefined;
      } else if (!record.disposeImages) {
        const images = recordedImages(entry.toolResult);
        const view = images && current?.();
        if (view && images) record.disposeImages = inlineImages(el,view,images);
      }
    }
    if (limit) {
      btn.dataset.action = "more-subcalls";
      btn.dataset.limit = String(limit);
    }
    if (item.kind === "tool-fold") el.style.setProperty("--depth", String(item.depth + (limit ? 1 : 0)));
    const turnStr = String(item.turnNumber);
    if (el.dataset.turnNumber !== turnStr) el.dataset.turnNumber = turnStr;
    const expandedStr = String(item.expanded);
    if (!limit && btn.getAttribute("aria-expanded") !== expandedStr) btn.setAttribute("aria-expanded", expandedStr);
    btn.classList.toggle("is-error", Boolean(program?.entry.isError || (turn?.hasError && result?.end?.status !== "completed")));
    btn.classList.toggle("is-streaming", Boolean(step?.isStreaming || program?.entry.streaming));
    const label = joined && turn && duration ? stepSummary(turn, duration) : outcome ?? summary;
    if (labelEl.textContent !== label) labelEl.textContent = label;
    if (turn && btn.getAttribute("aria-label") !== summary) {
      btn.setAttribute("aria-label", summary);
      btn.setAttribute("title", summary);
    }

    const line = (turn ?? step)?.reasoningLine;
    let preview = el.querySelector<HTMLElement>(":scope > .rsi-turn-fold-preview");
    if (line && !item.expanded) {
      const previewText = formatReasoningLine(line);
      if (!preview) {
        preview = doc.createElement("p");
        preview.className = "rsi-turn-fold-preview";
        el.append(preview);
      }
      if (preview.textContent !== previewText) preview.textContent = previewText;
    } else {
      preview?.remove();
    }
    return el;
  }
  return Object.assign(render,{release});
}
