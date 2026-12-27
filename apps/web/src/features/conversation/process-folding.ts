import { groupActivity, toolActivity } from "./tool-activity.ts";
import { createdTask, type CreatedTask } from "./schedule-card.ts";
import { sharedEntryCount, type EntryList } from "../../models/conversation-entries.ts";
import { durationLabel } from "../../primitives/duration.ts";
import { isCount, type TurnUsagePart, type TokenCounts } from "../../models/usage.ts";
import { t, turnFailureReason } from "../../kernel/i18n.ts";
import type {
  CollapseTiming,
  FoldedReplies,
  TranscriptViewMode,
} from "../../models/client-preferences.ts";
import type { ConversationEntry } from "../../models/session-store.ts";

import { collectEdits, type Edits } from "./changed-files-card.ts";
import { collectPresentedFiles, type PresentedFile } from "./presented-files.ts";
import { writtenPlan } from "./plan-view.ts";
import { proposedAction, type ActionCard } from "./action-cards.ts";

export interface AssembledTurn {
  turnNumber: number;
  turnKey: string;
  turnId?: string;
  anchorEntryId: string;
  userEntries: ConversationEntry[];
  triggerEntry?: ConversationEntry;
  body: ConversationEntry[];
  subcallsByEffect?: ReadonlyMap<string, ConversationEntry[]>;
  finalAssistantEntry: ConversationEntry | null;
  intermediateReplies?: ConversationEntry[];
  interleaved: boolean;
  compare: boolean;
  presentedFiles?: readonly PresentedFile[];
  schedules?: readonly CreatedTask[];
  plan?: ReturnType<typeof writtenPlan>;
  edits?: Edits;
  hasNotice?: boolean;
  card?: ActionCard;
  reasoningPreview: string;
  stepCount: number;
  isStreaming: boolean;
  hasError: boolean;
}

export interface FoldingPolicy {
  viewMode: TranscriptViewMode;
  collapseTiming: CollapseTiming;
  foldedReplies: FoldedReplies;
}

export interface TurnTail {
  seq?: number;
  turnId: string;
  turnNumber: number;
  tokens?: TokenCounts;
  files?: readonly PresentedFile[];
  schedules?: readonly CreatedTask[];
  plan?: ReturnType<typeof writtenPlan>;
  edits?: Edits;
  compare: boolean;
}

export interface StepDisclosure {
  kind: "step-fold";
  key: string;
  turnNumber: number;
  activity: string;
  reasoningPreview: string;
  expanded: boolean;
  isStreaming: boolean;
}

export function stepLabel(step: StepDisclosure) {
  switch (step.activity) {
    case "": return t(step.isStreaming ? "fold.working" : "fold.think");
    case "context": return t("fold.context");
    case "work": return t("fold.activityWork");
    case "read": return t("fold.activityReadFiles");
    case "command": return t("fold.activityRunCommands");
    case "edit": return t("fold.activityEditFiles");
    case "search": return t("fold.activitySearch");
    default: return t("tool.activity." + step.activity);
  }
}

export type FoldedChatItem =
  | StepDisclosure
  | {kind: "action-card"; key: string; turnNumber: number; card: ActionCard}
  | {kind: "turn-trigger"; key: string; turnNumber: number; entry: ConversationEntry}
  | {kind: "turn-tail"; key: string; tail: TurnTail}
  | {kind: "tool-fold"; key: string; turnNumber: number; count: number; expanded: boolean; depth:number; limit?:number;
     program?: {entry:ConversationEntry;activity:string;locked:boolean}}
  | {
      kind: "entry";
      key: string;
      turnNumber: number;
      entry: ConversationEntry;
      displayText?: string;
      closing?: TurnTail;
      tail?: TurnTail;
      showReasoning: boolean;
      outcome?: "before" | "after";
      nested?: number;
    }
  | {
      kind: "turn-fold";
      key: string;
      turnNumber: number;
      turnKey: string;
      stepCount: number;
      expanded: boolean;
      isStreaming: boolean;
      hasError: boolean;
      turnId?: string;
      reasoningPreview: string;
    };

export function compactSnippet(text: string, limit: number, continued = false): string {
  const part = text.slice(0, limit * 2);
  const collapsed = part.replace(/\s+/g, " ").trim();
  if (!continued && part.length === text.length && collapsed.length <= limit) return collapsed;
  return collapsed.slice(0, limit - 1).trimEnd().replace(/[\uD800-\uDBFF]$/u, "") + "…";
}

export function reasoningPreview(text: string, streaming = false): string {
  let line = "";
  if (streaming) {
    // Walk back over complete lines in the most recent paragraph.
    let end = text.lastIndexOf("\n");
    while (end >= 0) {
      const before = end ? text.lastIndexOf("\n", end - 1) : -1;
      const part = text.slice(before + 1, end);
      if (/\S/.test(part)) line = part;
      else if (line) break;
      end = before;
    }
  } else {
    const start = text.search(/\S/);
    if (start < 0) return "";
    const end = text.indexOf("\n", start);
    line = text.slice(start, end < 0 ? undefined : end);
  }
  return compactSnippet(line.replaceAll("**", ""), 140);
}

const turnCache = new WeakMap<EntryList, {turns: AssembledTurn[]; coding: boolean; cards: boolean}>();

function beginsTurn(previous: Pick<AssembledTurn, "turnId" | "body">, entry: ConversationEntry) {
  if (entry.notice?.kind === "compact_command" || previous.body[0]?.notice?.kind === "compact_command") return true;
  return entry.turnId && previous.turnId
    ? entry.turnId !== previous.turnId
    : entry.role === "user" && previous.body.length > 0;
}
export function assembleConversationTurns(
  entries: EntryList,
  previous?: EntryList,
  coding = true,
  cards = true,
): AssembledTurn[] {
  const cached = turnCache.get(entries);
  if (cached?.coding === coding && cached.cards === cards) return cached.turns;

  let turns: AssembledTurn[];
  let start = 0;
  const base = previous && turnCache.get(previous);
  const prior = base?.coding === coding && base.cards === cards ? base.turns : undefined;
  const same = previous && prior?.length ? sharedEntryCount(previous, entries) : 0;
  if (same && previous && prior) {
    if (same === previous.length && same === entries.length) {
      turnCache.set(entries, base!);
      return prior;
    }
    // Walk back from the usual edit site at the end. A new entry may extend
    // the last matching turn, even if all of its previous entries survived.
    let keep = prior.length;
    start = previous.length;
    while (keep) {
      const turn = prior[keep - 1]!;
      const canCoalesceCompletion = start < entries.length
        && !turn.userEntries.length
        && turn.triggerEntry?.notice?.kind === "context"
        && turn.triggerEntry.notice.source === "completion"
        && entries.at(start)!.role !== "user";
      if (!canCoalesceCompletion && start <= same && (start === entries.length || beginsTurn(turn, entries.at(start)!))) break;
      start -= turn.userEntries.length + turn.body.length;
      keep--;
    }
    turns = prior.slice(0, keep);
  } else turns = [];
  let current: {
    turnId?: string;
    userEntries: ConversationEntry[];
    body: ConversationEntry[];
  } | null = null;

  const flush = () => {
    if (!current) return;
    const turnNumber = turns.length + 1;

    let finalAssistantEntry: ConversationEntry | null = null;
    let intermediateReplies: ConversationEntry[] | undefined;
    let card: ActionCard | undefined;
    let interleaved = false;
    let compare = false;
    let presented: Map<string, PresentedFile> | undefined;
    let schedules: CreatedTask[] | undefined;
    let subcallsByEffect: Map<string, ConversationEntry[]> | undefined;
    let plan:AssembledTurn["plan"];
    let edits:Edits | undefined;
    let hasNotice = false;
    let preview = "";
    let stepCount = 0;
    let isStreaming = false;
    let hasError = false;

    for (const item of current.body) {
      if (item.streaming) isStreaming = true;
      if (item.notice && item.notice.kind !== "context" && item.notice.kind !== "system_prompt") hasNotice = true;
      if (item.isError) hasError = true;
      if (item.reasoning && /\S/.test(item.reasoning)) {
        stepCount += 1;
        if (!preview) preview = reasoningPreview(item.reasoning);
      }
      if (item.role === "tool") {
        compare = coding;
        if (item.toolName === "present") presented = collectPresentedFiles(item, presented);
        else if (item.toolName === "schedule_create") {
          const task=createdTask(item);
          if (task) (schedules??=[]).push(task);
        }
        else if (item.toolName === "plan_write") plan = writtenPlan(item) ?? plan;
        else if (coding && (item.toolName === "write" || item.toolName === "edit" || item.toolName === "apply_patch")) {
          edits = collectEdits(item, edits);
        }
        if (item.subcall) {
          subcallsByEffect ??= new Map();
          const parent = item.subcall.parent_effect_id;
          const siblings = subcallsByEffect.get(parent);
          if (siblings) siblings.push(item); else subcallsByEffect.set(parent, [item]);
        }
        stepCount += 1;
      } else if (item.role === "system") {
        if (item.notice?.kind === "context" || item.notice?.kind === "system_prompt") stepCount += 1;
      } else if (item.role === "user") {
        interleaved = true;
      } else if (item.text || item.historicalSurface) {
        if (cards) card ??= proposedAction(item);
        if (finalAssistantEntry) (intermediateReplies ??= []).push(finalAssistantEntry);
        finalAssistantEntry = item;
      }
    }

    if (subcallsByEffect) {
      const effects = new Set<string>();
      for (const entry of current.body) if (entry.effectId && entry.role === "tool") effects.add(entry.effectId);
      for (const [parent, children] of subcallsByEffect) {
        if (effects.has(parent)) children.sort((a, b) => a.subcall!.ordinal - b.subcall!.ordinal);
        else subcallsByEffect.delete(parent);
      }
    }
    const firstUser = current.userEntries[0];
    const triggerEntry = !firstUser
      ? current.body.find(item => {
          const s = item.notice?.kind === "context" ? item.notice.source : undefined;
          return s === "agent" || s === "completion" || s === "continuation"
            || s === "application";
        })
      : undefined;
    const anchorEntryId = firstUser?.id ?? triggerEntry?.id ?? finalAssistantEntry?.id ?? current.body[0]!.id;
    const turnKey = current.turnId ? `turn:${current.turnId}` : `turn:#${turnNumber}:${anchorEntryId}`;
    let ctxEnd = 0;
    while (ctxEnd < current.body.length && current.body[ctxEnd]!.notice?.kind === "context") ctxEnd++;
    if (ctxEnd > 1) {
      const rank = (e: ConversationEntry) => {
        const s = e.notice?.kind === "context" ? e.notice.source : "";
        return s === "agent_instructions" ? 0 : s === "runtime_context" ? 1 : s === "plugin_context" ? 2 : s === "skill_catalog" ? 3 : 99;
      };
      let outOfOrder = false;
      for (let i = 1; i < ctxEnd; i++) {
        if (rank(current.body[i]!) < rank(current.body[i - 1]!)) { outOfOrder = true; break; }
      }
      if (outOfOrder) {
        const sorted = current.body.slice(0, ctxEnd).sort((a, b) => rank(a) - rank(b));
        current.body.splice(0, ctxEnd, ...sorted);
      }
    }

    const prev = turns.at(-1);
    const isCompletionTurn = !firstUser
      && triggerEntry?.notice?.kind === "context"
      && triggerEntry.notice.source === "completion";
    const prevIsCompletionTurn = Boolean(
      prev && !prev.userEntries.length
      && prev.triggerEntry?.notice?.kind === "context"
      && prev.triggerEntry.notice.source === "completion",
    );
    if (prev && isCompletionTurn && prevIsCompletionTurn) {
      const nextIntermediate = prev.intermediateReplies ? [...prev.intermediateReplies] : [];
      if (prev.finalAssistantEntry && (finalAssistantEntry || intermediateReplies?.length)) {
        nextIntermediate.push(prev.finalAssistantEntry);
      }
      if (intermediateReplies?.length) nextIntermediate.push(...intermediateReplies);
      const nextFinal = finalAssistantEntry ?? prev.finalAssistantEntry;
      let mergedSubcalls = prev.subcallsByEffect;
      if (subcallsByEffect) {
        const map = new Map(prev.subcallsByEffect);
        for (const [k, v] of subcallsByEffect) map.set(k, v);
        mergedSubcalls = map;
      }
      const mergedFiles = prev.presentedFiles && presented
        ? [...prev.presentedFiles, ...presented.values()]
        : prev.presentedFiles ?? (presented && Array.from(presented.values()));
      turns[turns.length - 1] = {
        ...prev,
        turnId: current.turnId ?? prev.turnId,
        body: [...prev.body, ...current.body],
        subcallsByEffect: mergedSubcalls,
        finalAssistantEntry: nextFinal,
        intermediateReplies: nextIntermediate.length ? nextIntermediate : undefined,
        interleaved: prev.interleaved || interleaved,
        compare: prev.compare || compare,
        presentedFiles: mergedFiles,
        schedules: prev.schedules && schedules ? [...prev.schedules,...schedules] : prev.schedules ?? schedules,
        plan: plan ?? prev.plan,
        edits: edits ?? prev.edits,
        hasNotice: Boolean(prev.hasNotice || hasNotice),
        card: prev.card ?? card,
        reasoningPreview: prev.reasoningPreview || preview,
        stepCount: prev.stepCount + stepCount,
        isStreaming,
        hasError: prev.hasError || hasError,
      };
      current = null;
      return;
    }

    turns.push({
      turnNumber,
      turnKey,
      turnId: current.turnId,
      anchorEntryId,
      userEntries: current.userEntries,
      ...(triggerEntry && { triggerEntry }),
      body: current.body,
      subcallsByEffect,
      finalAssistantEntry,
      intermediateReplies,
      interleaved,
      compare,
      presentedFiles: presented && Array.from(presented.values()),
      schedules,
      plan, edits, hasNotice,
      card,
      reasoningPreview: preview,
      stepCount,
      isStreaming,
      hasError,
    });
    current = null;
  };

  for (let index = start; index < entries.length; index++) {
    const entry = entries.at(index)!;
    if (current && beginsTurn(current, entry)) flush();
    current ??= {turnId:entry.turnId, userEntries:[], body:[]};
    current.turnId ??= entry.turnId;
    if (entry.role === "user" && !current.body.length) current.userEntries.push(entry);
    else current.body.push(entry);
  }
  flush();

  turnCache.set(entries, {turns,coding,cards});
  return turns;
}

const projectedCache = new WeakMap<readonly AssembledTurn[], Map<string, {usageVersion?: number, rows: readonly FoldedChatItem[]}>>();

export function turnOutcome(part?: Readonly<TurnUsagePart>): string | undefined {
  const end = part?.end;
  if (!end) return;
  if (end.status !== "completed") {
    const label = t("fold." + end.status);
    return "code" in end ? label + " · " + turnFailureReason(end.code) : label;
  }
  const start = part.admitted_ms;
  if (!isCount(start) || !isCount(end.at_ms) || end.at_ms < start) return t("fold.completed");
  const seconds = Math.max(1, Math.floor((end.at_ms - start) / 1000));
  const duration = durationLabel(seconds);
  return t("fold.took", {duration});
}

export function stepSummary(item: Extract<FoldedChatItem, {kind:"turn-fold"}>, outcome?: string) {
  const count = item.stepCount;
  const steps = t(count === 1 ? "fold.oneStep" : "fold.steps", {count});
  const status = outcome ?? t(item.hasError ? "fold.failed" : item.isStreaming ? "fold.working" : "fold.completed");
  return t("fold.withSteps", {status,steps});
}

function showsReply(entry: ConversationEntry) {
  return entry.role === "assistant" && (entry.text || entry.historicalSurface);
}

function isWork(entry: ConversationEntry) {
  return entry.role === "tool" || entry.notice?.kind === "context" || entry.notice?.kind === "system_prompt"
    || entry.role === "assistant" && !!entry.reasoning && /\S/.test(entry.reasoning);
}

/** A streaming reply may finish a group that started with an earlier call. */
export function focusedStep(turn:AssembledTurn, reply:ConversationEntry) {
  const index = turn.body.findLastIndex(entry => entry.id === reply.id ||
    (reply.effectId && entry.role === "assistant" && reply.effectId === entry.effectId));
  if (index < 0) return;
  let first = turn.body[index]!;
  for (let i = index - 1; i >= 0; i--) {
    const earlier = turn.body[i]!;
    if (earlier.subcall && turn.subcallsByEffect?.has(earlier.subcall.parent_effect_id)) continue;
    if (!isWork(earlier) || showsReply(earlier)) break;
    first = earlier;
  }
  return "step:" + first.id;
}

/**
 * Projects assembled turns into a flat virtualizable Chat item list according to
 * `Compact | Standard | Detailed | Verbose` policy without mutating or re-folding turns.
 */
export function projectFoldedChatItems(
  turns: readonly AssembledTurn[],
  policy: FoldingPolicy,
  manualDisclosures: ReadonlyMap<string, boolean | number>,
  {previous, lastTurnRunning = false, usageVersion, turnUsage, canOfferAction, turnControls}: {
    previous?: readonly AssembledTurn[];
    lastTurnRunning?: boolean;
    usageVersion?: number;
    turnUsage?(turnId: string): TokenCounts | undefined;
    canOfferAction?(turnId: string): boolean;
    turnControls?: boolean;
  } = {},
): readonly FoldedChatItem[] {
  let canCache = manualDisclosures.size === 0;
  const policyKey = canCache
    ? `${policy.viewMode}\0${policy.collapseTiming}\0${policy.foldedReplies}\0${Number(lastTurnRunning)}${turnControls ? "+" : ""}${turnUsage ? "u" : ""}`
    : "";
  // The full key is (policyKey, usageVersion). Retain only the latest
  // revision per policy while observing the same array of Turns.
  function cached(source: readonly AssembledTurn[]) {
    const hit = projectedCache.get(source)?.get(policyKey);
    if (hit && hit.usageVersion === usageVersion) return hit.rows;
  }
  const hit = canCache && cached(turns);
  if (hit) return hit;

  const isVerbose = policy.viewMode === "verbose";
  const foldBoundary = (list: readonly AssembledTurn[]) => policy.collapseTiming === "next-input" && !isVerbose
    ? Math.max(0, list.findLastIndex(turn => turn.userEntries.length > 0 || turn.interleaved)) : list.length;
  const delayFrom = foldBoundary(turns);
  const items: FoldedChatItem[] = [];
  const prior = canCache && previous && cached(previous);
  let first = 0;
  if (prior && previous) {
    // A new input can close the preceding turn without changing its entries.
    const end = Math.min(delayFrom, foldBoundary(previous),
      Math.min(turns.length, previous.length) - Number(lastTurnRunning));
    while (first < end && turns[first] === previous[first]) first++;
    for (const row of prior) {
      if ((row.kind === "turn-tail" ? row.tail.turnNumber : row.turnNumber) > first) break;
      items.push(row);
    }
  }

  for (let idx = first; idx < turns.length; idx++) {
    const turn = turns[idx]!;
    const isLastTurn = idx === turns.length - 1;

    for (const userEntry of turn.userEntries) {
      items.push({
        kind: "entry",
        key: userEntry.id,
        turnNumber: turn.turnNumber,
        entry: userEntry,
        showReasoning: false,
      });
    }
    if (turn.triggerEntry) {
      items.push({
        kind: "turn-trigger",
        key: `trigger:${turn.triggerEntry.id}`,
        turnNumber: turn.turnNumber,
        entry: turn.triggerEntry,
      });
    }

    const running = turn.isStreaming || (isLastTurn && lastTurnRunning);
    const historical = !running && idx < delayFrom;
    const foldReplies = historical && policy.foldedReplies === "final";
    const stepCount = turn.stepCount + (foldReplies ? turn.intermediateReplies?.length ?? 0 : 0);
    const grouped = historical && stepCount > 0 && !isVerbose && !turn.interleaved;
    const expanded = !grouped || (manualDisclosures.get(turn.turnKey) ?? turn.hasError) === true;
    if (grouped) {
      items.push({
        kind: "turn-fold",
        key: `fold:${turn.turnKey}`,
        turnNumber: turn.turnNumber,
        turnKey: turn.turnKey,
        stepCount,
        expanded,
        isStreaming: running,
        hasError: turn.hasError,
        turnId:turn.turnId,
        reasoningPreview: policy.viewMode === "compact" ? "" : turn.reasoningPreview,
      });
    }

    const bodyStart = items.length;
    if (expanded) {
      const groupSteps = !isVerbose && (historical || policy.viewMode !== "detailed");
      let step: StepDisclosure | undefined;
      for (const entry of turn.body) {
        if (entry === turn.triggerEntry) continue;
        if (entry.subcall && turn.subcallsByEffect?.has(entry.subcall.parent_effect_id)) continue;
        if (!groupSteps) {
          appendCall(entry, 0);
          continue;
        }
        const response = showsReply(entry);
        const work = isWork(entry);
        const reasoning = work && entry.role === "assistant";
        if (work) {
          if (!step) {
            const key = "step:" + entry.id;
            step = {kind:"step-fold", key, turnNumber:turn.turnNumber,
              expanded:(manualDisclosures.get(key) ?? turn.hasError) === true,
              activity:"", reasoningPreview:"", isStreaming:false};
            items.push(step);
          }
          if (entry.role === "tool") {
            const activity = toolActivity(entry.toolName);
            step.activity = step.activity && step.activity !== activity ? "work" : activity;
          } else if (entry.role === "system" && !step.activity) {
            step.activity = "context";
          }
          if (reasoning && !step.reasoningPreview && policy.viewMode !== "compact") {
            step.reasoningPreview = reasoningPreview(entry.reasoning!, entry.streaming);
          }
          if (!response) {
            if (step.expanded) appendCall(entry, 0);
            continue;
          }
        }
        // Keep a reply in its original article even when the reasoning that
        // precedes it belongs to a collapsed run.
        if (response) {
          items.push({kind:"entry", key:entry.id, turnNumber:turn.turnNumber, entry,
            showReasoning:Boolean(reasoning && step?.expanded)});
        } else appendCall(entry, 0);
        step = undefined;
      }
      if (step) step.isStreaming = running;
    } else if (turn.hasNotice) {
      for (const entry of turn.body) {
        if (entry === turn.finalAssistantEntry || (entry.role === "assistant" && !foldReplies && entry.text) ||
          (entry.notice && entry.notice.kind !== "context" && entry.notice.kind !== "system_prompt")) {
          items.push({kind:"entry", key:entry.id, turnNumber:turn.turnNumber, entry, showReasoning:false});
        }
      }
    } else {
      if (!foldReplies && turn.intermediateReplies) {
        for (const entry of turn.intermediateReplies) {
          items.push({kind:"entry", key:entry.id, turnNumber:turn.turnNumber, entry, showReasoning:false});
        }
      }
      const entry = turn.finalAssistantEntry;
      if (entry) items.push({kind:"entry", key:entry.id, turnNumber:turn.turnNumber, entry, showReasoning:false});
    }
    function appendCall(entry:ConversationEntry, depth:number) {
      const children = entry.effectId && turn.subcallsByEffect?.get(entry.effectId);
      const key = children ? `subcalls:${turn.turnKey}:${entry.effectId}` : "";
      if (children) {
        const expanded = isVerbose || manualDisclosures.get(key) === true;
        items.push({kind:"tool-fold", key, turnNumber:turn.turnNumber, depth, count:children.length, expanded,
          program:{entry,activity:groupActivity(children),locked:isVerbose}});
        if (!expanded) return;
      }
      items.push({kind:"entry", key:entry.id, turnNumber:turn.turnNumber, entry,
        nested:depth, displayText:children ? t("tool.sourceResult") : undefined,
        showReasoning:Boolean(entry.reasoning)});
      if (!children) return;
      const more = "more:" + key;
      const limit = children.length <= 24 ? children.length : Number(manualDisclosures.get(more) ?? 20);
      for (let i = 0; i < children.length && i < limit; i++) appendCall(children[i]!, depth + 1);
      if (limit < children.length) items.push({
        kind:"tool-fold", key:more, depth, turnNumber:turn.turnNumber, count:children.length - limit,
        expanded:false, limit,
      });
    }
    if (!running && !grouped && turn.turnId) {
      const first = items[bodyStart];
      const anchor = first ?? items[bodyStart - 1];
      if (anchor?.kind === "entry") anchor.outcome = first ? "before" : "after";
    }
    if (turn.card) {
      canCache = false;
      if (!running && turn.turnId && canOfferAction?.(turn.turnId)) {
        const card = turn.card;
        for (let i = bodyStart; i < items.length; i++) {
          const row = items[i]!;
          if (row.kind === "entry" && row.entry.factSeq === card.answer) {
            row.displayText = card.visibleText;
            break;
          }
        }
        items.push({kind:"action-card", key:"card:" + card.answer, turnNumber:turn.turnNumber, card});
      }
    }
    if (running || !turn.turnId) continue;
    const tokens = turnUsage?.(turn.turnId);
    const closing = turnControls
      ? turn.finalAssistantEntry ?? turn.body.at(-1) ?? turn.userEntries.at(-1)
      : undefined;
    const seq = closing?.imported ? undefined : closing?.factSeq;
    if (!tokens && !turn.compare && !turn.presentedFiles && !turn.schedules && !turn.plan && !seq) continue;
    const tail: TurnTail = {
      turnId:turn.turnId, turnNumber:turn.turnNumber, compare:turn.compare,
      files:turn.presentedFiles, schedules:turn.schedules, plan:turn.plan, edits:turn.edits, tokens,
    };
    if (seq) tail.seq = seq;
    const last = items.at(-1);
    if ((tail.files || tail.edits) && turn.finalAssistantEntry) {
      for (let i = items.length - 1; i >= bodyStart; i--) {
        const row = items[i]!;
        if (row.kind === "entry" && row.entry === turn.finalAssistantEntry) {
          row.closing = tail;
          break;
        }
      }
    }
    if (last?.kind === "entry" && last.entry === turn.finalAssistantEntry) last.tail = tail;
    else items.push({kind:"turn-tail", key:`tail:${turn.turnId}`, tail});
  }

  if (canCache) {
    Object.freeze(items);
    let byPolicy = projectedCache.get(turns);
    if (!byPolicy) {
      byPolicy = new Map();
      projectedCache.set(turns, byPolicy);
    }
    byPolicy.set(policyKey, {usageVersion, rows:items});
  }

  return items;
}
