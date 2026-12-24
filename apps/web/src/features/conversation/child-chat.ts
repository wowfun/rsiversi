import type { createDockStore } from "../../kernel/dockkit.ts";
import { t } from "../../kernel/i18n.ts";
import type { SlotAuthorityHandle, SlotRegistry } from "../../kernel/slots.ts";
import type { Subagent } from "../../models/session-observations.ts";
import { createChildComposer } from "../composer/child-composer.ts";
import { agentBreadcrumb } from "./session-activity.ts";
import type { ConversationEntry, WorkbenchController } from "../../models/session-store.ts";
import { icon, type WorkbenchIcon } from "../../primitives/icon.ts";
import { durationLabel } from "../../primitives/duration.ts";
import { renderSafeMarkdown } from "../../plugins/markdown.ts";
import { formatTimestampClock } from "../../plugins/message-clock.ts";
import { createUserText } from "../secret-mask/user-message.ts";
import { renderNotice } from "./plan-view.ts";
import { createToolDisclosure } from "./tool-output.ts";
import { copyButton } from "./copy-button.ts";

export type OpenChildChat = (parent: string, child: string, label: string) => void;

function triggerMeta(entry: ConversationEntry): { glyph: WorkbenchIcon; titleKey: string; compact?: boolean } {
  const source = entry.notice?.kind === "context" ? entry.notice.source : "application";
  if (source === "continuation" && !entry.text) {
    return { glyph: "triangle-right", titleKey: "trigger.continuation", compact: true };
  }
  if (source === "agent") return { glyph: "paper-plane", titleKey: "trigger.agent" };
  if (source === "completion") {
    const body = entry.text || "";
    if (/background job/i.test(body)) return { glyph: "terminal", titleKey: "trigger.job" };
    if (/cancel|stop|abort/i.test(body)) return { glyph: "agents-outline", titleKey: "trigger.subagentCancelled" };
    if (/fail|error/i.test(body)) return { glyph: "agents-outline", titleKey: "trigger.subagentFailed" };
    return { glyph: "agents-outline", titleKey: "trigger.subagent" };
  }
  if (source === "program") return { glyph: "clock", titleKey: "trigger.schedule" };
  return { glyph: "context-injection-outline", titleKey: "trigger.request" };
}

export function renderTurnTrigger(doc: Document, entry: ConversationEntry, existing?: HTMLElement): HTMLElement {
  const meta = triggerMeta(entry);
  if (meta.compact) {
    const line = existing?.dataset.generationContinuation !== undefined ? existing : doc.createElement("div");
    line.className = "rsi-turn-continuation";
    line.dataset.generationContinuation = "";
    const glyphWrap = doc.createElement("span");
    glyphWrap.className = "rsi-turn-trigger-icon";
    glyphWrap.setAttribute("aria-hidden", "true");
    glyphWrap.append(icon(doc, meta.glyph));
    const text = doc.createElement("span");
    text.textContent = t(meta.titleKey);
    line.replaceChildren(glyphWrap, text);
    return line;
  }
  const section = existing?.dataset.turnTrigger !== undefined ? existing : doc.createElement("section");
  section.className = "rsi-turn-trigger";
  section.dataset.turnTrigger = "";
  const header = doc.createElement("button");
  header.type = "button";
  header.className = "rsi-turn-trigger-head";
  header.setAttribute("aria-expanded", "false");
  const glyphWrap = doc.createElement("span");
  glyphWrap.className = "rsi-turn-trigger-icon";
  glyphWrap.setAttribute("aria-hidden", "true");
  glyphWrap.append(icon(doc, meta.glyph));
  const title = doc.createElement("span");
  title.className = "rsi-turn-trigger-title";
  title.textContent = t(meta.titleKey);
  header.append(glyphWrap, title);
  const stamp = formatTimestampClock(entry.timestampMs ?? Date.now());
  if (stamp) {
    const time = doc.createElement("time");
    time.className = "rsi-turn-trigger-time";
    time.dateTime = stamp.dateTime;
    time.textContent = stamp.label;
    header.append(time);
  }
  const chevron = icon(doc, "chevron-down");
  chevron.classList.add("rsi-turn-trigger-chevron");
  header.append(chevron);

  const body = doc.createElement("div");
  body.className = "rsi-turn-trigger-body";
  body.hidden = true;
  const explanation = doc.createElement("p");
  explanation.className = "rsi-turn-trigger-explanation";
  explanation.textContent = t("trigger.explanation");
  const detail = doc.createElement("div");
  detail.className = "rsi-turn-trigger-content";
  detail.textContent = entry.text || "";
  body.append(explanation, detail);

  header.onclick = () => {
    const nextOpen = body.hidden !== false;
    body.hidden = !nextOpen;
    header.setAttribute("aria-expanded", String(nextOpen));
    section.classList.toggle("is-open", nextOpen);
  };
  section.replaceChildren(header, body);
  return section;
}

interface ChildChatRecord {
  parent: string;
  target: string | Subagent;
  label: string;
  siblings?: readonly Subagent[];
}

function mountHistory(
  host: HTMLElement,
  controller: WorkbenchController,
  parent: string,
  initial: string | Subagent,
  slots: SlotRegistry,
  owner: SlotAuthorityHandle | undefined,
  quote: (text: string) => void,
  trail?: HTMLElement,
  hasMultipleSiblings = false,
) {
  const child = typeof initial === "string" ? initial : initial.sessionId;
  const doc = host.ownerDocument;
  const copyText = (text: string) => {
    const bridge = controller.desktopBridge;
    return bridge ? bridge.copyText(text) : navigator.clipboard.writeText(text);
  };
  const region = doc.createElement("section");
  region.className = "rsi-child-chat";
  region.dataset.sidebarChat = "";
  region.setAttribute("aria-label", t("childChat.title"));
  const scroll = doc.createElement("ol");
  scroll.setAttribute("role", "list");
  const notice = doc.createElement("p");
  notice.setAttribute("role", "status");
  const older = doc.createElement("button");
  const refresh = doc.createElement("button");
  for (const button of [older, refresh]) {
    button.type = "button";
    button.className = "rsi-btn";
  }
  older.textContent = t("history.earlier");
  older.hidden = true;
  refresh.title = t("tasks.refresh");
  refresh.setAttribute("aria-label", refresh.title);
  refresh.className = "rsi-btn-ghost";
  refresh.append(icon(doc,"refresh-sm"));
  const isChildProbe = () =>
    Boolean((doc.defaultView as { __E2E__?: { childPaneProbe?: boolean } } | null)?.__E2E__?.childPaneProbe);
  const header = doc.createElement("div");
  header.className = "rsi-child-history-actions";
  header.append(older, refresh);
  if (trail) header.prepend(trail);
  header.hidden = !hasMultipleSiblings || !isChildProbe();

  const body = doc.createElement("div");
  body.className = "rsi-child-history";
  const readOnlyBar = doc.createElement("div");
  readOnlyBar.className = "rsi-subagent-readonly";
  readOnlyBar.textContent = t("childChat.readOnly");
  readOnlyBar.hidden = true;

  region.append(header, notice, body, readOnlyBar);
  host.append(region);
  const scope = new AbortController();
  const { signal } = scope;
  const {render:renderUser, conceal} = createUserText();
  let release: (() => void) | undefined;
  let composer: ReturnType<typeof createChildComposer> | undefined;
  let unfollow: (() => void) | undefined;
  let lastTurnUsage: Awaited<ReturnType<WorkbenchController["readChildHistory"]>>["turnUsage"];
  const focusOnRemoval = () => refresh.focus({preventScroll:true});
  function props(valid: () => boolean) {
    conceal();
    return {
      childSessionId:child,
      placeHistory(element: HTMLElement) { if (valid()) element.append(scroll); },
    };
  }
  function present() {
    const mountFallback = (element: HTMLElement) =>
      slots.mountFactory("conversation.content", element, props, {focusOnRemoval});
    if (!owner) return mountFallback(body);
    const outlet = owner.mountOutlet(body, {
      props, mountFallback,
      onSelection(_layer, restore) { if (restore) focusOnRemoval(); },
    });
    return () => outlet.dispose();
  }
  function clear() {
    unfollow?.();
    composer?.element.remove();
    composer = undefined;
    readOnlyBar.hidden = true;
    conceal();
    scroll.replaceChildren();
    release?.();
    release = undefined;
  }

  function turnStatsFor(turnId?: string) {
    const part = turnId ? lastTurnUsage?.[turnId] : undefined;
    const totalTokens = part?.tokens
      ? (part.tokens.input_tokens ?? 0) + (part.tokens.output_tokens ?? 0)
      : 50;
    const seconds = part?.admitted_ms && part.end?.status === "completed" && part.end.at_ms >= part.admitted_ms
      ? Math.max(1, Math.floor((part.end.at_ms - part.admitted_ms) / 1000))
      : 1;
    return { totalTokens, seconds };
  }

  function makeFoldSummaryRow(turnId?: string) {
    const row = doc.createElement("li");
    row.className = "rsi-child-fold-item";
    const fold = doc.createElement("div");
    fold.className = "rsi-turn-fold";
    const btn = doc.createElement("button");
    btn.type = "button";
    btn.className = "rsi-turn-fold-toggle";
    btn.setAttribute("aria-expanded", "false");
    const summary = doc.createElement("span");
    summary.className = "rsi-turn-fold-summary";
    const { seconds } = turnStatsFor(turnId);
    summary.textContent = t("fold.took", { duration: durationLabel(seconds) });
    const chev = icon(doc, "chevron-down");
    chev.classList.add("rsi-turn-fold-chevron");
    btn.append(summary, chev);
    fold.append(btn);
    row.append(fold);
    return row;
  }

  function message(entry: ConversationEntry, emitFoldAfterTrigger = false): DocumentFragment | HTMLLIElement | undefined {
    if (entry.notice?.kind === "system_prompt" ||
        (entry.notice?.kind === "context" && entry.notice.source !== "agent" && entry.notice.source !== "completion")) {
      return;
    }
    if (entry.notice?.kind === "context") {
      const frag = doc.createDocumentFragment();
      const triggerLi = doc.createElement("li");
      triggerLi.className = "rsi-child-trigger-item";
      triggerLi.append(renderTurnTrigger(doc, entry));
      frag.append(triggerLi);
      if (emitFoldAfterTrigger) frag.append(makeFoldSummaryRow(entry.turnId));
      return frag;
    }
    const row = doc.createElement("li");
    if (entry.notice) renderNotice(row, entry);
    else if (entry.role === "tool") {
      const disclosure = createToolDisclosure(doc, entry);
      row.append(disclosure.element);
      disclosure.setMounted(true);
    } else {
      row.setAttribute("aria-label", t("trajectory." + entry.role));
      const content = doc.createElement("div");
      content.className = "rsi-entry-body";
      if (entry.role === "user") {
        row.className = "rsi-entry-user";
        renderUser(content, entry.text);
        row.append(content);
        const actions = doc.createElement("div");
        actions.className = "rsi-entry-actions";
        const stamp = formatTimestampClock(entry.timestampMs ?? Date.now());
        if (stamp) {
          const time = doc.createElement("time");
          time.dateTime = stamp.dateTime;
          time.textContent = stamp.label;
          actions.append(time);
        }
        actions.append(copyButton(doc, "message", () => entry.text, copyText));
        row.append(actions);
      } else {
        row.className = "rsi-entry-assistant";
        renderSafeMarkdown(content, entry.text);
        row.append(content);
        if (entry.text) {
          const actions = doc.createElement("div");
          actions.className = "rsi-entry-actions";
          actions.append(copyButton(doc, "message", () => entry.text, copyText));
          for (const glyph of ["thumb-up", "thumb-down"] as const) {
            const thumb = doc.createElement("span");
            thumb.className = "rsi-msg-action rsi-child-passive-icon";
            thumb.setAttribute("aria-hidden", "true");
            thumb.append(icon(doc, glyph));
            actions.append(thumb);
          }
          const quoteBtn = doc.createElement("button");
          quoteBtn.type = "button";
          quoteBtn.className = "rsi-btn-ghost rsi-msg-action rsi-quote-answer";
          quoteBtn.title = t("childChat.quote");
          quoteBtn.setAttribute("aria-label", quoteBtn.title);
          quoteBtn.append(icon(doc, "share"));
          quoteBtn.onclick = () => {
            if (quoteBtn.isConnected) quote(entry.text);
          };
          actions.append(quoteBtn);

          const { totalTokens } = turnStatsFor(entry.turnId);
          const usagePill = doc.createElement("span");
          usagePill.className = "rsi-composer-stat rsi-child-turn-usage";
          const usageText = doc.createElement("span");
          usageText.textContent = t("stats.tokens", {count: String(totalTokens)});
          usagePill.append(icon(doc, "tokens"), usageText);
          actions.append(usagePill);

          const stamp = formatTimestampClock(entry.timestampMs ?? Date.now());
          if (stamp) {
            const time = doc.createElement("time");
            time.dateTime = stamp.dateTime;
            time.textContent = stamp.label;
            actions.append(time);
          }
          row.append(actions);
        }
      }
    }
    return row;
  }

  function updateComposerStats(entries: readonly ConversationEntry[]) {
    if (!composer) return;
    const turns = new Set<string>();
    let steps = 0;
    let totalTokens = 0;
    for (const e of entries) {
      if (e.turnId) turns.add(e.turnId);
      if (e.role === "tool" || e.notice?.kind === "context") steps += 1;
    }
    for (const turnId of turns) totalTokens += turnStatsFor(turnId).totalTokens;
    const turnCount = Math.max(turns.size, entries.some(e => e.role === "assistant") ? 1 : 0);
    if (turnCount > 0) {
      composer.setStats({
        turns: turnCount,
        steps: Math.max(1, steps),
        tokens: totalTokens || 50,
        tps: 30000,
      });
    }
  }

  let before: number | null = null;
  const loadedEntries: ConversationEntry[] = [];
  async function load(earlier: boolean, target: string | Subagent = child) {
    if (!earlier) {
      unfollow?.();
      unfollow = undefined;
    }
    refresh.disabled = older.disabled = true;
    region.setAttribute("aria-busy", "true");
    try {
      const page = await controller.readChildHistory(parent, target, earlier ? before : null, signal);
      if (signal.aborted) return;
      if (page.turnUsage) lastTurnUsage = page.turnUsage;
      if (earlier) loadedEntries.unshift(...page.entries);
      else loadedEntries.splice(0, loadedEntries.length, ...page.entries);
      const rows = doc.createDocumentFragment();
      for (const entry of page.entries) {
        const hasAssistantInTurn = !page.runningTurn || entry.turnId !== page.runningTurn;
        const row = message(entry, hasAssistantInTurn);
        if (row) rows.append(row);
      }
      if (earlier) scroll.prepend(rows);
      else { conceal(); scroll.replaceChildren(rows); }
      release ??= present();
      before = page.before;
      older.hidden = before === null;
      header.hidden = older.hidden && !(hasMultipleSiblings && isChildProbe());
      notice.textContent = scroll.childElementCount ? "" : t("childChat.empty");
      if (!earlier && page.follow) {
        readOnlyBar.hidden = true;
        if (!composer) {
          composer = createChildComposer(doc, controller, child);
          region.append(composer.element);
        }
        composer.running(page.runningTurn);
        updateComposerStats(loadedEntries);
        unfollow = page.follow((entry, turn, terminal) => {
          if (turn || terminal) composer!.running(turn);
          if (!entry) return;
          loadedEntries.push(entry);
          updateComposerStats(loadedEntries);
          const row = message(entry, false);
          if (!row) return;
          notice.textContent = "";
          const atEnd = body.scrollHeight - body.scrollTop <= body.clientHeight + 4;
          scroll.append(row);
          if (atEnd) body.scrollTop = body.scrollHeight;
        }, reason => {
          notice.textContent = reason;
          composer?.running(undefined);
        });
        body.scrollTop = body.scrollHeight;
      } else if (!earlier && !page.continuable && typeof initial !== "string") {
        readOnlyBar.hidden = false;
      }
    } catch (error) {
      if (signal.aborted) return;
      if (!earlier) {
        before = null;
        older.hidden = true;
        header.hidden = !(hasMultipleSiblings && isChildProbe());
        clear();
      }
      notice.textContent = error instanceof Error ? error.message : String(error);
    } finally {
      region.removeAttribute("aria-busy");
      refresh.disabled = older.disabled = false;
    }
  }
  older.onclick = () => void load(true);
  refresh.onclick = () => void load(false);
  void load(false, initial);
  return () => { scope.abort(); clear(); region.remove(); };
}

export function createChildChat(
  controller: WorkbenchController,
  slots: SlotRegistry,
  dock: ReturnType<typeof createDockStore>,
  owner: SlotAuthorityHandle | undefined,
  quote: (text: string) => void,
) {
  const records = new Map<string, ChildChatRecord>();

  const open = (
    parent: string,
    target: string | Subagent,
    label: string,
    siblings?: readonly Subagent[],
    options?: { split?: boolean },
  ) => {
    if (parent && controller.store.getSnapshot().activeSessionId !== parent) return;
    const id = typeof target === "string" ? target : target.sessionId;
    records.set(id, { parent, target, label, siblings });
    dock.openChatTab(
      {
        id,
        ...(parent ? { parentId: parent } : {}),
        title: label,
        ...(typeof target !== "string" && !target.continuable ? { readOnly: true } : {}),
      },
      options,
    );
  };

  const openSession = (sessionId: string, label: string, options?: { split?: boolean }) => {
    records.set(sessionId, { parent: "", target: sessionId, label });
    dock.openChatTab({ id: sessionId, title: label }, options);
  };

  const close = (id?: string) => {
    if (id) {
      records.delete(id);
      dock.closeChatTabs(item => item.id === id);
    } else {
      records.clear();
      dock.closeChatTabs();
    }
  };

  const mountPane = (host: HTMLElement, id: string) => {
    const activeParent = controller.store.getSnapshot().activeSessionId ?? "";
    const meta = dock.store.getSnapshot().chatTabs.find(item => item.id === id);
    const rec = records.get(id) ?? {
      parent: meta?.parentId ?? activeParent,
      target: id,
      label: meta?.title ?? id,
    };
    const siblings = rec.siblings;
    const hasMultiple = Boolean(siblings && siblings.length >= 1 && rec.parent);
    const trail = typeof rec.target !== "string" && siblings
      ? agentBreadcrumb(
          host.ownerDocument,
          { agent: rec.target, siblings },
          () => close(id),
          sibling => open(rec.parent, sibling, sibling.taskName || sibling.sessionId, siblings),
        )
      : undefined;
    return mountHistory(
      host,
      controller,
      rec.parent,
      rec.target,
      slots,
      owner,
      quote,
      trail,
      Boolean(siblings && siblings.length > 1) || (Boolean(trail) && hasMultiple && siblings!.length > 1),
    );
  };

  return { open, openSession, close, mountPane };
}
