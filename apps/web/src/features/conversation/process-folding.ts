import { localeStore, t } from "../../kernel/i18n.ts";
import type {
  CollapseTiming,
  FoldedReplies,
  TranscriptViewMode,
} from "../../models/client-preferences.ts";
import type { ConversationEntry } from "../../models/session-store.ts";

import { collectPresentedFiles, type PresentedFile } from "./presented-files.ts";

export interface AssembledTurn {
  turnNumber: number;
  turnKey: string;
  turnId?: string;
  anchorEntryId: string;
  promptSnippet: string;
  replySnippet: string;
  userEntries: ConversationEntry[];
  processEntries: ConversationEntry[];
  subcallsByEffect?: ReadonlyMap<string, ConversationEntry[]>;
  finalAssistantEntry: ConversationEntry | null;
  hasReasoning: boolean;
  hasTool: boolean;
  presentedFiles?: readonly PresentedFile[];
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

export type FoldedChatItem =
  | {kind: "tool-fold"; key: string; turnNumber: number; count: number; expanded: boolean}
  | {kind: "presented-files"; key: string; files: readonly PresentedFile[]}
  | {kind: "changed-files"; key: string; turnNumber: number; turnId: string}
  | {
      kind: "entry";
      key: string;
      turnNumber: number;
      entry: ConversationEntry;
      showReasoningPreview: boolean;
      nested?: boolean;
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
      summaryText: string;
      reasoningPreview: string;
    };

function compactSnippet(text: string | undefined, maxLen: number): string {
  if (!text) return "";
  const collapsed = text.replace(/\s+/g, " ").trim();
  if (collapsed.length <= maxLen) return collapsed;
  return collapsed.slice(0, Math.max(0, maxLen - 1)) + "…";
}

function firstReasoningLine(reasoning: string | undefined): string {
  if (!reasoning) return "";
  for (const line of reasoning.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (trimmed) return compactSnippet(trimmed, 140);
  }
  return "";
}

const singleArrayCache = new WeakMap<readonly ConversationEntry[], AssembledTurn[]>();

/**
 * Groups flat conversation entries into ordered turns in a single O(N) pass.
 * Memoized by input array reference so Compact / Standard / Verbose switches
 * never re-fold or re-scan raw entries.
 */
export function assembleConversationTurns(
  entries: readonly ConversationEntry[],
): AssembledTurn[] {
  const cached = singleArrayCache.get(entries);
  if (cached) return cached;

  const turns: AssembledTurn[] = [];
  let current: {
    turnId?: string;
    userEntries: ConversationEntry[];
    assistantAndTools: ConversationEntry[];
  } | null = null;

  const flush = () => {
    if (!current) return;
    const turnNumber = turns.length + 1;

    // Identify the final visible assistant text reply in this turn (if any).
    let finalAssistantIdx = -1;
    for (let i = current.assistantAndTools.length - 1; i >= 0; i--) {
      const candidate = current.assistantAndTools[i]!;
      if (candidate.role === "assistant" && (candidate.text || candidate.streaming || candidate.historicalSurface)) {
        finalAssistantIdx = i;
        break;
      }
    }

    const finalAssistantEntry = finalAssistantIdx >= 0 ? current.assistantAndTools[finalAssistantIdx]! : null;
    const processEntries: ConversationEntry[] = [];
    let hasReasoning = false;
    let hasTool = false;
    let presented: Map<string, PresentedFile> | undefined;
    let subcallsByEffect: Map<string, ConversationEntry[]> | undefined;
    let reasoningPreview = "";
    let stepCount = 0;
    let isStreaming = false;
    let hasError = false;

    for (let i = 0; i < current.assistantAndTools.length; i++) {
      const item = current.assistantAndTools[i]!;
      if (item.streaming) isStreaming = true;
      if (item.isError) hasError = true;
      if (item.reasoning) {
        hasReasoning = true;
        stepCount += 1;
        if (!reasoningPreview) reasoningPreview = firstReasoningLine(item.reasoning);
      }
      if (item.role === "tool") {
        hasTool = true;
        if (item.toolName === "present") presented = collectPresentedFiles(item, presented);
        if (item.subcall) {
          subcallsByEffect ??= new Map();
          const parent = item.subcall.parent_effect_id;
          const siblings = subcallsByEffect.get(parent);
          if (siblings) siblings.push(item); else subcallsByEffect.set(parent, [item]);
        }
        stepCount += 1;
        processEntries.push(item);
      } else if (i !== finalAssistantIdx) {
        if (item.role === "assistant" || item.role === "system") {
          stepCount += 1;
          processEntries.push(item);
        }
      }
    }

    if (subcallsByEffect) {
      const effects = new Set<string>();
      for (const entry of processEntries) if (entry.effectId && entry.role === "tool") effects.add(entry.effectId);
      for (const [parent, children] of subcallsByEffect) {
        if (effects.has(parent)) children.sort((a, b) => a.subcall!.ordinal - b.subcall!.ordinal);
        else subcallsByEffect.delete(parent);
      }
    }
    const firstUser = current.userEntries[0];
    const anchorEntryId = firstUser?.id ?? finalAssistantEntry?.id ?? current.assistantAndTools[0]!.id;
    const turnKey = current.turnId ? `turn:${current.turnId}` : `turn:#${turnNumber}:${anchorEntryId}`;

    turns.push({
      turnNumber,
      turnKey,
      turnId: current.turnId,
      anchorEntryId,
      promptSnippet: compactSnippet(firstUser?.promptText ?? firstUser?.text, 140),
      replySnippet: compactSnippet(finalAssistantEntry?.text, 220),
      userEntries: current.userEntries,
      processEntries,
      subcallsByEffect,
      finalAssistantEntry,
      hasReasoning,
      hasTool,
      presentedFiles: presented && Array.from(presented.values()),
      reasoningPreview,
      stepCount,
      isStreaming,
      hasError,
    });
    current = null;
  };

  for (const entry of entries) {
    if (entry.role === "user") {
      if (current && (current.assistantAndTools.length > 0 || (entry.turnId && current.turnId && entry.turnId !== current.turnId))) {
        flush();
      }
      if (!current) {
        current = { turnId: entry.turnId, userEntries: [], assistantAndTools: [] };
      } else if (!current.turnId && entry.turnId) {
        current.turnId = entry.turnId;
      }
      current.userEntries.push(entry);
    } else {
      if (!current) {
        current = { turnId: entry.turnId, userEntries: [], assistantAndTools: [] };
      } else if (entry.turnId && current.turnId && entry.turnId !== current.turnId) {
        flush();
        current = { turnId: entry.turnId, userEntries: [], assistantAndTools: [] };
      } else if (!current.turnId && entry.turnId) {
        current.turnId = entry.turnId;
      }
      current.assistantAndTools.push(entry);
    }
  }
  flush();

  singleArrayCache.set(entries, turns);
  return turns;
}

const summaryTextCache = new Map<string, string>();
const projectedCache = new WeakMap<readonly AssembledTurn[], Map<string, readonly FoldedChatItem[]>>();

function cachedStepSummary(locale: string, key: string, count: number): string {
  const cacheKey = `${locale}\0${key}\0${count}`;
  let text = summaryTextCache.get(cacheKey);
  if (text === undefined) {
    const steps = t(count === 1 ? "fold.oneStep" : "fold.steps", {count});
    text = t(key, {steps});
    if (summaryTextCache.size > 512) summaryTextCache.clear();
    summaryTextCache.set(cacheKey, text);
  }
  return text;
}

/**
 * Projects assembled turns into a flat virtualizable Chat item list according to
 * `Compact | Standard | Detailed | Verbose` policy without mutating or re-folding turns.
 */
export function projectFoldedChatItems(
  turns: readonly AssembledTurn[],
  policy: FoldingPolicy,
  manualDisclosures: ReadonlyMap<string, boolean>,
  lastTurnRunning = false,
): readonly FoldedChatItem[] {
  const locale = localeStore.getSnapshot();
  const canCache = manualDisclosures.size === 0;
  const policyKey = canCache
    ? `${locale}\0${policy.viewMode}\0${policy.collapseTiming}\0${policy.foldedReplies}\0${Number(lastTurnRunning)}`
    : "";
  if (canCache) {
    const hit = projectedCache.get(turns)?.get(policyKey);
    if (hit) return hit;
  }

  const isVerbose = policy.viewMode === "verbose";
  const isCompact = policy.viewMode === "compact";
  const settledReasoningPreview = !isCompact;
  const items: FoldedChatItem[] = [];

  for (let idx = 0; idx < turns.length; idx++) {
    const turn = turns[idx]!;
    const isLastTurn = idx === turns.length - 1;

    for (const userEntry of turn.userEntries) {
      items.push({
        kind: "entry",
        key: userEntry.id,
        turnNumber: turn.turnNumber,
        entry: userEntry,
        showReasoningPreview: false,
      });
    }

    const hasProcess = turn.processEntries.length > 0 || turn.hasReasoning;
    const running = turn.isStreaming || (isLastTurn && lastTurnRunning);
    const completed = !running;
    const collapseAllowedByTiming = policy.collapseTiming === "next-input" ? !isLastTurn : true;
    const shouldFoldByDefault =
      !isVerbose
      && hasProcess
      && completed
      && !turn.hasError
      && collapseAllowedByTiming;

    const manual = manualDisclosures.get(turn.turnKey);
    const expanded = isVerbose
      ? true
      : manual !== undefined
        ? manual
        : !shouldFoldByDefault;

    if (!isVerbose && hasProcess) {
      const summaryKey = turn.hasError
        ? "fold.failedSteps"
        : running
          ? "fold.runningSteps"
          : "fold.completedSteps";
      const summaryText = cachedStepSummary(locale, summaryKey, turn.stepCount);
      items.push({
        kind: "turn-fold",
        key: `fold:${turn.turnKey}`,
        turnNumber: turn.turnNumber,
        turnKey: turn.turnKey,
        stepCount: turn.stepCount,
        expanded,
        isStreaming: running,
        hasError: turn.hasError,
        summaryText,
        reasoningPreview: settledReasoningPreview || turn.isStreaming ? turn.reasoningPreview : "",
      });
    }

    if (expanded) {
      for (const proc of turn.processEntries) {
        if (proc.subcall && turn.subcallsByEffect?.has(proc.subcall.parent_effect_id)) continue;
        items.push({
          kind: "entry",
          key: proc.id,
          turnNumber: turn.turnNumber,
          entry: proc,
          showReasoningPreview: settledReasoningPreview || Boolean(proc.streaming),
        });
        const children = proc.effectId && turn.subcallsByEffect?.get(proc.effectId);
        if (children) {
          const key = `subcalls:${turn.turnKey}:${proc.effectId}`;
          const open = manualDisclosures.get(key) ?? isVerbose;
          items.push({kind: "tool-fold", key, turnNumber: turn.turnNumber, count: children.length, expanded: open});
          if (open) for (const child of children) {
            items.push({kind: "entry", key: child.id, turnNumber: turn.turnNumber, entry: child,
              nested: true, showReasoningPreview: false});
          }
        }
      }
    }

    if (turn.finalAssistantEntry) {
      items.push({
        kind: "entry",
        key: turn.finalAssistantEntry.id,
        turnNumber: turn.turnNumber,
        entry: turn.finalAssistantEntry,
        showReasoningPreview: expanded && (settledReasoningPreview || Boolean(turn.finalAssistantEntry.streaming)),
      });
    }
    if (completed && turn.presentedFiles && turn.turnId) {
      items.push({kind:"presented-files", key:`presented:${turn.turnId}`, files:turn.presentedFiles});
    }
    if (completed && turn.hasTool && turn.turnId) {
      items.push({kind:"changed-files", key:`changes:${turn.turnId}`, turnNumber:turn.turnNumber, turnId:turn.turnId});
    }
  }

  if (canCache) {
    Object.freeze(items);
    let byPolicy = projectedCache.get(turns);
    if (!byPolicy) {
      byPolicy = new Map();
      projectedCache.set(turns, byPolicy);
    }
    byPolicy.set(policyKey, items);
  }

  return items;
}
