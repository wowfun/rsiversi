import { groupActivity, toolActivity } from "./tool-activity.ts";
import { createdTask, type CreatedTask } from "./schedule-card.ts";
import { sharedEntryCount, type EntryList } from "../../models/conversation-entries.ts";
import { durationLabel } from "../../primitives/duration.ts";
import { isCount, type TurnUsagePart, type TokenCounts } from "../../models/usage.ts";
import { t } from "../../kernel/i18n.ts";
import { failureCopy } from "./failure-copy.ts";
import type {
  CollapseTiming,
  FoldedReplies,
  TranscriptViewMode,
} from "../../models/client-preferences.ts";
import type { ConversationEntry } from "../../models/session-store.ts";

import { collectEdits, type Edits } from "./changed-files-card.ts";
import { collectPresentedFiles, type PresentedFile } from "./presented-files.ts";
import { writtenPlan } from "./plan-view.ts";
import { turnTrigger } from "./recorded-notice.ts";
import { proposedAction, type ActionCard } from "./action-cards.ts";

export interface AssembledTurn {
  turnNumber: number;
  /** Transcript-local acceptance order. A standalone command retains the preceding ordinal. */
  ordinal: number;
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
  reasoningLine: string;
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
  answer?: ConversationEntry;
  turnId: string;
  /** One-based Session number, including turns before the loaded history. */
  sessionNumber: number;
  tokens?: TokenCounts;
  files?: readonly PresentedFile[];
  schedules?: readonly CreatedTask[];
  plan?: ReturnType<typeof writtenPlan>;
  edits?: Edits;
  compare: boolean;
}

type ToolActivity = ReturnType<typeof toolActivity>;

export interface StepDisclosure {
  kind: "step-fold";
  key: string;
  turnNumber: number;
  activity: "" | "context" | ToolActivity;
  /** The first two additional kinds are named. A third adds “and more”. */
  related?: ToolActivity[];
  reasoningLine: string;
  expanded: boolean;
  isStreaming: boolean;
}

function describeTool(step: StepDisclosure, entry: ConversationEntry, children: AssembledTurn["subcallsByEffect"]) {
  const kind = toolActivity(entry.toolName);
  if (!step.activity || step.activity === "context") step.activity = kind;
  else if (step.activity !== kind && !step.related?.includes(kind)) (step.related ??= []).push(kind);
  const nested = entry.effectId && children?.get(entry.effectId);
  if (nested) for (const child of nested) {
    if (step.related?.length === 3) break;
    describeTool(step, child, children);
  }
}

export function stepLabel(step: StepDisclosure) {
  if (!step.activity) return t(step.isStreaming ? "fold.working" : "fold.analysis");
  if (step.activity === "context") return t("fold.context");
  const first = t("fold.tool." + step.activity);
  if (!step.related) return first;
  const second = t("fold.tool." + step.related[0]).toLowerCase();
  if (step.related.length === 1) return t("fold.pair", {first, second});
  const third = t("fold.tool." + step.related[1]).toLowerCase();
  return t(step.related.length === 2 ? "fold.triple" : "fold.more", {first, second, third});
}

interface TurnFold {
  kind: "turn-fold";
  key: string;
  turnNumber: number;
  turnKey: string;
  stepCount: number;
  expanded: boolean;
  isStreaming: boolean;
  hasError: boolean;
  turnId?: string;
  reasoningLine: string;
}

interface TurnTrigger {
  kind: "turn-trigger";
  key: string;
  turnNumber: number;
  entry: ConversationEntry;
  work?: TurnFold;
  outcome?: true;
}

export type FoldedChatItem =
  | TurnFold
  | TurnTrigger
  | StepDisclosure
  | {kind: "action-card"; key: string; turnNumber: number; card: ActionCard}
  | {kind: "turn-tail"; key: string; turnNumber: number; tail: TurnTail}
  | {kind: "tool-fold"; key: string; turnNumber: number; count: number; expanded: boolean; depth:number; limit?:number;
     program?: {entry:ConversationEntry;activity:string;locked:boolean}}
  | {
      kind: "entry";
      key: string;
      turnNumber: number;
      entry: ConversationEntry;
      programSource?: boolean;
      displayText?: string;
      closing?: TurnTail;
      tail?: TurnTail;
      showReasoning: boolean;
      outcome?: "before" | "after";
      nested?: number;
    };

export function entryDisplayText(item: Extract<FoldedChatItem, {kind:"entry"}>) {
  return item.programSource ? t("tool.sourceResult") : item.displayText;
}

export function compactSnippet(text: string, limit: number, continued = false): string {
  const part = text.slice(0, limit * 2);
  const collapsed = part.replace(/\s+/g, " ").trim();
  if (!continued && part.length === text.length && collapsed.length <= limit) return collapsed;
  return collapsed.slice(0, limit - 1).trimEnd().replace(/[\uD800-\uDBFF]$/u, "") + "…";
}

function reasoningLine(text: string, streaming = false): string {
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
  // A line made only of emphasis markers leaves room for a later summary.
  for (let i = 0; i < line.length; i++) {
    if (line.startsWith("**", i)) i++;
    else if (/\S/.test(line[i]!)) return line;
  }
  return "";
}

export function reasoningPreview(text: string, streaming = false): string {
  return formatReasoningLine(reasoningLine(text, streaming));
}

export function formatReasoningLine(line: string): string {
  const limit = 140;
  // compactSnippet reads two widths plus evidence of continuation. Skip
  // emphasis pairs when finding that prefix, even across the boundary.
  let end = 2 * limit + 1;
  if (line.length > end) {
    for (let i = 0; i < end && i < line.length; i++) {
      if (line.startsWith("**", i)) {
        i++;
        end += 2;
      }
    }
    line = line.slice(0, end);
  }
  return compactSnippet(line.replaceAll("**", ""), limit);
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
      if (start <= same && (start === entries.length || beginsTurn(turn, entries.at(start)!))) break;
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
    const firstUser = current.userEntries[0];
    let triggerEntry: ConversationEntry | undefined;
    let stepCount = 0;
    let isStreaming = false;
    let hasError = false;

    for (const item of current.body) {
      if (item.streaming) isStreaming = true;
      if (item.notice && item.notice.kind !== "context" && item.notice.kind !== "system_prompt") hasNotice = true;
      if (item.isError) hasError = true;
      if (item.reasoning && /\S/.test(item.reasoning)) {
        stepCount += 1;
        if (!preview) preview = reasoningLine(item.reasoning);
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
        if (!firstUser && !triggerEntry && turnTrigger(item)) triggerEntry = item;
        else if (item.notice?.kind === "context" || item.notice?.kind === "system_prompt") stepCount += 1;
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
    const anchorEntryId = triggerEntry ? `trigger:${triggerEntry.id}`
      : firstUser?.id ?? finalAssistantEntry?.id ?? current.body[0]!.id;
    const turnKey = current.turnId ? `turn:${current.turnId}` : `turn:#${turnNumber}:${anchorEntryId}`;

    turns.push({
      turnNumber,
      ordinal: (turns.at(-1)?.ordinal ?? 0) + Number(current.body[0]?.notice?.kind !== "compact_command"),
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
      reasoningLine: preview,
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

const projectedCache = new WeakMap<readonly AssembledTurn[], Map<string, {usageVersion?: number; earlierTurns: number; rows: readonly FoldedChatItem[]}>>();

export function completedDuration(part?: Readonly<TurnUsagePart>) {
  if (part?.end?.status !== "completed") return null;
  const {admitted_ms:start,end:{at_ms:end}} = part;
  if (!isCount(start) || !isCount(end) || end < start) return null;
  return durationLabel(Math.max(1, Math.floor((end - start) / 1000)));
}

export function turnOutcome(part?: Readonly<TurnUsagePart>, duration = completedDuration(part)): string | undefined {
  const end = part?.end;
  if (!end) return;
  if (end.status !== "completed") {
    return "code" in end ? failureCopy(end.code) : t("fold." + end.status);
  }
  return duration ? t("fold.took", {duration}) : t("fold.completed");
}

export function stepSummary(item: TurnFold, outcome?: string) {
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
    if (earlier === turn.triggerEntry || (earlier.subcall && turn.subcallsByEffect?.has(earlier.subcall.parent_effect_id))) continue;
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
  {previous, earlierTurns = 0, lastTurnRunning = false, usageVersion, turnUsage, canOfferAction, turnControls}: {
    previous?: readonly AssembledTurn[];
    earlierTurns?: number;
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
  // Retain only the latest revision per policy for the same array of Turns.
  function cached(source: readonly AssembledTurn[]) {
    const hit = projectedCache.get(source)?.get(policyKey);
    if (hit && hit.usageVersion === usageVersion && hit.earlierTurns === earlierTurns) return hit.rows;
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
      if (row.turnNumber > first) break;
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
    const trigger:TurnTrigger | undefined = turn.triggerEntry && {
      kind:"turn-trigger", key:turn.anchorEntryId, turnNumber:turn.turnNumber, entry:turn.triggerEntry,
    };
    if (trigger) items.push(trigger);

    const running = turn.isStreaming || (isLastTurn && lastTurnRunning);
    const historical = !running && idx < delayFrom;
    const foldReplies = historical && policy.foldedReplies === "final";
    const stepCount = turn.stepCount + (foldReplies ? turn.intermediateReplies?.length ?? 0 : 0);
    const grouped = historical && stepCount > 0 && !isVerbose && !turn.interleaved;
    const expanded = !grouped || (manualDisclosures.get(turn.turnKey) ?? turn.hasError) === true;
    if (grouped) {
      const work:TurnFold = {
        kind: "turn-fold",
        key: `fold:${turn.turnKey}`,
        turnNumber: turn.turnNumber,
        turnKey: turn.turnKey,
        stepCount,
        expanded,
        isStreaming: running,
        hasError: turn.hasError,
        turnId:turn.turnId,
        reasoningLine: policy.viewMode === "compact" ? "" : turn.reasoningLine,
      };
      const notice = trigger?.entry.notice;
      if (trigger && notice?.kind === "context" && notice.source === "completion" && !work.reasoningLine) {
        trigger.work = work;
      } else items.push(work);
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
              activity:"", reasoningLine:"", isStreaming:false};
            items.push(step);
          }
          if (entry.role === "tool" && step.related?.length !== 3) {
            describeTool(step, entry, turn.subcallsByEffect);
          } else if (entry.role === "system" && !step.activity) {
            step.activity = "context";
          }
          if (reasoning && !step.reasoningLine && policy.viewMode !== "compact") {
            step.reasoningLine = reasoningLine(entry.reasoning!, entry.streaming);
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
        nested:depth, programSource:!!children,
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
      if (first?.kind === "entry") first.outcome = "before";
      else if (trigger) trigger.outcome = true;
      else if (turn.userEntries.length) {
        const prompt = items[bodyStart - 1];
        if (prompt?.kind === "entry") prompt.outcome = "after";
      }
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
      turnId:turn.turnId, sessionNumber:earlierTurns + turn.ordinal, compare:turn.compare,
      files:turn.presentedFiles, schedules:turn.schedules, plan:turn.plan, edits:turn.edits, tokens,
    };
    if (seq) {
      tail.seq = seq;
      if (turn.finalAssistantEntry) tail.answer = turn.finalAssistantEntry;
    }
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
    else items.push({kind:"turn-tail", key:`tail:${turn.turnId}`, turnNumber:turn.turnNumber, tail});
  }

  if (canCache) {
    Object.freeze(items);
    let byPolicy = projectedCache.get(turns);
    if (!byPolicy) {
      byPolicy = new Map();
      projectedCache.set(turns, byPolicy);
    }
    byPolicy.set(policyKey, {usageVersion, earlierTurns, rows:items});
  }

  return items;
}
