import type { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import {
  MuxCallError,
  MuxClient,
  randomHex,
  sha256Hex,
} from "../kernel/mux-client.ts";
import { changeArchive, changePin, readConversations, readNavigationEntry, renameConversation, type ArchiveAction, type DraftKind, type RenameTarget } from "./navigation.ts";
import { createStore } from "../kernel/store.ts";
import { t } from "../kernel/i18n.ts";
import { publishFileAttachment, type PublishedFileRef } from "../kernel/streaming-upload.ts";
import {
  LiveTurnReconciler,
  ModelLiveDecoder,
  decodeSettledAttempt,
  type ModelLivePage,
} from "./model-live.ts";
import { StreamingDiffParser, type ParsedDiffHunk } from "./review-diff.ts";
import { clientPreferences, type ClientPreferenceSnapshot, type Delivery } from "./client-preferences.ts";
import {
  CONFIG_API,
  SetupController,
  type AgentPresetRow,
  type LanguageModelDescriptionWire,
  type ModelSelectionWire,
} from "./setup-store.ts";
import { Vt100Screen } from "../features/terminal/vt100.ts";
import type { SubagentCatalog } from "../features/conversation/session-activity.ts";
import type { SessionTelemetrySnapshot } from "../features/conversation/session-panel.ts";

export type WorkspaceLocation = { kind: "local" } | { kind: "ssh"; target: string };
type WorkspaceCoordinates = { path: string; location: WorkspaceLocation };
type ConversationFork = {
  source_session_id: string;
  point: {kind: "through_turn"; turn_id: string};
  turns: "all";
};
type CreatedConversation = {
  creation: {workspace_id: string; session_id: string};
  draft: {revision: number; header: {
    session_id: string; coordinates: WorkspaceCoordinates; creation_cwd?: string;
    agent_preset_id: string; execution_owner?: unknown;
    fork_origin: {kind: string; history?: {
      parent_session_id: string; point: ConversationFork["point"]; requested_turns: string;
    }} | null;
  }};
};

interface WorkspaceRecord {
  id: string;
  name?: string | null;
  coordinates: WorkspaceCoordinates;
}

interface DirectoryListing {
  path: string;
  entries: Array<{ name: string; path: string }>;
  truncated: boolean;
  unrepresentable: boolean;
}

function workspaceItem(record: WorkspaceRecord): WorkspaceItem {
  const { path, location } = record.coordinates;
  return {
    id: record.id, name: record.name ?? (path.split(/[\\/]/).filter(Boolean).pop() || path),
    path, location,
  };
}

export interface WorkspaceItem extends WorkspaceCoordinates {
  id: string;
  name: string;
}

function emptyWorkspacePlugins(workspace?: WorkspaceItem) {
  return {workspacePluginsSupported: workspace?.location.kind === "local", workspacePlugins: [], mountedWorkspacePlugins: []};
}

export interface SessionSummaryItem {
  sessionId: string;
  title: string | null;
  draftKind?: DraftKind;
  blank?: boolean;
  cwd: string;
  workspaceCoordinates?: WorkspaceCoordinates;
  workspaceId?: string;
  lastActivityMs?: number;
  attention: boolean;
  pinned?: boolean;
  archived?: boolean;
}

export function compareSessionsByRecency(a: SessionSummaryItem, b: SessionSummaryItem): number {
  const delta = (b.lastActivityMs ?? 0) - (a.lastActivityMs ?? 0);
  if (delta !== 0) return delta;
  if (a.sessionId < b.sessionId) return -1;
  if (a.sessionId > b.sessionId) return 1;
  return 0;
}

export function sortSessionsForFlatList(
  sessions: readonly SessionSummaryItem[],
  activeSessionId: string | null,
): SessionSummaryItem[] {
  const activeBlanks: SessionSummaryItem[] = [];
  const pinned: SessionSummaryItem[] = [];
  const ordinary: SessionSummaryItem[] = [];
  for (const item of sessions) {
    if (item.archived) continue;
    if (item.sessionId === activeSessionId && (item.blank || item.draftKind)) {
      activeBlanks.push(item);
    } else if (item.pinned) {
      pinned.push(item);
    } else {
      ordinary.push(item);
    }
  }
  pinned.sort(compareSessionsByRecency);
  ordinary.sort(compareSessionsByRecency);
  return [...activeBlanks, ...pinned, ...ordinary];
}

export interface FrozenReferenceWire {
  id: string;
  label: string;
  sourceSessionId?: string;
  raw: Record<string, unknown>;
}

export interface SessionCommandDescriptor {
  id: string;
  name: string;
  description: string;
  draftSafe: boolean;
  inputKind: "none" | "text";
  inputHint: string;
  acceptsAttachments: boolean;
}

export interface SessionSkillDescriptor {
  id: string;
  name: string;
  description: string;
  source: string;
  modelReadable: boolean;
}

export type ConversationLabel = Pick<SessionSummaryItem, "sessionId" | "title" | "draftKind" | "archived">;

export function sameWorkspace(ws: WorkspaceItem, coordinates: WorkspaceCoordinates | undefined): boolean {
  return !!coordinates && ws.path === coordinates.path && (ws.location.kind === "local"
    ? coordinates.location.kind === "local"
    : coordinates.location.kind === "ssh" && ws.location.target === coordinates.location.target);
}

export type UiElementWire =
  | { kind: "text"; text: string }
  | { kind: "code"; text: string }
  | { kind: "field"; label: string; value: string }
  | { kind: "input"; name: string; label: string; value: string; multiline: boolean }
  | { kind: "button"; action: string; label: string; value: unknown };

export interface UiViewWire {
  title: string;
  elements: UiElementWire[];
}

export type SurfaceActionSpecWire =
  | { kind: "prefill_prompt"; template: string }
  | { kind: "open_diff"; path?: string }
  | { kind: "copy_text"; text: string };

export type SandboxCapabilityWire =
  | "prefill_prompt"
  | "open_diff"
  | "copy_text"
  | "workspace_read_text";

export type SurfacePayloadWire =
  | {
      kind: "declarative";
      view: UiViewWire;
      actions?: Record<string, SurfaceActionSpecWire>;
    }
  | {
      kind: "sandbox_esm";
      title: string;
      module_js: string;
      style_css?: string;
      props?: unknown;
      capabilities?: SandboxCapabilityWire[];
    };

export interface PublishedSurfaceWire {
  surface_id: string;
  revision: number;
  slot: "right_dock_tab" | "transcript_card";
  payload: SurfacePayloadWire;
}

export interface SessionSurfacesSnapshotWire {
  session_id: string;
  sequence: number;
  surfaces: PublishedSurfaceWire[];
}

export type HistoricalSurfaceSummary =
  | { kind: "declarative"; surfaceId: string; view: UiViewWire }
  | { kind: "sandbox_esm"; surfaceId: string; title: string };

export type PluginApprovalStateWire =
  | "approved"
  | "approval_required"
  | "disabled"
  | "invalid";

export interface DiscoveredWorkspacePluginWire {
  plugin_id: string;
  title: string;
  slot: "right_dock_tab" | "transcript_card";
  kind: "declarative" | "sandbox_esm";
  content_sha256?: string;
  declared_capabilities?: SandboxCapabilityWire[];
  approval_state: PluginApprovalStateWire;
  diagnostic?: string;
  loaded?: LoadedWorkspacePluginWire;
}

export type GraduateSurfaceOutcome =
  | { status: "graduated"; pluginId: string }
  | { status: "conflict_exists"; pluginId: string }
  | { status: "error"; pluginId: string };

export interface LoadedWorkspacePluginWire {
  workspace_id: string;
  plugin_id: string;
  content_sha256: string;
  slot: "right_dock_tab" | "transcript_card";
  payload: SurfacePayloadWire;
}

export type FeedbackRating = "positive" | "negative";
export const feedbackCategories = ["task-result", "instruction-following", "product-interaction",
  "service-stability", "resource-cost", "security-privacy-permission", "other"] as const;
export interface AnswerFeedback {
  rating: FeedbackRating;
  category?: typeof feedbackCategories[number];
  note?: string;
}
export interface SavedAnswerFeedback {
  version: number;
  value: AnswerFeedback;
}

type InheritedCursor = {interval: number; before: number | null};
type InheritedMessage = {
  seq: number; role: "user" | "assistant" | "tool"; text: string;
  reasoning?: string; truncated?: boolean; is_error?: boolean;
};

export interface ConversationSubcall {
  parent_effect_id: string;
  ordinal: number;
}

export interface ConversationEntry {
  id: string;
  role: "user" | "assistant" | "tool" | "system";
  timestampMs?: number;
  turnId?: string;
  effectId?: string;
  subcall?: ConversationSubcall;
  factSeq?: number;
  previewOnly?: boolean;
  feedbackVersion?: number;
  text: string;
  promptText?: string;
  reasoning?: string;
  toolName?: string;
  toolResult?: Record<string, unknown>;
  historicalSurface?: HistoricalSurfaceSummary;
  isError?: boolean;
  streaming?: boolean;
  rating?: FeedbackRating;
}

export interface PendingApprovalItem {
  id: string;
  subject: {session_id: string};
  action: string;
  reason: string;
  review?: {
    arguments: unknown;
    cwd: string;
    sandbox: Exclude<SandboxMode, "">;
    request_sha256: string;
    execution?: {binding: {location: {kind: "local"} | {kind: "ssh"; target: string}}; workspace: string} | null;
  } | null;
}

export interface PendingQuestionPrompt {
  id: string;
  prompt: string;
  options: string[];
}

export interface PendingQuestionItem {
  id: string;
  turn_id: string;
  questions: PendingQuestionPrompt[];
  review?: {binding: string; choices: {id: string; label: string}[]} | null;
}

type QuestionAnswer = {answers: string[]; review?: never} |
  {answers: []; review: {binding: string; choice_id: string; feedback: string | null}};

type ReviewScope = { workspace: string; conversation: {kind: "native"; id: string} };
type ReviewAction = {kind: "open"; path?: string; turn?: string} | {kind: "refresh"} | {kind: "select"; path: string} |
  {kind: "page"; direction: "next" | "previous"};
interface ReviewPage extends ReviewSummary {
  scope: ReviewScope;
  offset: number;
  previous: number[];
  next: number | null;
}
interface ReviewSummary {
  id: string;
  phase: "pending" | "partial" | "complete";
  changed_files: number;
  omissions: {kind: string; count: number}[];
}

export interface ReviewChangedFile {
  path: string;
  previous_path?: string | null;
  added: number;
  removed: number;
}

export const MAXIMUM_BROWSER_EXPORT_BYTES = 32 * 1024 * 1024;

export interface ExportResult {
  format: "markdown" | "json";
  filename: string;
  bytes: number;
}

export type CommandRevisionWire =
  | { kind: "draft"; revision: number }
  | { kind: "durable"; control_seq: number };

export function uncertainCommandOutcome(error: unknown) {
  return error instanceof MuxCallError && (error.kind === "outcome_unknown" ||
    error.kind === "domain" && (error.detail as {code?:string} | null)?.code === "command_outcome_unknown");
}

export function sameCommandRevision(a: CommandRevisionWire | null, b: CommandRevisionWire | null) {
  if (a === b) return true;
  if (a?.kind === "draft") return b?.kind === "draft" && a.revision === b.revision;
  return a?.kind === "durable" && b?.kind === "durable" && a.control_seq === b.control_seq;
}

export interface BrowserExportWritable {
  write(data: Uint8Array): Promise<void>;
  close(): Promise<void>;
  abort(reason?: unknown): Promise<void>;
}

export type SandboxMode = "" | "read-only" | "workspace-write" | "danger-full-access";

export interface TerminalShellOption {
  id: string;
  label: string;
  program: string;
  arguments: string[];
  isDefault: boolean;
}

export interface TerminalCatalogView {
  location: WorkspaceLocation;
  sandbox: SandboxMode;
  program: string;
  arguments: string[];
  cwd: string;
  shells: TerminalShellOption[];
}

export interface TerminalTabView {
  key: string;
  terminalId: string;
  shell: string;
  title: string | null;
  phase: "running" | "exited" | "failed";
  sandbox: SandboxMode;
  hasControl: boolean;
  cols: number;
  rows: number;
  notice: string | null;
}

export const MAX_TERMINAL_TABS = 8;

export interface WorkbenchModelState {
  connected: boolean;
  workspaces: WorkspaceItem[];
  activeWorkspaceId: string | null;
  activeWorkspace: string;
  sessions: SessionSummaryItem[];
  recentNext: object | null;
  recentError: string | null;
  canArchive: boolean;
  activeSessionId: string | null;
  activeSummary?: ConversationLabel;
  historyLoaded: boolean;
  activeSessionRunning: boolean;
  lastTerminalTurn?: string;
  viewMode: "chat" | "trajectory";
  sandboxMode: SandboxMode;
  sessionModelSelection: ModelSelectionWire | null;
  sessionModelUnavailableReason: string | null;
  turnModelOverride: ModelSelectionWire | null;
  earlierHistoryBefore: number | InheritedCursor | null;
  inheritedEntries: ConversationEntry[];
  loadingEarlierHistory: boolean;
  entries: ConversationEntry[];
  liveEntries: ConversationEntry[];
  liveSurfaces: PublishedSurfaceWire[];
  workspacePluginsSupported: boolean;
  workspacePlugins: DiscoveredWorkspacePluginWire[];
  mountedWorkspacePlugins: LoadedWorkspacePluginWire[];
  composerPrefill: { seq: number; text: string } | null;
  draft: ComposerDraft;
  approvals: PendingApprovalItem[];
  questions: PendingQuestionItem[];
  reviewStatus: "idle" | "ready" | "pending" | "expired";
  reviewPage?: ReviewPage;
  reviewTurn?: string;
  reviewFiles: ReviewChangedFile[];
  reviewFile: string | null;
  reviewHunks: ParsedDiffHunk[];
  terminalOpen: boolean;
  terminalOutput: string;
  terminalCatalog: TerminalCatalogView | null;
  terminalTabs: TerminalTabView[];
  activeTerminalKey: string | null;
  lastError: string | null;
}

export const SESSION_API = "rsi-session-api/60";
export const SESSION_SURFACES_API = "rsi-session-surfaces-api/2";
export const WORKSPACE_PLUGINS_API = "rsi-workspace-plugins-api/2";
export const FILES_API = "rsi-session-files/10";

export interface WorkspaceFileMutationReceipt {
  path: string;
  kind: "file" | "directory";
  version: string | null;
  bytes: number;
}

export interface WorkspaceFileWatchEvent {
  path: string;
  kind: "changed" | "removed";
  version: string | null;
}

export interface WorkspaceDeleteResult {
  ok: boolean;
  outcomeUnknown?: boolean;
  errorCode?: string;
}

function encodeBytesBase64(bytes: Uint8Array): string {
  const CHUNK = 0x8000;
  let binary = "";
  for (let i = 0; i < bytes.length; i += CHUNK) {
    const slice = bytes.subarray(i, Math.min(bytes.length, i + CHUNK));
    binary += String.fromCharCode(...slice);
  }
  return btoa(binary);
}

export function completeWorkspacePaths(
  mux: MuxClient, target: string, query: string, signal?: AbortSignal,
) {
  return mux.call<{body: {items: {path: string; display_path: string; kind: "file" | "directory"}[]; incomplete: boolean}}>(
    `/api/v2/${FILES_API}/files/complete-reference/1/read`, {target, input:{query}}, signal);
}
const WORKSPACE_API = "rsi-workspace-api/6";
const WORKSPACE_DEFAULT_API = "rsi-workspace-default-api/3";
export const DIRECTORY_PICKER_API = "/api/v2/rsi-directory-picker-api/6/directory-picker";
const REVIEW_API = "rsi-workspace-review-api/8";

const utf8Encoder = new TextEncoder();

export function computeWorkspaceKey({location, path}: WorkspaceCoordinates): Promise<string> {
  return sha256Hex(utf8Encoder.encode(location.kind === "ssh" ? `ssh\0${location.target}\0${path}` : path));
}

function extractHistoricalSurfaceSummary(args: unknown): HistoricalSurfaceSummary | undefined {
  if (!args || typeof args !== "object") return undefined;
  const obj = args as Record<string, unknown>;
  const surfaceId = typeof obj.surface_id === "string" ? obj.surface_id : "";
  if (!surfaceId) return undefined;
  if (obj.kind === "declarative" && obj.view && typeof obj.view === "object") {
    const rawView = obj.view as Record<string, unknown>;
    if (typeof rawView.title === "string" && Array.isArray(rawView.elements)) {
      return {
        kind: "declarative",
        surfaceId,
        view: {
          title: rawView.title,
          elements: rawView.elements as UiElementWire[],
        },
      };
    }
  } else if (obj.kind === "sandbox_esm") {
    return {
      kind: "sandbox_esm",
      surfaceId,
      title: typeof obj.title === "string" && obj.title.trim() ? obj.title : surfaceId,
    };
  }
  return undefined;
}

interface ToolIntentSummary {
  name: string;
  subcall?: ConversationSubcall;
  historical_surface?: HistoricalSurfaceSummary;
}

function projectConversationFact(
  factWrapper: Record<string, unknown>,
  toolIntentsByEffect: Map<string, ToolIntentSummary>,
): { sawTurnAccepted: boolean; sawTurnTerminal: boolean; kind: string; turnId?: string; messageId?: string; settledEffect?: string; entry?: ConversationEntry } {
  const seq = Number(factWrapper.seq ?? 0);
  const factBody = (factWrapper.body ?? factWrapper) as Record<string, unknown>;
  const kind = String(factBody.type ?? "");
  const turnId = typeof factBody.turn_id === "string" ? factBody.turn_id : undefined;

  let entry: ConversationEntry | undefined;
  let messageId: string | undefined;
  let settledEffect: string | undefined;
  let sawTurnAccepted = kind === "message_turn_accepted";
  let sawTurnTerminal = false;

  if (kind === "turn_accepted") {
    sawTurnAccepted = true;
    if (typeof factBody.text === "string" && factBody.text.length > 0) {
      entry = {
        id: `user-${seq}`,
        role: "user",
        turnId,
        factSeq: seq,
        text: factBody.text,
      };
    }
  } else if (kind === "input_message_claimed" && Array.isArray(factBody.content)) {
    sawTurnAccepted = true;
    const source = factBody.source as {type?: string; message_id?: string} | undefined;
    if (source?.type === "human") {
      messageId = source.message_id;
      const textParts: string[] = [];
      let promptText = "";
      for (const block of factBody.content as Array<Record<string, unknown>>) {
        const blockType = block?.type ?? block?.kind;
        if (blockType === "text" && typeof block.text === "string") {
          textParts.push(block.text);
          promptText += block.text;
        } else if (blockType === "file") {
          const fileObj = (block.file ?? block) as Record<string, unknown>;
          const fileName = String(fileObj.name ?? fileObj.filename ?? "attachment");
          textParts.push(`[${fileName}]`);
        }
      }
      const joined = textParts.join("\n");
      if (joined) {
        entry = {
          id: `user-${seq}`,
          role: "user",
          turnId,
          factSeq: seq,
          text: joined,
          ...(promptText !== joined && {promptText}),
        };
      }
    }
  } else if (kind === "model_attempt_settled" && factBody.purpose === "conversation" && typeof factBody.effect_id === "string") {
    settledEffect = factBody.effect_id;
    const decoded = decodeSettledAttempt(factBody.attempt);
    if (decoded.text || decoded.reasoning) {
      entry = {
        id: `assistant-${settledEffect}`,
        role: "assistant",
        turnId,
        effectId: settledEffect,
        factSeq: seq,
        text: decoded.text,
        reasoning: decoded.reasoning || undefined,
      };
    }
  } else if (kind === "tool_intent" && typeof factBody.effect_id === "string") {
    const name = String(factBody.name ?? "tool");
    const origin = factBody.origin as ({kind: "model"} | ({kind: "program"} & ConversationSubcall)) | undefined;
    toolIntentsByEffect.set(factBody.effect_id, {
      name,
      ...(origin?.kind === "program" && {subcall: {parent_effect_id: origin.parent_effect_id, ordinal: origin.ordinal}}),
      historical_surface: name === "ui_mount" ? extractHistoricalSurfaceSummary(factBody.arguments) : undefined,
    });
  } else if (kind === "tool_result") {
    const effectId = typeof factBody.effect_id === "string" ? factBody.effect_id : undefined;
    const intent = effectId ? toolIntentsByEffect.get(effectId) : undefined;
    if (intent) toolIntentsByEffect.delete(effectId!);
    const toolName = String(factBody.name ?? intent?.name ?? "tool");
    const rawResult = (factBody.result ?? {}) as Record<string, unknown>;
    const isError = Boolean(rawResult.is_error ?? false);
    const historicalSurface =
      !isError && toolName === "ui_mount"
        ? intent?.historical_surface
        : undefined;
    entry = {
      id: `tool-${seq}`,
      role: "tool",
      turnId,
      effectId,
      factSeq: seq,
      toolName,
      subcall: intent?.subcall,
      historicalSurface,
      isError,
      text: "",
      toolResult: rawResult,
    };
  } else if (kind === "turn_terminal") {
    toolIntentsByEffect.clear();
    sawTurnTerminal = true;
  }

  if (entry && entry.role !== "tool" && typeof factWrapper.timestamp_ms === "number") {
    entry.timestampMs = factWrapper.timestamp_ms;
  }
  return { sawTurnAccepted, sawTurnTerminal, kind, turnId, messageId, settledEffect, entry };
}

export function stripTerminalAnsiChunk(
  pending: string,
  incoming: string,
): { visible: string; pending: string } {
  const src = pending ? pending + incoming : incoming;
  const n = src.length;
  let out = "";
  let i = 0;

  while (i < n) {
    const code = src.charCodeAt(i);
    if (code === 0x1b) {
      if (i + 1 >= n) {
        return { visible: out, pending: n - i <= 16_384 ? src.slice(i) : "" };
      }
      const next = src.charCodeAt(i + 1);
      if (next === 0x5b) {
        let j = i + 2;
        while (j < n && src.charCodeAt(j) >= 0x20 && src.charCodeAt(j) <= 0x3f) {
          j += 1;
        }
        if (j >= n) {
          return { visible: out, pending: n - i <= 16_384 ? src.slice(i) : "" };
        }
        i = j + 1;
        continue;
      }
      if (next === 0x5d || next === 0x50 || next === 0x58 || next === 0x5e || next === 0x5f) {
        let j = i + 2;
        let terminated = false;
        while (j < n) {
          const c = src.charCodeAt(j);
          if (c === 0x07 && next === 0x5d) {
            i = j + 1;
            terminated = true;
            break;
          }
          if (c === 0x1b) {
            if (j + 1 >= n) break;
            if (src.charCodeAt(j + 1) === 0x5c) {
              i = j + 2;
              terminated = true;
              break;
            }
            i = j;
            terminated = true;
            break;
          }
          j += 1;
        }
        if (!terminated) {
          return { visible: out, pending: n - i <= 65_536 ? src.slice(i) : "" };
        }
        continue;
      }
      if (next === 0x28 || next === 0x29 || next === 0x23 || next === 0x2a || next === 0x2b) {
        if (i + 2 >= n) {
          return { visible: out, pending: src.slice(i) };
        }
        i += 3;
        continue;
      }
      i += 2;
      continue;
    }
    if (code === 0x0d) {
      if (i + 1 >= n) {
        return { visible: out, pending: "\r" };
      }
      if (src.charCodeAt(i + 1) === 0x0a) {
        out += "\n";
        i += 2;
      } else {
        i += 1;
      }
      continue;
    }
    if ((code < 0x20 && code !== 0x0a && code !== 0x09) || code === 0x7f) {
      i += 1;
      continue;
    }
    let end = i + 1;
    while (end < n) {
      const c = src.charCodeAt(end);
      if (c === 0x1b || c === 0x0d || (c < 0x20 && c !== 0x0a && c !== 0x09) || c === 0x7f) {
        break;
      }
      end += 1;
    }
    out += src.slice(i, end);
    i = end;
  }

  return { visible: out, pending: "" };
}

function isSafeExportFilename(filename: string): boolean {
  return (
    filename.length > 0 &&
    filename.length <= 256 &&
    filename !== "." &&
    filename !== ".." &&
    !/[/\\\r\n\0]/.test(filename)
  );
}

interface ActiveTerminalBinding {
  sessionId: string;
  stopObserving?: () => void;
  key: string;
  terminalId: string;
  attachmentId: string;
  shell: string;
  title: string | null;
  phase: "running" | "exited" | "failed";
  sandbox: SandboxMode;
  hasControl: boolean;
  epoch: number;
  streamEpoch: number;
  cursor: number;
  sequence: number;
  notice: string | null;
  screen: Vt100Screen;
  serverCols: number;
  serverRows: number;
  pendingResize: { cols: number; rows: number } | null;
  controlChain: Promise<void>;
}

function sessionErrorMessage(error: unknown): string {
  if (error instanceof MuxCallError && error.kind === "domain") {
    const detail = error.detail as { code?: string; error?: { type?: string; message?: string } } | null;
    if (detail?.code === "setup_required") return t("session.setupRequired");
    if (detail?.code === "terminal") {
      if (typeof detail.error?.message === "string") return detail.error.message;
      if (typeof detail.error?.type === "string") return detail.error.type;
    }
  }
  return error instanceof Error ? error.message : String(error);
}

interface UncertainSubmission {
  text: string;
  files: PublishedFileRef[];
  override: ModelSelectionWire | null;
  input: {
    origin: "user"; delivery: Delivery; message_id: string; content: Array<Record<string, unknown>>;
    model: ModelSelectionWire["model"] | null; reasoning_effort: string | null; sandbox: SandboxMode | null;
  };
}

class ComposerDraft {
  text = "";
  preset: Pick<AgentPresetRow, "id" | "name"> | null = null;
  readonly media = createStore<{files: PublishedFileRef[]; uploading: number}>({files: [], uploading: 0});
  readonly references = createStore<FrozenReferenceWire[]>([]);
  submitting = 0;
  creating: Promise<string | null> | null = null;
  retry: UncertainSubmission | null = null;
  uncertainCommand?: {target:string; command:string; text:string; files:readonly PublishedFileRef[];
    revision:CommandRevisionWire | null; requestId:string};
  error: string | null = null;

  get retained() {
    const { files, uploading } = this.media.getSnapshot();
    return Boolean(
      this.text
      || this.preset
      || files.length
      || uploading
      || this.references.getSnapshot().length
      || this.submitting
      || this.retry
      || this.error,
    );
  }
}

interface HistoryPageSnapshot {
  coordinates?: WorkspaceCoordinates;
  entries: Array<{ messageId?: string; entry: ConversationEntry }>;
  settledEffects: string[];
  unmatchedToolIntents: Array<ToolIntentSummary & {effect_id:string}>;
  running: boolean;
  lastTerminalTurn?: string;
  durableSeq: number;
  durableControlSeq: number;
  hasInherited: boolean;
  before: number | null;
}

interface PrefetchedHistoryRecord {
  sessionId: string;
  includeCoordinates: boolean;
  abort: AbortController;
  timer: ReturnType<typeof setTimeout>;
  promise: Promise<HistoryPageSnapshot>;
  resolvedPage?: HistoryPageSnapshot;
}

export class WorkbenchController {
  readonly mux: MuxClient;
  readonly setup: SetupController;
  readonly preferences: ReturnType<typeof clientPreferences>;
  readonly store = createStore<WorkbenchModelState>({
    connected: false,
    workspaces: [],
    activeWorkspaceId: null,
    activeWorkspace: "/",
    sessions: [],
    recentNext: null,
    recentError: null,
    canArchive: false,
    activeSessionId: null,
    historyLoaded: false,
    activeSessionRunning: false,
    viewMode: "chat",
    sandboxMode: "",
    sessionModelSelection: null,
    sessionModelUnavailableReason: null,
    turnModelOverride: null,
    entries: [],
    inheritedEntries: [], earlierHistoryBefore: null,
    loadingEarlierHistory: false,
    liveEntries: [],
    liveSurfaces: [],
    ...emptyWorkspacePlugins(),
    composerPrefill: null,
    draft: new ComposerDraft(),
    approvals: [],
    questions: [],
    reviewStatus: "idle",
    reviewFiles: [],
    reviewFile: null,
    reviewHunks: [],
    terminalOpen: false,
    terminalOutput: "",
    terminalCatalog: null,
    terminalTabs: [],
    activeTerminalKey: null,
    lastError: null,
  });

  #selectionSeq = 0;
  #attachAbort?: AbortController;
  #prefetchedHistory?: PrefetchedHistoryRecord;
  #pendingStreamAttach?: { run: () => void; cancel: () => void };
  #interactionRead = 0;
  #workspacePluginRead?: AbortController;
  #workspacePluginWatch?: { stop?: () => void };
  #prefillSeq = 0;
  #recentRead?: AbortController;
  #reviewRead?: AbortController;
  #directoryRevision?: string | null;
  #localDrafts = new Map<string, SessionSummaryItem>();
  #workspaceRead?: Promise<void>;
  #attachedWorkspace?: WorkspaceCoordinates;
  #toolIntentsByEffect = new Map<string, ToolIntentSummary>();
  #stopInteractions?: () => void;
  #stopModel?: () => void;
  #cancelLiveFrame?: () => void;
  #stopObservation?: () => void;
  #stopSurfaces?: () => void;
  #durableTurnRunning = false;
  #terminals: ActiveTerminalBinding[] = [];
  #activeTerminalKey: string | null = null;
  #terminalCatalogSessionId: string | null = null;
  #terminalScreenListeners = new Set<() => void>();
  #composerKey: string | null = null;
  #inactiveComposers = new Map<string, ComposerDraft>();
  #modelEdit = 0;
  #commandRevision: CommandRevisionWire | null = null;
  readonly #modelRequests = new Map<string, {
    request_id: string;
    expected_revision: CommandRevisionWire;
    selection: ModelSelectionWire;
  }>();
  #bridge: DesktopBridgeClient | null = null;
  #unsubBridgeClose: (() => void) | null = null;
  #activeDesktopExportToken: string | null = null;
  #wasDisconnected = false;
  readonly #clientMessageTag = randomHex(8);
  #nextMessageSeq = 0;
  readonly #attachmentPreviews = new Map<string, { url: string; name: string }>();

  constructor(mux: MuxClient = new MuxClient(), bootPreferences?: ClientPreferenceSnapshot) {
    this.mux = mux;
    this.setup = new SetupController(mux);
    this.preferences = clientPreferences(mux, lastError => this.store.setState(s => ({...s, lastError})), bootPreferences);
    this.mux.onStatusChange(connected => this.#connectionChanged(connected));
  }

  #connectionChanged(connected: boolean): void {
    const prevConnected = this.store.getSnapshot().connected;
    this.store.setState(s => ({
      ...s,
      connected,
      liveSurfaces: connected ? s.liveSurfaces : [],
    }));
    if (!connected) {
      this.preferences.disconnect();
      this.#wasDisconnected = true;
      for (const entry of this.#attachmentPreviews.values()) {
      try {
        URL.revokeObjectURL(entry.url);
      } catch {
        // Ignore non-browser environments.
      }
    }
    this.#attachmentPreviews.clear();
    this.#stopWorkspacePlugins();
    } else if (!prevConnected) {
      this.preferences.connect();
      const { activeSessionId } = this.store.getSnapshot();
      this.#watchWorkspacePlugins();
      if (this.#wasDisconnected && activeSessionId) {
        void this.#attachSession(activeSessionId);
        for (const tab of this.#terminals) {
          if (tab.sessionId === activeSessionId) this.#observeTerminal(tab);
        }
      }
      this.#wasDisconnected = false;
    }
  }

  attachDesktopBridge(bridge: DesktopBridgeClient): void {
    this.#unsubBridgeClose?.();
    this.#bridge = bridge;
    this.#unsubBridgeClose = bridge.onBeforeClose(async () => {
      const token = this.#activeDesktopExportToken;
      if (token) {
        this.#activeDesktopExportToken = null;
        await bridge.exportCancel(token);
      }
    });
  }

  clearError(): void {
    this.store.getSnapshot().draft.error = null;
    this.store.setState(s => (s.lastError === null ? s : { ...s, lastError: null }));
  }

  #selectComposer(key: string, inherit?: ComposerDraft): ComposerDraft {
    const current = this.store.getSnapshot().draft;
    if (key === this.#composerKey) return current;
    if (this.#composerKey && current !== inherit && current.retained) {
      this.#inactiveComposers.set(this.#composerKey, current);
    }
    const saved = this.#inactiveComposers.get(key);
    const next = inherit ?? saved ?? (this.#composerKey === null ? current : new ComposerDraft());
    this.#inactiveComposers.delete(key);
    this.#composerKey = key;
    return next;
  }

  prefillPrompt(text: string): void {
    const bounded = text.length > 65_536 ? text.slice(0, 65_536) : text;
    const seq = ++this.#prefillSeq;
    this.store.setState(s => ({
      ...s,
      composerPrefill: { seq, text: bounded },
    }));
  }

  async refreshSessionSurfaces(
    sessionIdOverride?: string,
    expectedSeq = this.#selectionSeq,
  ): Promise<void> {
    const snap = this.store.getSnapshot();
    const sessionId = sessionIdOverride ?? snap.activeSessionId;
    if (!sessionId) return;
    try {
      const res = await this.mux.call<SessionSurfacesSnapshotWire>(
        `/api/v2/${SESSION_SURFACES_API}/session-surfaces/get/1/read`,
        { session_id: sessionId },
      );
      if (expectedSeq !== this.#selectionSeq) return;
      const unwrapped = ((res as unknown as { body?: SessionSurfacesSnapshotWire })?.body ?? res) as SessionSurfacesSnapshotWire;
      if (Array.isArray(unwrapped?.surfaces)) {
        this.store.setState(s => ({ ...s, liveSurfaces: unwrapped.surfaces }));
      }
    } catch {
      // Optional on mock transports without session-surfaces registered.
    }
  }

  async readWorkspaceText(
    path: string,
    expectedWorkspaceId?: string,
  ): Promise<{ path: string; text: string; truncated: boolean }> {
    const { activeSessionId, activeWorkspaceId } = this.store.getSnapshot();
    if (!activeSessionId) {
      throw new Error("no_active_session");
    }
    if (expectedWorkspaceId && activeWorkspaceId && expectedWorkspaceId !== activeWorkspaceId) {
      throw new Error("workspace_mismatch");
    }
    const effectiveWorkspaceId = expectedWorkspaceId ?? activeWorkspaceId ?? undefined;
    const res = await this.mux.call<{ path: string; text: string; truncated: boolean }>(
      `/api/v2/${SESSION_SURFACES_API}/session-surfaces/read-workspace-text/1/read`,
      {
        session_id: activeSessionId,
        path,
        ...(effectiveWorkspaceId && /^[0-9a-f]{64}$/.test(effectiveWorkspaceId)
          ? { expected_workspace_id: effectiveWorkspaceId }
          : {}),
      },
    );
    const unwrapped = ((res as unknown as { body?: { path: string; text: string; truncated: boolean } })?.body ?? res) as {
      path: string;
      text: string;
      truncated: boolean;
    };
    return {
      path: String(unwrapped?.path ?? path),
      text: String(unwrapped?.text ?? ""),
      truncated: Boolean(unwrapped?.truncated ?? false),
    };
  }

  #stopWorkspacePlugins(): void {
    const watch = this.#workspacePluginWatch;
    this.#workspacePluginWatch = undefined;
    watch?.stop?.();
    this.#workspacePluginRead?.abort();
    this.#workspacePluginRead = undefined;
  }

  #applyWorkspacePluginsSnapshot(wsId: string, raw: unknown): void {
    if (this.store.getSnapshot().activeWorkspaceId !== wsId) return;
    const unwrapped = (((raw as { body?: unknown })?.body ?? raw) ?? {}) as {
      workspace_id?: string;
      supported_location?: boolean;
      plugins?: DiscoveredWorkspacePluginWire[];
    };
    if (typeof unwrapped.workspace_id === "string" && unwrapped.workspace_id !== wsId) {
      return;
    }
    const supported = Boolean(unwrapped.supported_location ?? true);
    const discovered = Array.isArray(unwrapped.plugins) ? unwrapped.plugins : [];
    const loaded: LoadedWorkspacePluginWire[] = [];
    for (const item of discovered) {
      if (
        item.approval_state === "approved" &&
        item.loaded &&
        typeof item.loaded.plugin_id === "string"
      ) {
        loaded.push(item.loaded);
      }
    }
    this.store.setState(s => ({
      ...s, workspacePluginsSupported: supported, workspacePlugins: discovered, mountedWorkspacePlugins: loaded,
    }));
  }

  #watchWorkspacePlugins(): void {
    for (const entry of this.#attachmentPreviews.values()) {
      try {
        URL.revokeObjectURL(entry.url);
      } catch {
        // Ignore non-browser environments.
      }
    }
    this.#attachmentPreviews.clear();
    this.#stopWorkspacePlugins();
    const {activeWorkspaceId: wsId, workspacePluginsSupported} = this.store.getSnapshot();
    if (!wsId || !workspacePluginsSupported) return;
    if (!this.mux.connected) {
      void this.refreshWorkspacePlugins(wsId);
      return;
    }
    const watch: { stop?: () => void } = {};
    this.#workspacePluginWatch = watch;
    const ended = () => {
      if (this.#workspacePluginWatch !== watch) return;
      this.#workspacePluginWatch = undefined;
      if (this.mux.connected) void this.refreshWorkspacePlugins(wsId);
    };
    watch.stop = this.mux.subscribe<unknown>(
      `/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/observe/1/stream`,
      { workspace_id: wsId },
      {
        onItem: item => {
          if (this.#workspacePluginWatch !== watch) return;
          this.#workspacePluginRead?.abort();
          this.#applyWorkspacePluginsSnapshot(wsId, item);
        },
        onError: ended, onEnd: ended,
      },
    );
  }

  async refreshWorkspacePlugins(wsId = this.store.getSnapshot().activeWorkspaceId): Promise<void> {
    const {activeWorkspaceId, workspacePluginsSupported} = this.store.getSnapshot();
    if (!wsId || activeWorkspaceId !== wsId || !workspacePluginsSupported) return;
    this.#workspacePluginRead?.abort();
    const read = new AbortController();
    this.#workspacePluginRead = read;
    try {
      const snapshot = await this.mux.call(
        `/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/list/1/read`, {workspace_id:wsId}, read.signal,
      );
      if (!read.signal.aborted) this.#applyWorkspacePluginsSnapshot(wsId, snapshot);
    } catch {
      // Discovery is optional for workspaces without the plugin service.
    } finally {
      if (this.#workspacePluginRead === read) this.#workspacePluginRead = undefined;
    }
  }

  setWorkspacePluginApproval(pluginId: string, expectedContentSha256: string, enabled: boolean): Promise<boolean> {
    return this.#writeWorkspaceApproval(pluginId, {expected_content_sha256:expectedContentSha256, enabled});
  }

  forgetWorkspacePlugin(pluginId: string): Promise<boolean> {
    return this.#writeWorkspaceApproval(pluginId, {enabled:false, remove:true});
  }

  async #writeWorkspaceApproval(
    pluginId: string,
    change: {expected_content_sha256: string; enabled: boolean} | {remove: true; enabled: false},
  ): Promise<boolean> {
    const wsId = this.store.getSnapshot().activeWorkspaceId;
    if (!wsId) return false;
    try {
      await this.mux.call(
        `/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/set-approval/1/mutation`,
        {workspace_id: wsId, plugin_id: pluginId, ...change},
      );
      if (!this.#workspacePluginWatch) await this.refreshWorkspacePlugins(wsId);
      return true;
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
      await this.refreshWorkspacePlugins(wsId);
      return false;
    }
  }

  async graduateSurfaceToWorkspace(
    surfaceId: string,
    expectedRevision: number,
    options?: { pluginId?: string; overwrite?: boolean },
  ): Promise<GraduateSurfaceOutcome> {
    const overwrite = Boolean(options?.overwrite ?? false);
    const normalizedId =
      options?.pluginId ??
      (surfaceId
        .toLowerCase()
        .replace(/[^a-z0-9._-]/g, "_")
        .replace(/^[^a-z0-9]+/, "p_")
        .replace(/\.+$/, "")
        .slice(0, 64) ||
        "surface");
    const { activeSessionId, activeWorkspaceId } = this.store.getSnapshot();
    if (!activeSessionId) {
      this.store.setState(s => ({
        ...s,
        lastError: "Select an active Session before saving a surface to .rsi/plugins/.",
      }));
      return { status: "error", pluginId: normalizedId };
    }
    try {
      const res = await this.mux.call<{ workspace_id?: string; plugin_id?: string }>(
        `/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/graduate/1/mutation`,
        {
          session_id: activeSessionId,
            surface_id: surfaceId,
          expected_revision: expectedRevision,
          plugin_id: normalizedId,
          overwrite,
        },
      );
      const unwrapped =
        ((res as unknown as { body?: { workspace_id?: string; plugin_id?: string } })?.body ??
          res) ??
        {};
      const resolvedPluginId =
        typeof unwrapped.plugin_id === "string" ? unwrapped.plugin_id : normalizedId;
      const targetWs =
        typeof unwrapped.workspace_id === "string" ? unwrapped.workspace_id : activeWorkspaceId;
      if (targetWs && !this.#workspacePluginWatch) {
        await this.refreshWorkspacePlugins(targetWs);
      }
      return { status: "graduated", pluginId: resolvedPluginId };
    } catch (err) {
      if (err instanceof MuxCallError && err.kind === "domain") {
        const detail = (err.detail ?? {}) as { code?: string };
        if (detail.code === "already_exists" && !overwrite) {
          return { status: "conflict_exists", pluginId: normalizedId };
        }
      }
      this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
      return { status: "error", pluginId: normalizedId };
    }
  }

  async initialize(): Promise<void> {
    try {
      await this.mux.connect();
      if (this.mux.connected && !this.store.getSnapshot().connected) this.#connectionChanged(true);
    } catch {
      // HTTP fallback remains operational while WebSocket reconnects.
    }
    await Promise.all([
      this.refreshWorkspaces(),
      this.refreshRecentSessions(),
      this.setup.refreshModelChoices(),
    ]);
  }

  refreshWorkspaces(): Promise<void> {
    return this.#workspaceRead ??= this.#readWorkspaces().finally(() => {
      this.#workspaceRead = undefined;
    });
  }

  async #readWorkspaces(): Promise<void> {
    const initial = this.store.getSnapshot().workspaces;
    try {
      let workspaces: WorkspaceItem[] = [];
      let after: { after_order: number } | null = null;
      do {
        const page: { records: WorkspaceRecord[]; next: typeof after } = await this.mux.call(
          `/api/v2/${WORKSPACE_API}/workspace/list/6/read`, { after, limit: 256 },
        );
        for (const record of page.records) workspaces.push(workspaceItem(record));
        after = page.next;
      } while (after);
      if (!workspaces.length && initial === this.store.getSnapshot().workspaces) {
        const defaultWorkspace = await this.mux.call<WorkspaceRecord | null>(
          `/api/v2/${WORKSPACE_DEFAULT_API}/workspace-default/initialize/3/mutation`, {},
        );
        if (defaultWorkspace) workspaces.push(workspaceItem(defaultWorkspace));
      }
      const state = this.store.getSnapshot();
      if (initial !== state.workspaces) {
        // Registrations accepted while paging are newer than this inventory.
        const previous = new Set(initial);
        const merged = new Map(workspaces.map(w => [w.id, w]));
        for (const w of state.workspaces) if (!previous.has(w)) merged.set(w.id, w);
        workspaces = [...merged.values()];
      }
      if (state.activeSessionId) {
        this.#syncWorkspaceForSession(state.activeSessionId, workspaces);
        return;
      }
      const selected = workspaces.find(w => w.id === state.activeWorkspaceId) ?? workspaces[0];
      if (!selected) return;
      const changed = selected.id !== state.activeWorkspaceId;
      this.store.setState(s => ({
        ...s,
        workspaces,
        activeWorkspaceId: selected.id,
        activeWorkspace: selected.path,
        draft: this.#selectComposer(`workspace:${selected.id}`),
        ...(changed ? emptyWorkspacePlugins(selected) : {}),
      }));
      if (changed) this.#watchWorkspacePlugins();
    } catch (error) {
      this.store.setState(s => ({ ...s, lastError: error instanceof Error ? error.message : String(error) }));
    }
  }

  browseWorkspace(location: WorkspaceLocation, path: string | null): Promise<DirectoryListing> {
    return this.mux.call<DirectoryListing>(
      `${DIRECTORY_PICKER_API}/list/2/read`,
      { location, request: { path } },
    );
  }

  get localSessionWorkspace(): string | undefined {
    const workspace = this.#attachedWorkspace;
    return workspace?.location.kind === "local" ? workspace.path : undefined;
  }

  async registerWorkspace(location: WorkspaceLocation, path: string): Promise<string> {
    const record = await this.mux.call<WorkspaceRecord>(
      `/api/v2/${WORKSPACE_API}/workspace/register/6/mutation`, { location, path },
    );
    const workspace = workspaceItem(record);
    this.store.setState(s => ({
      ...s,
      workspaces: [...s.workspaces.filter(item => item.id !== workspace.id), workspace],
    }));
    return workspace.id;
  }

  selectWorkspace(workspaceId: string | null, conversation: "recent" | "blank" = "recent"): void {
    this.#clearPrefetchedHistory();
    const snap = this.store.getSnapshot();
    const ws = snap.workspaces.find(w => w.id === workspaceId);
    if (!ws && workspaceId !== null) return;
    const wsChanged = workspaceId !== snap.activeWorkspaceId;
    const workspace = {
      activeWorkspaceId: workspaceId,
      activeWorkspace: ws?.path ?? "",
      ...(wsChanged ? emptyWorkspacePlugins(ws) : {}),
    };
    const matching = ws && conversation === "recent" && snap.sessions.find(s =>
      s.workspaceId ? s.workspaceId === ws.id : sameWorkspace(ws, s.workspaceCoordinates),
    );
    if (matching) {
      this.store.setState(s => ({ ...s, ...workspace }));
      void this.selectSession(matching.sessionId);
    } else {
      this.#selectionSeq += 1;
      this.#disposeSessionStreams();
      this.#attachedWorkspace = undefined;
      this.#clearTerminals();
      const unassigned = !snap.activeSessionId && !snap.activeWorkspaceId ? snap.draft : undefined;
      const draft = this.#selectComposer(`workspace:${workspaceId ?? ""}`, unassigned);
      this.store.setState(s => ({
        ...s,
        ...workspace,
        activeSessionId: null,
        lastTerminalTurn: undefined,
        reviewStatus: "idle", reviewTurn: undefined, reviewPage: undefined, reviewFile: null, reviewFiles: [], reviewHunks: [],
        activeSummary: undefined,
        terminalOpen: false,
        terminalOutput: "",
        terminalCatalog: null,
        terminalTabs: [],
        activeTerminalKey: null,
        draft,
        lastError: draft.error,
        historyLoaded: false,
        activeSessionRunning: false,
        sessionModelSelection: null,
        sessionModelUnavailableReason: null,
        turnModelOverride: null,
        entries: [],
        inheritedEntries: [], earlierHistoryBefore: null,
        loadingEarlierHistory: false,
        liveEntries: [],
        liveSurfaces: [],
        approvals: [],
        questions: [],
      }));
    }
    if (wsChanged) this.#watchWorkspacePlugins();
  }

  async searchConversations(query: string, after: object | null, signal: AbortSignal, archived = false) {
    const revision = this.#directoryRevision;
    const page = await readConversations(this.mux, query, after, signal, archived);
    if (!signal.aborted && this.#directoryRevision === revision && page.metadata_revision !== revision) {
      this.#directoryRevision = page.metadata_revision;
      void this.refreshRecentSessions();
    }
    return page;
  }

  async refreshRecentSessions(page: "first" | "next" = "first", limit?: number): Promise<void> {
    const after = page === "next" ? this.store.getSnapshot().recentNext : null;
    if (page === "next" && (!after || this.#recentRead)) return;
    this.#recentRead?.abort();
    const read = new AbortController();
    this.#recentRead = read;
    try {
      const pageLimit = limit ?? (page === "next" ? 256 : undefined);
      const {entries, next, metadata_revision, can_archive} = await readConversations(
        this.mux, "", after, read.signal, false, pageLimit,
      );
      if (read.signal.aborted) return;
      this.#directoryRevision = after && this.#directoryRevision !== metadata_revision ? null : metadata_revision;
      const rows = new Map<string, SessionSummaryItem>();
      if (after) {
        for (const item of this.store.getSnapshot().sessions) rows.set(item.sessionId, item);
      } else {
        for (const item of [...this.#localDrafts.values()].reverse()) rows.set(item.sessionId, item);
      }
      for (const entry of entries) {
        if (this.#localDrafts.delete(entry.session)) rows.delete(entry.session);
        const parsedActivity = entry.last_activity_ms ? Number(entry.last_activity_ms) : 0;
        rows.set(entry.session, {
          sessionId: entry.session,
          title: entry.metadata.title,
          draftKind: entry.blank ? "shared" : undefined,
          blank: entry.blank === true,
          cwd: entry.working_directory ?? entry.path,
          workspaceCoordinates: {location:entry.location, path:entry.path},
          workspaceId: entry.workspace ?? undefined,
          lastActivityMs: Number.isFinite(parsedActivity) && parsedActivity > 0 ? parsedActivity : undefined,
          attention: false,
          pinned: entry.metadata.pinned,
        });
      }
      this.store.setState(s => ({...s, sessions:[...rows.values()], recentNext:next, recentError:null, canArchive:can_archive === true,
        activeSummary:s.activeSessionId ? rows.get(s.activeSessionId) ?? s.activeSummary : undefined}));
    } catch (error) {
      if (!read.signal.aborted) {
        this.#directoryRevision = undefined;
        this.store.setState(s => ({...s, recentError:error instanceof Error ? error.message : String(error)}));
      }
    } finally {
      if (this.#recentRead === read) this.#recentRead = undefined;
    }
  }

  async renameTarget(session: string, signal: AbortSignal, reload = false): Promise<RenameTarget> {
    const view = this.store.getSnapshot();
    const row = view.sessions.find(item => item.sessionId === session);
    if (row?.draftKind) throw Error(t("rename.unavailable"));
    if (!reload && row && this.#directoryRevision && !this.#recentRead) return {
      session, title:row.title ?? null,
    };
    const entry = await readNavigationEntry(this.mux, session, signal);
    if (!entry || entry.blank) throw Error(t("rename.unavailable"));
    const current = this.store.getSnapshot();
    if (current.sessions !== view.sessions || current.activeSummary !== view.activeSummary) {
      const prior = row ?? (view.activeSummary?.sessionId === session ? view.activeSummary : undefined);
      const latest = current.sessions.find(item => item.sessionId === session) ??
        (current.activeSummary?.sessionId === session ? current.activeSummary : undefined);
      if (latest && latest.title !== prior?.title) return {session, title:latest.title};
    }
    if (!signal.aborted) this.#showSessionTitle(session, entry.metadata.title);
    return {session, title:entry.metadata.title};
  }

  #showSessionTitle(session: string, title: string | null) {
    const state = this.store.getSnapshot();
    const index = state.sessions.findIndex(row => row.sessionId === session && row.title !== title);
    const activeSummary = state.activeSessionId === session && state.activeSummary?.title !== title
      ? {...state.activeSummary, sessionId:session, title} : state.activeSummary;
    if (index < 0 && activeSummary === state.activeSummary) return;
    const sessions = index < 0 ? state.sessions : state.sessions.with(index, {...state.sessions[index]!, title});
    this.store.setState({...state, sessions, activeSummary});
  }

  #touchListedSessionActivity(session: string): boolean {
    const state = this.store.getSnapshot();
    const index = state.sessions.findIndex(row => row.sessionId === session);
    if (index < 0) return false;
    const row = state.sessions[index]!;
    if (row.draftKind || row.blank || !row.title) return false;
    const updated = { ...row, lastActivityMs: Date.now() };
    const sessions = index === 0
      ? state.sessions.with(0, updated)
      : [updated, ...state.sessions.slice(0, index), ...state.sessions.slice(index + 1)];
    const activeSummary = state.activeSessionId === session && state.activeSummary
      ? { ...state.activeSummary, lastActivityMs: updated.lastActivityMs }
      : state.activeSummary;
    this.store.setState({ ...state, sessions, activeSummary });
    return true;
  }

  async renameSession(target: RenameTarget, title: string) {
    await renameConversation(this.mux, target, title);
    this.#showSessionTitle(target.session, title);
    if (this.#recentRead || this.store.getSnapshot().recentNext) void this.refreshRecentSessions();
  }

  async setSessionPin(session: string, pinned: boolean) {
    try {
      await changePin(this.mux, session, pinned);
    } catch (error) {
      if (error instanceof MuxCallError && error.kind === "outcome_unknown") await this.refreshRecentSessions();
      throw error;
    }
    await this.refreshRecentSessions();
  }

  async archiveSession(session: string, action: ArchiveAction) {
    this.#clearPrefetchedHistory();
    let uncertain = false;
    try {
      const activity = await changeArchive(this.mux, session, action);
      if (activity) return activity;
    } catch (error) {
      // The owner can commit the archive before a stop fails. Reconcile an
      // ambiguous write from its exact entry without replaying the mutation.
      if (action !== "stop_and_archive" && !(error instanceof MuxCallError && error.kind === "outcome_unknown")) throw error;
      const current = await readNavigationEntry(this.mux, session).catch(() => null);
      if (current?.metadata.archived !== (action !== "restore")) throw error;
      uncertain = action === "stop_and_archive";
    }
    const state = this.store.getSnapshot();
    if (state.activeSessionId === session && action !== "restore") {
      this.selectWorkspace(state.activeWorkspaceId, "blank");
    } else if (state.activeSummary?.sessionId === session && state.activeSummary.archived) {
      const activeSummary = {...state.activeSummary, archived:false};
      this.store.setState(s => ({...s, activeSummary}));
    }
    await this.refreshRecentSessions();
    if (uncertain) throw Error(t("archive.stopUnknown"));
    return null;
  }

  async startNewSession(workspaceId: string): Promise<void> {
    const current = this.store.getSnapshot();
    if (current.activeSessionId || current.activeWorkspaceId !== workspaceId) {
      this.selectWorkspace(workspaceId, "blank");
    }
    const draft = this.store.getSnapshot().draft;
    if (draft.creating) return;
    const sessionId = await this.#materializeDraft(workspaceId, draft);
    if (sessionId && this.store.getSnapshot().activeSessionId === sessionId && !draft.submitting) {
      await this.selectSession(sessionId);
    }
  }

  #materializeDraft(workspaceId: string | undefined, draft: ComposerDraft): Promise<string | null> {
    return draft.creating ??= this.createSession(workspaceId, undefined, draft)
      .finally(() => { draft.creating = null; });
  }

  async createSession(
    workspaceIdOverride?: string,
    fork?: ConversationFork | null,
    inherit?: ComposerDraft,
  ): Promise<string | null> {
    const selection = this.#selectionSeq;
    const opening = this.store.getSnapshot();
    let wsId = workspaceIdOverride ?? opening.activeWorkspaceId;
    const preset = !fork && !opening.activeSessionId && wsId === opening.activeWorkspaceId
      ? opening.draft.preset : null;
    if (!wsId) {
      await this.refreshWorkspaces();
      wsId = this.store.getSnapshot().activeWorkspaceId;
    }
    if (!wsId) {
      this.store.setState(s => ({ ...s, lastError: "No registered workspace available" }));
      return null;
    }
    const sessionId = `sess_${randomHex(16)}`;
    try {
      const reply = await this.mux.call<CreatedConversation>(`/api/v2/${SESSION_API}/session/create/12/mutation`, {
        workspace_id: wsId,
        session_id: sessionId,
        agent_preset_id: preset?.id ?? null,
        ...(fork ? { fork } : {}),
      });
      const header = reply?.draft?.header;
      const cwd = header?.creation_cwd ?? header?.coordinates?.path;
      if (reply?.creation?.workspace_id !== wsId || reply.creation.session_id !== sessionId ||
          header?.session_id !== sessionId || typeof cwd !== "string" || !cwd || header.execution_owner != null ||
          (preset && reply.draft.revision === 0 && header.agent_preset_id !== preset.id)) {
        throw Error("Session creation target mismatch");
      }
      const origin = header.fork_origin;
      const history = origin?.history;
      const matchesFork = fork
        ? origin?.kind === "independent" && history?.parent_session_id === fork.source_session_id &&
          history.point?.kind === fork.point.kind && history.point.turn_id === fork.point.turn_id &&
          history.requested_turns === fork.turns
        : origin == null;
      if (!matchesFork) throw Error("Session fork history mismatch");
      const draftItem: SessionSummaryItem = {sessionId, title:null, draftKind:"local", cwd,
        workspaceId:wsId, workspaceCoordinates:header.coordinates, attention:false};
      this.#localDrafts.set(sessionId, draftItem);
      const draft = inherit && selection === this.#selectionSeq
        ? this.#selectComposer(`session:${sessionId}`, inherit) : undefined;
      if (draft) ++this.#selectionSeq;
      if (preset && opening.draft.preset === preset) opening.draft.preset = null;
      this.store.setState(s => ({
        ...s,
        sessions: [draftItem, ...s.sessions.filter(i => i.sessionId !== sessionId)],
        ...(draft && {activeSessionId:sessionId, lastTerminalTurn:undefined, activeSummary:draftItem, draft}),
      }));
      if (!inherit && selection === this.#selectionSeq) await this.selectSession(sessionId);
      return sessionId;
    } catch (err) {
      const message = sessionErrorMessage(err);
      if (inherit) inherit.error = message;
      if (inherit ? this.store.getSnapshot().draft === inherit : selection === this.#selectionSeq) {
        this.store.setState(s => ({...s, lastError:message}));
      }
      return null;
    }
  }

  async forkThroughTurn(turnId: string): Promise<string | null> {
    this.#clearPrefetchedHistory();
    const { activeSessionId, activeWorkspaceId } = this.store.getSnapshot();
    if (!activeSessionId || !turnId) return null;
    return this.createSession(activeWorkspaceId ?? undefined, {
      source_session_id: activeSessionId,
      point: { kind: "through_turn", turn_id: turnId },
      turns: "all",
    });
  }

  async forkLatestTurn(): Promise<string | null> {
    const {activeSessionId, earlierHistoryBefore} = this.store.getSnapshot();
    const selection = this.#selectionSeq;
    try {
      if (activeSessionId) {
        // A long running turn can fill the entire visible tail.
        let before = typeof earlierHistoryBefore === "number" ? earlierHistoryBefore : null;
        let latest = this.store.getSnapshot().lastTerminalTurn;
        while (!latest && before !== null) {
          const page = await this.#readHistoryPage(activeSessionId, before, false, this.#attachAbort?.signal);
          if (selection !== this.#selectionSeq) return null;
          latest = this.store.getSnapshot().lastTerminalTurn ?? page.lastTerminalTurn;
          before = page.before;
        }
        if (latest) return this.forkThroughTurn(latest);
      }
      throw Error(t("fork.unavailable"));
    } catch (error) {
      if (selection === this.#selectionSeq) this.store.setState(s => ({...s, lastError:sessionErrorMessage(error)}));
      return null;
    }
  }

  #syncWorkspaceForSession(
    sessionId: string,
    workspaces = this.store.getSnapshot().workspaces,
  ): void {
    const snap = this.store.getSnapshot();
    const item = snap.sessions.find(i => i.sessionId === sessionId);
    const coords = this.#attachedWorkspace ?? item?.workspaceCoordinates;
    const matchedWs = item?.workspaceId
      ? workspaces.find(w => w.id === item.workspaceId)
      : workspaces.find(w => sameWorkspace(w, coords));
    const targetWsId = matchedWs?.id ?? null;
    this.#attachedWorkspace = coords ?? matchedWs;
    const targetWsPath = this.#attachedWorkspace?.path ?? "";
    const changed = targetWsId !== snap.activeWorkspaceId;
    if (!changed && targetWsPath === snap.activeWorkspace && workspaces === snap.workspaces) {
      return;
    }
    this.store.setState(s => ({
      ...s,
      workspaces,
      activeWorkspaceId: targetWsId,
      activeWorkspace: targetWsPath,
      ...(changed ? emptyWorkspacePlugins(matchedWs) : {}),
    }));
    if (changed) this.#watchWorkspacePlugins();
  }

  #clearPrefetchedHistory(): void {
    const prefetched = this.#prefetchedHistory;
    if (!prefetched) return;
    this.#prefetchedHistory = undefined;
    clearTimeout(prefetched.timer);
    prefetched.abort.abort();
  }

  prefetchSessionHistory(sessionId: string): void {
    if (!sessionId) return;
    const snap = this.store.getSnapshot();
    if (sessionId === snap.activeSessionId) return;
    if (this.#prefetchedHistory?.sessionId === sessionId) return;
    this.#clearPrefetchedHistory();
    const item = snap.sessions.find(i => i.sessionId === sessionId);
    const coords = item?.workspaceCoordinates;
    const matchedWs = item?.workspaceId
      ? snap.workspaces.find(w => w.id === item.workspaceId)
      : snap.workspaces.find(w => sameWorkspace(w, coords));
    const includeCoordinates = !(coords ?? matchedWs);
    const abort = new AbortController();
    const timer = setTimeout(() => {
      if (this.#prefetchedHistory?.abort === abort) {
        this.#prefetchedHistory = undefined;
      }
      abort.abort();
    }, 2_000);
    const promise = this.#readHistoryPage(sessionId, null, includeCoordinates, abort.signal);
    const record: PrefetchedHistoryRecord = {
      sessionId,
      includeCoordinates,
      abort,
      timer,
      promise,
    };
    this.#prefetchedHistory = record;
    promise.then(
      page => {
        if (this.#prefetchedHistory === record) record.resolvedPage = page;
      },
      () => {
        if (this.#prefetchedHistory === record) {
          clearTimeout(record.timer);
          this.#prefetchedHistory = undefined;
        }
      },
    );
  }

  selectSession(selection: string | ConversationLabel): Promise<void> {
    const state = this.store.getSnapshot();
    const sessionId = typeof selection === "string" ? selection : selection.sessionId;
    if (sessionId === state.activeSessionId
      && this.mux.connected && (this.#stopObservation || this.#pendingStreamAttach)) {
      if (typeof selection !== "string" && selection !== state.activeSummary) {
        this.store.setState(s => ({...s, activeSummary:selection}));
      }
      return Promise.resolve();
    }
    return this.#attachSession(selection);
  }

  #flushPendingStreamAttach(): void {
    const pending = this.#pendingStreamAttach;
    if (!pending) return;
    this.#pendingStreamAttach = undefined;
    pending.cancel();
    pending.run();
  }

  async #attachSession(selection: string | ConversationLabel): Promise<void> {
    const sessionId = typeof selection === "string" ? selection : selection.sessionId;
    const seq = ++this.#selectionSeq;
    this.#durableTurnRunning = false;
    this.#disposeSessionStreams();
    const attachAbort = new AbortController();
    this.#attachAbort = attachAbort;
    const liveDecoder = new ModelLiveDecoder();
    const reconciler = new LiveTurnReconciler();

    if (this.#terminals.some(tab => tab.sessionId !== sessionId)) {
      this.#clearTerminals();
    }
    const keepTerminals = this.#terminals.length > 0 && this.#terminals[0]!.sessionId === sessionId;
    if (this.#terminalCatalogSessionId !== sessionId) {
      this.#terminalCatalogSessionId = null;
    }

    if (sessionId !== this.store.getSnapshot().activeSessionId) this.#attachedWorkspace = undefined;
    const preSnap = this.store.getSnapshot();
    const preItem = preSnap.sessions.find(i => i.sessionId === sessionId);
    const preCoords = this.#attachedWorkspace ?? preItem?.workspaceCoordinates;
    const preMatchedWs = preItem?.workspaceId
      ? preSnap.workspaces.find(w => w.id === preItem.workspaceId)
      : preSnap.workspaces.find(w => sameWorkspace(w, preCoords));
    const preTargetWsId = preMatchedWs?.id ?? null;
    this.#attachedWorkspace = preCoords ?? preMatchedWs;
    const preTargetWsPath = this.#attachedWorkspace?.path ?? "";
    const preWsChanged = preTargetWsId !== preSnap.activeWorkspaceId;

    const draft = this.#selectComposer(`session:${sessionId}`);
    const bindingPending = sessionId === preSnap.activeSessionId && !preSnap.historyLoaded;

    // Dispatch the history read immediately before updating the store (or reuse
    // an already-resolved / in-flight prefetch) so the Host RPC overlaps with
    // synchronous selection UI updates.
    const needsCoordinates = !this.#attachedWorkspace;
    const prefetched = this.#prefetchedHistory;
    const canUsePrefetch = Boolean(
      prefetched &&
        prefetched.sessionId === sessionId &&
        (!needsCoordinates || prefetched.includeCoordinates),
    );

    let page: HistoryPageSnapshot;
    const entries: ConversationEntry[] = [];
    let running = false;

    if (canUsePrefetch && prefetched!.resolvedPage && !bindingPending) {
      // Single synchronous store commit when the prefetched page is already ready.
      this.#prefetchedHistory = undefined;
      clearTimeout(prefetched!.timer);
      page = prefetched!.resolvedPage;
      for (const effectId of page.settledEffects) reconciler.markDurableSettled(effectId);
      for (const item of page.entries) entries.push(item.entry);
      running = page.running;
      const { durableControlSeq } = page;
      if (durableControlSeq > 0) this.#observeControlRevision(durableControlSeq);
      let finalWsId = preTargetWsId;
      let finalWsPath = preTargetWsPath;
      let finalMatchedWs = preMatchedWs;
      if (page.coordinates) {
        this.#attachedWorkspace = page.coordinates;
        finalMatchedWs = preItem?.workspaceId
          ? preSnap.workspaces.find(w => w.id === preItem.workspaceId)
          : preSnap.workspaces.find(w => sameWorkspace(w, page.coordinates));
        finalWsId = finalMatchedWs?.id ?? null;
        finalWsPath = page.coordinates.path ?? finalMatchedWs?.path ?? "";
      }
      const wsChanged = finalWsId !== preSnap.activeWorkspaceId;
      this.#durableTurnRunning = running;
      this.store.setState(s => ({
        ...s,
        activeSessionId: sessionId,
        activeWorkspaceId: finalWsId,
        activeWorkspace: finalWsPath,
        ...(wsChanged ? emptyWorkspacePlugins(finalMatchedWs) : {}),
        reviewStatus: "idle", reviewTurn: undefined, reviewPage: undefined, reviewFile: null, reviewFiles: [], reviewHunks: [],
        activeSummary: typeof selection === "string"
          ? s.sessions.find(row => row.sessionId === sessionId) ?? (s.activeSessionId === sessionId ? s.activeSummary : undefined)
          : selection,
        draft,
        lastError: draft.error,
        activeSessionRunning: running,
        lastTerminalTurn: page.lastTerminalTurn,
        historyLoaded: true,
        sessionModelSelection: null,
        sessionModelUnavailableReason: null,
        turnModelOverride: null,
        entries,
        inheritedEntries: [],
        earlierHistoryBefore: page.before ?? (page.hasInherited ? {interval:0, before:null} : null),
        loadingEarlierHistory: false,
        liveEntries: [],
        liveSurfaces: [],
        approvals: [],
        questions: [],
        terminalOpen: keepTerminals,
        terminalOutput: keepTerminals ? s.terminalOutput : "",
        terminalCatalog: this.#terminalCatalogSessionId === sessionId ? s.terminalCatalog : null,
        terminalTabs: keepTerminals ? this.#snapshotTerminalTabs() : [],
        activeTerminalKey: keepTerminals ? this.#activeTerminalKey : null,
      }));
      if (wsChanged) this.#watchWorkspacePlugins();
    } else {
      let pagePromise: Promise<HistoryPageSnapshot>;
      if (canUsePrefetch && prefetched) {
        this.#prefetchedHistory = undefined;
        clearTimeout(prefetched.timer);
        attachAbort.signal.addEventListener("abort", () => prefetched.abort.abort(), { once: true });
        pagePromise = prefetched.promise;
      } else {
        this.#clearPrefetchedHistory();
        pagePromise = this.#readHistoryPage(sessionId, null, needsCoordinates, attachAbort.signal);
      }

      this.store.setState(s => ({
        ...s,
        activeSessionId: sessionId,
        activeWorkspaceId: preTargetWsId,
        activeWorkspace: preTargetWsPath,
        ...(preWsChanged ? emptyWorkspacePlugins(preMatchedWs) : {}),
        reviewStatus: "idle", reviewTurn: undefined, reviewPage: undefined, reviewFile: null, reviewFiles: [], reviewHunks: [],
        activeSummary: typeof selection === "string"
          ? s.sessions.find(row => row.sessionId === sessionId) ?? (s.activeSessionId === sessionId ? s.activeSummary : undefined)
          : selection,
        draft,
        lastError: draft.error,
        activeSessionRunning: bindingPending && s.activeSessionRunning,
        lastTerminalTurn: undefined,
        historyLoaded: false,
        sessionModelSelection: null,
        sessionModelUnavailableReason: null,
        turnModelOverride: bindingPending ? s.turnModelOverride : null,
        entries: bindingPending ? s.entries : [],
        inheritedEntries: [], earlierHistoryBefore: null,
        loadingEarlierHistory: false,
        liveEntries: [],
        liveSurfaces: [],
        approvals: [],
        questions: [],
        terminalOpen: keepTerminals,
        terminalOutput: keepTerminals ? s.terminalOutput : "",
        terminalCatalog: this.#terminalCatalogSessionId === sessionId ? s.terminalCatalog : null,
        terminalTabs: keepTerminals ? this.#snapshotTerminalTabs() : [],
        activeTerminalKey: keepTerminals ? this.#activeTerminalKey : null,
      }));
      if (preWsChanged) this.#watchWorkspacePlugins();

      try {
        page = await pagePromise;
        if (seq !== this.#selectionSeq) return;
        const pending = bindingPending ? this.store.getSnapshot().entries.slice() : undefined;
        for (const effectId of page.settledEffects) reconciler.markDurableSettled(effectId);
        for (const item of page.entries) {
          entries.push(item.entry);
          if (pending?.length && item.messageId) {
            const index = pending.findIndex(row => row.id === `optimistic-${item.messageId}`);
            if (index >= 0) pending.splice(index, 1);
          }
        }
        running = page.running;
        if (pending?.length) {
          entries.push(...pending);
          running ||= this.store.getSnapshot().activeSessionRunning;
        }
      } catch (err) {
        if (seq === this.#selectionSeq) this.store.setState(s => ({
          ...s, lastError: err instanceof Error ? err.message : String(err),
        }));
        return;
      }
      const { durableControlSeq } = page;
      if (durableControlSeq > 0) this.#observeControlRevision(durableControlSeq);
      let postWsChanged = false;
      let postWsPatch: Partial<WorkbenchModelState> = {};
      if (page.coordinates) {
        this.#attachedWorkspace = page.coordinates;
        const snap = this.store.getSnapshot();
        const item = snap.sessions.find(i => i.sessionId === sessionId);
        const matchedWs = item?.workspaceId
          ? snap.workspaces.find(w => w.id === item.workspaceId)
          : snap.workspaces.find(w => sameWorkspace(w, page.coordinates));
        const targetWsId = matchedWs?.id ?? null;
        const targetWsPath = page.coordinates.path ?? matchedWs?.path ?? "";
        postWsChanged = targetWsId !== snap.activeWorkspaceId;
        if (postWsChanged || targetWsPath !== snap.activeWorkspace) {
          postWsPatch = {
            activeWorkspaceId: targetWsId,
            activeWorkspace: targetWsPath,
            ...(postWsChanged ? emptyWorkspacePlugins(matchedWs) : {}),
          };
        }
      }
      this.#durableTurnRunning = running;
      this.store.setState(s => ({
        ...s,
        ...postWsPatch,
        historyLoaded: true,
        entries,
        earlierHistoryBefore: page.before ?? (page.hasInherited ? {interval:0, before:null} : null),
        activeSessionRunning: running,
        lastTerminalTurn: page.lastTerminalTurn,
      }));
      if (postWsChanged) this.#watchWorkspacePlugins();
    }
    const { durableSeq, durableControlSeq } = page;
    for (const intent of page.unmatchedToolIntents) this.#toolIntentsByEffect.set(intent.effect_id, intent);

    if (page.hasInherited && page.before === null) void this.loadEarlierHistory();

    const startLiveSubscriptions = () => {
      if (seq !== this.#selectionSeq) return;
      void this.refreshSessionModelAndRevision(sessionId, seq);
      if (this.mux.connected) {
        const target = sessionId;
        let readInteractionLists = false;
        const resumeWithLists = () => {
          if (seq !== this.#selectionSeq || !this.mux.connected) return;
          readInteractionLists = true;
          void this.refreshInteractions(sessionId, seq);
        };
        this.#stopInteractions = this.mux.subscribe<{
          body: {approvals: PendingApprovalItem[]; questions: PendingQuestionItem[]};
        }>(
          `/api/v2/${SESSION_API}/session/interactions/2/stream`, { target, input: null },
          {
            onItem: ({body}) => {
              if (seq !== this.#selectionSeq) return;
              const {approvals, questions} = body;
              this.store.setState(s => !s.approvals.length && !s.questions.length && !approvals.length && !questions.length
                ? s : {...s, approvals, questions});
            },
            onError: err => { if (err.kind !== "disconnected") resumeWithLists(); },
            onEnd: resumeWithLists,
          },
        );
        let observedFactSeq = durableSeq;
        let pendingLiveFlush = false;
        const flushLiveEntries = () => {
          pendingLiveFlush = false;
          this.#cancelLiveFrame = undefined;
          if (seq !== this.#selectionSeq) return;
          const liveEntries = reconciler.visibleLiveMessages();
          this.store.setState(s => ({
            ...s, liveEntries,
            activeSessionRunning: this.#durableTurnRunning || liveEntries.length > 0,
          }));
        };
        const cancelQueuedLiveFrame = () => {
          if (!pendingLiveFlush) return;
          pendingLiveFlush = false;
          this.#cancelLiveFrame?.();
          this.#cancelLiveFrame = undefined;
        };
        const scheduleLiveFlush = () => {
          if (typeof window !== "undefined" && typeof window.requestAnimationFrame === "function") {
            if (pendingLiveFlush) return;
            pendingLiveFlush = true;
            const rafId = window.requestAnimationFrame(() => flushLiveEntries());
            this.#cancelLiveFrame = () => window.cancelAnimationFrame(rafId);
            return;
          }
          flushLiveEntries();
        };
        this.#stopModel = this.mux.subscribe<{ target: unknown; body: ModelLivePage }>(
          `/api/v2/${SESSION_API}/session/model-observe/4/stream`,
          { target, input: null },
          {
            onItem: wrapper => {
              if (seq !== this.#selectionSeq || wrapper.body.purpose !== "conversation") return;
              const snapshot = liveDecoder.push(wrapper.body);
              if (snapshot && reconciler.applyLiveSnapshot(snapshot, observedFactSeq)) {
                scheduleLiveFlush();
              }
            },
            onError: () => {
              if (seq !== this.#selectionSeq) return;
              cancelQueuedLiveFrame();
              liveDecoder.resetForReconnect();
            },
          },
        );
        this.#stopObservation = this.mux.subscribe<{ target: unknown; body: Record<string, unknown> }>(
          `/api/v2/${SESSION_API}/session/observe/10/stream`,
          { target, input: { control_seq: durableControlSeq, fact_seq: durableSeq } },
          {
            onItem: wrapper => {
              if (seq !== this.#selectionSeq) return;
              const obs = (wrapper?.body ?? wrapper) as Record<string, unknown>;
              if (obs?.kind === "control" && typeof obs.durable_control_seq === "number") {
                this.#observeControlRevision(obs.durable_control_seq);
              } else if (obs?.kind === "fact" && obs.fact && typeof obs.fact === "object") {
                const fact = obs.fact as Record<string, unknown>;
                if (typeof fact.seq !== "number" || fact.seq <= observedFactSeq) return;
                observedFactSeq = fact.seq;
                const signals = projectConversationFact(fact, this.#toolIntentsByEffect);
                if (readInteractionLists && (signals.kind === "tool_intent" || signals.kind === "tool_started" ||
                    signals.kind === "tool_result" || signals.kind === "tool_rejected" || signals.sawTurnTerminal)) {
                  void this.refreshInteractions(sessionId, seq);
                }
                const { entry } = signals;
                const retired = signals.settledEffect !== undefined && reconciler.markDurableSettled(signals.settledEffect);
                if (entry || retired || signals.sawTurnTerminal || signals.sawTurnAccepted) {
                  if (retired || signals.sawTurnTerminal) {
                    cancelQueuedLiveFrame();
                  }
                  if (signals.sawTurnTerminal) {
                    this.#durableTurnRunning = false;
                  } else if (signals.sawTurnAccepted) {
                    this.#durableTurnRunning = true;
                  }
                  this.store.setState(s => {
                    const liveEntries = retired ? reconciler.visibleLiveMessages() : s.liveEntries;
                    let entries = s.entries;
                    if (entry) {
                      const pending = signals.messageId && `optimistic-${signals.messageId}`;
                      const optimisticIndex = pending ? entries.findIndex(current => current.id === pending) : -1;
                      if (optimisticIndex < 0) entries = [...entries, entry];
                      else {
                        entries = entries.slice();
                        entries[optimisticIndex] = entry;
                      }
                    }
                    return {
                      ...s, liveEntries, entries,
                      lastTerminalTurn: signals.sawTurnTerminal ? signals.turnId : s.lastTerminalTurn,
                      activeSessionRunning: this.#durableTurnRunning || liveEntries.length > 0,
                    };
                  });
                  if (entry?.historicalSurface || signals.sawTurnTerminal) {
                    this.#ensureSurfacesSubscription(sessionId, seq);
                    if (!this.#stopSurfaces) {
                      void this.refreshSessionSurfaces(sessionId, seq);
                    }
                  }
                  if (signals.sawTurnTerminal && (this.#recentRead || !this.#touchListedSessionActivity(sessionId))) {
                    void this.refreshRecentSessions();
                  }
                }
              }
            },
            onError: err => {
              if (seq !== this.#selectionSeq) return;
              this.#stopObservation = undefined;
              if (err.kind !== "disconnected") this.store.setState(s => ({ ...s, lastError: err.message }));
            },
            onEnd: () => {
              if (seq === this.#selectionSeq) this.#stopObservation = undefined;
            },
          },
        );
        this.#ensureSurfacesSubscription(sessionId, seq);
      } else {
        void this.refreshInteractions(sessionId, seq);
        void this.refreshSessionSurfaces(sessionId, seq);
      }
    };

    if (typeof requestAnimationFrame === "function") {
      let rafId: number | undefined;
      let timerId: ReturnType<typeof setTimeout> | undefined;
      const run = () => {
        if (this.#pendingStreamAttach?.run === run) this.#pendingStreamAttach = undefined;
        startLiveSubscriptions();
      };
      const cancel = () => {
        if (rafId !== undefined && typeof cancelAnimationFrame === "function") cancelAnimationFrame(rafId);
        if (timerId !== undefined) clearTimeout(timerId);
        rafId = undefined;
        timerId = undefined;
      };
      this.#pendingStreamAttach = { run, cancel };
      rafId = requestAnimationFrame(() => {
        rafId = undefined;
        timerId = setTimeout(() => {
          timerId = undefined;
          run();
        }, 0);
      });
    } else {
      startLiveSubscriptions();
    }
  }

  #ensureSurfacesSubscription(
    sessionId: string,
    seq: number,
  ): void {
    if (
      seq !== this.#selectionSeq ||
      !this.mux.connected ||
      this.#stopSurfaces
    ) {
      return;
    }
    this.#stopSurfaces = this.mux.subscribe<
      SessionSurfacesSnapshotWire | { body: SessionSurfacesSnapshotWire }
    >(
      `/api/v2/${SESSION_SURFACES_API}/session-surfaces/observe/1/stream`,
      { session_id: sessionId },
      {
        onItem: wrapper => {
          if (seq !== this.#selectionSeq) return;
          const snap = ((wrapper as { body?: SessionSurfacesSnapshotWire })?.body ??
            wrapper) as SessionSurfacesSnapshotWire;
          if (Array.isArray(snap?.surfaces)) {
            this.store.setState(s => ({ ...s, liveSurfaces: snap.surfaces }));
          }
        },
        onError: () => {
          if (seq !== this.#selectionSeq) return;
          this.#stopSurfaces = undefined;
          this.store.setState(s =>
            s.liveSurfaces.length === 0 ? s : { ...s, liveSurfaces: [] },
          );
        },
        onEnd: () => {
          if (seq !== this.#selectionSeq) return;
          this.#stopSurfaces = undefined;
        },
      },
    );
  }

  async openChildHistory(root: string, child: string, signal: AbortSignal) {
    const {body} = await this.mux.call<{body:{tree:{descendants:{status:{session_id:string}}[]}}}>(
      `/api/v2/${SESSION_API}/session/inspect/10/read`, {target:root, input:null}, signal);
    if (!body.tree.descendants.some(row => row.status.session_id === child)) throw new Error(t("childChat.outsideTree"));
    return (before: number | null) =>
      this.#readHistoryPage(child, before, false, signal, {limit:32, includeInherited:false});
  }

  async #readHistoryPage(
    sessionId: string,
    before: number | null,
    includeCoordinates = false,
    signal?: AbortSignal,
    options?: {limit:number; includeInherited:boolean},
  ): Promise<HistoryPageSnapshot> {
    type WireEntry = {
      id: string;
      role: "user" | "assistant" | "tool";
      turn_id?: string;
      effect_id?: string;
      subcall?: ConversationSubcall;
      fact_seq?: number;
      timestamp_ms?: number;
      message_id?: string;
      text: string;
      prompt_text?: string;
      reasoning?: string;
      tool_name?: string;
      tool_result?: Record<string, unknown>;
      historical_surface?: HistoricalSurfaceSummary;
      is_error?: boolean;
    };
    type Reply = {
      target: string;
      coordinates?: WorkspaceCoordinates;
      has_inherited?: boolean;
      body: {
        entries: WireEntry[];
        settled_effects?: string[];
        unmatched_tool_intents?: HistoryPageSnapshot["unmatchedToolIntents"];
        running?: boolean;
        last_terminal_turn?: string;
        durable_seq: number;
        durable_control_seq: number;
        has_more: boolean;
        next_before_seq?: number | null;
      };
    };
    const reply = await this.mux.call<Reply>(
      `/api/v2/${SESSION_API}/session/conversation-history/2/read`,
      {
        target: sessionId,
        input: {
          before,
          limit: options?.limit ?? 128,
          include_inherited: options?.includeInherited ?? true,
          ...(includeCoordinates && { include_coordinates: true }),
        },
      },
      signal,
    );
    if (reply.target !== sessionId) {
      throw new Error("Session history target mismatch");
    }
    const {
      entries,
      settled_effects = [],
      unmatched_tool_intents = [],
      running = false,
      last_terminal_turn,
      durable_seq,
      durable_control_seq,
      has_more,
      next_before_seq,
    } = reply.body;
    const nextCursor = has_more ? Number(next_before_seq ?? entries[0]?.fact_seq ?? 0) : null;
    if (
      !Array.isArray(entries) ||
      !Number.isSafeInteger(durable_seq) ||
      durable_seq < 0 ||
      !Number.isSafeInteger(durable_control_seq) ||
      durable_control_seq < 0 ||
      (has_more &&
        (!Number.isSafeInteger(nextCursor) ||
          nextCursor! <= 0 ||
          (before !== null && nextCursor! >= before)))
    ) {
      throw new Error("Invalid session history page");
    }
    return {
      coordinates: reply.coordinates,
      entries: entries.map(row => ({
        messageId: row.message_id,
        entry: {
          id: row.id,
          role: row.role,
          text: row.text,
          ...(row.turn_id !== undefined && { turnId: row.turn_id }),
          ...(row.effect_id !== undefined && { effectId: row.effect_id }),
          ...(row.subcall !== undefined && { subcall: row.subcall }),
          ...(row.fact_seq !== undefined && { factSeq: row.fact_seq }),
          ...(row.timestamp_ms !== undefined && { timestampMs: row.timestamp_ms }),
          ...(row.prompt_text !== undefined && { promptText: row.prompt_text }),
          ...(row.reasoning !== undefined && { reasoning: row.reasoning }),
          ...(row.tool_name !== undefined && { toolName: row.tool_name }),
          ...(row.tool_result !== undefined && { toolResult: row.tool_result }),
          ...(row.historical_surface !== undefined && { historicalSurface: row.historical_surface }),
          ...(row.is_error && { isError: true }),
        } as ConversationEntry,
      })),
      settledEffects: Array.isArray(settled_effects) ? settled_effects : [],
      unmatchedToolIntents: Array.isArray(unmatched_tool_intents) ? unmatched_tool_intents : [],
      running: Boolean(running),
      lastTerminalTurn: typeof last_terminal_turn === "string" ? last_terminal_turn : undefined,
      durableSeq: durable_seq,
      durableControlSeq: durable_control_seq,
      hasInherited: reply.has_inherited === true,
      before: nextCursor,
    };
  }

  async loadEarlierHistory(): Promise<void> {
    const { activeSessionId, earlierHistoryBefore, loadingEarlierHistory } = this.store.getSnapshot();
    if (!activeSessionId || earlierHistoryBefore === null || loadingEarlierHistory) return;
    const selection = this.#selectionSeq;
    this.store.setState(s => ({ ...s, loadingEarlierHistory: true }));
    try {
      if (typeof earlierHistoryBefore === "object") {
        const target = activeSessionId;
        const cursor = earlierHistoryBefore;
        type Page = {source:string | null; messages:InheritedMessage[]; earlier:InheritedCursor | null};
        const reply = await this.mux.call<{target:typeof target; body:Page}>(
          `/api/v2/${SESSION_API}/session/inherited-history/1/read`, {target, input:cursor});
        if (selection !== this.#selectionSeq) return;
        if (reply.target !== activeSessionId) {
          throw Error("Inherited history target mismatch");
        }
        const {source, messages, earlier} = reply.body;
        if (!Array.isArray(messages) || (messages.length && !source) || (earlier && !(
          (earlier.interval === cursor.interval + 1 && earlier.before === null) ||
          (earlier.interval === cursor.interval && earlier.before !== null && Number.isSafeInteger(earlier.before) &&
            earlier.before > 0 && (cursor.before === null || earlier.before < cursor.before))
        ))) throw Error("Invalid inherited history page");
        const entries: ConversationEntry[] = messages.map(row => ({
          id:`inherited-${source}-${row.seq}`, role:row.role, text:row.text,
          reasoning:row.reasoning, isError:row.is_error, previewOnly:row.truncated,
        }));
        this.store.setState(s => ({...s, inheritedEntries:entries.concat(s.inheritedEntries),
          earlierHistoryBefore:earlier, loadingEarlierHistory:false}));
        return;
      }
      const page = await this.#readHistoryPage(activeSessionId, earlierHistoryBefore, false, this.#attachAbort?.signal);
      if (selection !== this.#selectionSeq) return;
      const older: ConversationEntry[] = page.entries.map(item => item.entry);
      const intents = new Map(page.unmatchedToolIntents.map(intent => [intent.effect_id, intent]));
      this.store.setState(s => {
        const merged = intents.size === 0
          ? older.concat(s.entries)
          : older.concat(s.entries.map(entry => {
              const intent = entry.role === "tool" && entry.effectId ? intents.get(entry.effectId) : undefined;
              if (!intent) return entry;
              intents.delete(intent.effect_id);
              const toolName = entry.toolName && entry.toolName !== "tool" ? entry.toolName : intent.name;
              const historicalSurface = entry.historicalSurface ?? (!entry.isError ? intent.historical_surface : undefined);
              return { ...entry, toolName, historicalSurface, subcall: intent.subcall };
            }));
        for (const [id, intent] of intents) this.#toolIntentsByEffect.set(id, intent);
        return {
          ...s,
          entries: merged,
          lastTerminalTurn: s.lastTerminalTurn ?? page.lastTerminalTurn,
          earlierHistoryBefore: page.before ?? (page.hasInherited ? {interval:0, before:null} : null),
          loadingEarlierHistory: false,
        };
      });
    } catch (err) {
      if (selection === this.#selectionSeq) this.store.setState(s => ({
        ...s, loadingEarlierHistory: false, lastError: err instanceof Error ? err.message : String(err),
      }));
    }
  }

  async refreshInteractions(
    sessionId: string,
    expectedSeq = this.#selectionSeq,
  ): Promise<void> {
    const target = sessionId;
    const read = ++this.#interactionRead;
    const load = async <T>(route: string): Promise<T[] | undefined> => {
      try {
        const reply = await this.mux.call<{body: T[]}>(`/api/v2/${SESSION_API}/session/${route}/read`, {target, input:null});
        return reply.body;
      } catch (err) {
        const code = err instanceof MuxCallError ? (err.detail as {code?: string} | null)?.code : undefined;
        if (code === "unauthorized" || code === "not_found") return [];
        return undefined;
      }
    };
    const [approvals, questions] = await Promise.all([
      load<PendingApprovalItem>("approvals/1"), load<PendingQuestionItem>("questions/2"),
    ]);
    if (expectedSeq !== this.#selectionSeq || read !== this.#interactionRead || (!approvals && !questions)) return;
    this.store.setState(s => ({...s, approvals: approvals ?? s.approvals, questions: questions ?? s.questions}));
  }

  async answerApproval(item: PendingApprovalItem, approved: boolean): Promise<boolean> {
    const { activeSessionId } = this.store.getSnapshot();
    if (!activeSessionId) return false;
    const selection = this.#selectionSeq;
    const target = activeSessionId;
    try {
      const {body: accepted} = await this.mux.call<{body: boolean}>(`/api/v2/${SESSION_API}/session/answer-approval/1/mutation`, {
        target,
        input: {
          owner: item.subject.session_id,
          id: item.id,
          decision: approved ? "allow_once" : "deny",
        },
      });
      if (selection === this.#selectionSeq) this.store.setState(s => ({
        ...s,
        approvals: s.approvals.filter(a => a.id !== item.id || a.subject.session_id !== item.subject.session_id
          || a.review?.request_sha256 !== item.review?.request_sha256),
        lastError: accepted ? s.lastError : t("interaction.unavailable"),
      }));
      return accepted;
    } catch (err) {
      if (selection === this.#selectionSeq) this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
      return false;
    }
  }

  async answerQuestion(questionId: string, answer: QuestionAnswer): Promise<boolean> {
    const { activeSessionId } = this.store.getSnapshot();
    if (!activeSessionId) return false;
    const selection = this.#selectionSeq;
    if (!answer.review && (!answer.answers.length || answer.answers.some(text => !text.trim()))) {
      this.store.setState(s => ({ ...s, lastError: t("question.incomplete") }));
      return false;
    }
    const target = activeSessionId;
    try {
      const {body: accepted} = await this.mux.call<{body: boolean}>(
        `/api/v2/${SESSION_API}/session/answer-question/2/mutation`, {
          target, input: {id: questionId, answer},
        },
      );
      if (selection === this.#selectionSeq) this.store.setState(s => ({
        ...s,
        questions: s.questions.filter(q => q.id !== questionId || q.review?.binding !== answer.review?.binding),
        lastError: accepted ? s.lastError : t("interaction.unavailable"),
      }));
      return accepted;
    } catch (err) {
      if (selection === this.#selectionSeq) this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
      return false;
    }
  }

  async submitPrompt(text: string, delivery: Delivery = "next_turn"): Promise<{ restoreText?: string }> {
    this.#clearPrefetchedHistory();
    const hasText = /\S/.test(text);
    const snap = this.store.getSnapshot();
    this.#flushPendingStreamAttach();
    const draft = snap.draft;
    const {files: attachments, uploading} = draft.media.getSnapshot();
    const references = draft.references.getSnapshot();
    if (uploading) return {restoreText: text};
    if (!hasText && attachments.length === 0 && references.length === 0) return {};

    draft.submitting++;
    if (attachments.length) draft.media.setState(s => ({...s, files: []}));
    if (references.length) draft.references.setState([]);
    try {
      const outcome = await this.#submitDraft(snap, text, hasText, attachments, references, delivery);
      if (outcome.restoreText && !draft.text) draft.text = outcome.restoreText;
      return outcome;
    } finally {
      draft.submitting--;
    }
  }

  async #submitDraft(
    snap: WorkbenchModelState,
    text: string,
    hasText: boolean,
    attachments: PublishedFileRef[],
    references: FrozenReferenceWire[],
    delivery: Delivery,
  ): Promise<{ restoreText?: string }> {
    this.#flushPendingStreamAttach();
    const draft = snap.draft;
    let { activeSessionId, historyLoaded } = snap;
    if (!activeSessionId) {
      activeSessionId = await this.#materializeDraft(snap.activeWorkspaceId ?? undefined, draft);
      const current = this.store.getSnapshot();
      if (!activeSessionId || current.draft !== draft || current.activeSessionId !== activeSessionId) {
        if (attachments.length) draft.media.setState(s => ({...s, files: [...attachments, ...s.files]}));
        if (references.length) draft.references.setState(curr => [...references, ...curr]);
        return { restoreText: text };
      }
      historyLoaded = current.historyLoaded;
    }
    const selected = () => this.store.getSnapshot().activeSessionId === activeSessionId;

    const retry = draft.retry;
    const sameMessage = retry && retry.text === text && retry.files.length === attachments.length &&
      retry.files.every((file, i) => {
        const current = attachments[i]!;
        return file === current || (file.id === current.id && file.name === current.name && file.bytes === current.bytes);
      });
    const override = sameMessage ? retry.override : snap.turnModelOverride;
    let input: UncertainSubmission["input"];
    if (sameMessage) {
      input = retry.input;
    } else {
      const content: Array<Record<string, unknown>> = [];
      if (hasText) content.push({kind:"text", text});
      for (const file of attachments) content.push({kind:"file", file});
      for (const ref of references) content.push({kind:"reference", reference: ref.raw});
      input = {
        origin: "user", delivery, message_id: `msg_${this.#clientMessageTag}_${++this.#nextMessageSeq}`, content,
        model: override?.model ?? null, reasoning_effort: override?.reasoning_effort ?? null,
        sandbox: snap.sandboxMode || null,
      };
    }

    const messageId = input.message_id;
    const optimisticId = `optimistic-${messageId}`;
    if (selected()) {
      this.store.setState(s => ({
        ...s,
        entries: [
          ...s.entries.filter(e => e.id !== optimisticId),
          {
            id: optimisticId,
            role: "user",
            text: hasText
              ? text
              : attachments.length > 0
                ? attachments.map(a => `[${a.name}]`).join(" ")
                : references.map(r => `@${r.label}`).join(" "),
          },
        ],
      }));
    }

    const accepted = async (reload: boolean) => {
      draft.retry = null;
      draft.error = null;
      if (selected()) {
        if (override && this.store.getSnapshot().turnModelOverride === override) this.setTurnModelOverride(null);
        if (reload) await this.#attachSession(activeSessionId);
        else this.#ensureSurfacesSubscription(activeSessionId, this.#selectionSeq);
      }
      if (reload || this.#recentRead || !this.#touchListedSessionActivity(activeSessionId)) {
        void this.refreshRecentSessions();
      }
      return {};
    };
    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/submit/8/mutation`, {
        target: activeSessionId,
        input,
      });
      return accepted(!historyLoaded);
    } catch (err) {
      if (err instanceof MuxCallError && (err.kind === "outcome_unknown" ||
        (err.kind === "domain" && (err.detail as {code?: string} | null)?.code === "message_outcome_unknown"))) {
        const status = await this.mux.call<{body: {session_id: string; message_id: string} | null}>(
          `/api/v2/${SESSION_API}/session/message-status/4/read`, {target:activeSessionId, input:messageId},
        ).catch(() => null);
        if (status?.body?.message_id === messageId && status.body.session_id === activeSessionId) {
          return accepted(true);
        }
        draft.retry = {text, files:attachments, override, input};
      } else {
        draft.retry = null;
      }

      if (attachments.length) draft.media.setState(s => ({...s, files: [...attachments, ...s.files]}));
      if (references.length) draft.references.setState(curr => [...references, ...curr]);
      draft.error = err instanceof Error ? err.message : String(err);
      if (selected()) {
        this.store.setState(s => ({
          ...s,
          entries: s.entries.filter(e => e.id !== optimisticId), lastError: draft.error,
        }));
        if (!historyLoaded && this.mux.connected) await this.#attachSession(activeSessionId);
      }
      return { restoreText: text };
    }
  }

  async cancelActiveTurn(): Promise<void> {
    this.#flushPendingStreamAttach();
    const { activeSessionId } = this.store.getSnapshot();
    if (!activeSessionId) return;
    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/cancel/5/mutation`, {
        target: activeSessionId,
        input: {
          target: { kind: "session", id: { keep_inbox: true } },
          reason: "user",
        },
      });
    } catch (err) {
      if (this.store.getSnapshot().activeSessionId !== activeSessionId) return;
      this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
    }
  }

  async attachFile(file: Blob & { name?: string }): Promise<PublishedFileRef | null> {
    const { draft, activeSessionId } = this.store.getSnapshot();
    draft.media.setState(s => ({ ...s, uploading: s.uploading + 1 }));
    try {
      const hostEpoch = this.mux.hostEpoch ?? (await this.mux.ensureHostEpoch());
      const uploaded = await publishFileAttachment(
        file,
        hostEpoch,
        activeSessionId,
      );
      const isImage =
        (typeof file.type === "string" && file.type.startsWith("image/"))
        || /\.(png|jpe?g|gif|webp|svg|bmp|avif)$/i.test(uploaded.name);
      if (isImage && typeof URL !== "undefined" && typeof URL.createObjectURL === "function") {
        try {
          if (!this.#attachmentPreviews.has(uploaded.id)) {
            if (this.#attachmentPreviews.size >= 64) {
              const oldest = this.#attachmentPreviews.keys().next().value;
              if (oldest !== undefined) {
                const entry = this.#attachmentPreviews.get(oldest);
                this.#attachmentPreviews.delete(oldest);
                if (entry) URL.revokeObjectURL(entry.url);
              }
            }
            this.#attachmentPreviews.set(uploaded.id, {
              url: URL.createObjectURL(file),
              name: uploaded.name,
            });
          }
        } catch {
          // Non-browser test mocks may omit object URL support.
        }
      }
      draft.media.setState(s => ({files: [...s.files, uploaded], uploading: s.uploading - 1}));
      return uploaded;
    } catch (err) {
      draft.error = err instanceof Error ? err.message : String(err);
      draft.media.setState(s => ({...s, uploading: s.uploading - 1}));
      if (this.store.getSnapshot().draft === draft) this.store.setState(s => ({...s, lastError: draft.error}));
      return null;
    }
  }

  removePendingAttachment(file: PublishedFileRef): void {
    this.store.getSnapshot().draft.media.setState(s => ({
      ...s,
      files: s.files.filter(candidate => candidate !== file),
    }));
  }

  getAttachmentPreviewUrl(fileId: string): string | null {
    return this.#attachmentPreviews.get(fileId)?.url ?? null;
  }

  getAttachmentPreviewByName(name: string): string | null {
    for (const entry of this.#attachmentPreviews.values()) {
      if (entry.name === name) return entry.url;
    }
    return null;
  }

  async captureSessionReference(sourceSessionId: string, label: string): Promise<FrozenReferenceWire | null> {
    const snap = this.store.getSnapshot();
    const draft = snap.draft;
    const currentRefs = draft.references.getSnapshot();
    if (currentRefs.length >= 4) return null;
    if (currentRefs.some(r => r.sourceSessionId === sourceSessionId)) return null;
    let target = snap.activeSessionId;
    if (!target) {
      target = await this.#materializeDraft(snap.activeWorkspaceId ?? undefined, draft);
      if (!target) return null;
    }
    try {
      const response = await this.mux.call<{ body?: Record<string, unknown> }>(
        `/api/v2/${SESSION_API}/session/reference-capture/1/read`,
        { target, input: { session_id: sourceSessionId } },
      );
      const raw = (response?.body ?? response) as Record<string, unknown> | undefined;
      if (!raw || typeof raw !== "object") return null;
      const ref: FrozenReferenceWire = {
        id: typeof raw.id === "string" ? raw.id : `ref-${sourceSessionId}`,
        label: label || sourceSessionId,
        sourceSessionId,
        raw,
      };
      draft.references.setState(list => (list.length >= 4 ? list : [...list, ref]));
      return ref;
    } catch (err) {
      this.store.setState(s => ({ ...s, lastError: err instanceof Error ? err.message : String(err) }));
      return null;
    }
  }

  removeStagedReference(ref: FrozenReferenceWire): void {
    this.store.getSnapshot().draft.references.setState(list => list.filter(item => item !== ref));
  }

  async readSessionTelemetry(sessionId: string, signal?: AbortSignal, includePanelDetails = true): Promise<SessionTelemetrySnapshot> {
    const snapshot: SessionTelemetrySnapshot = { sessionId };
    const [metricsRes, inspectRes, mcpRes] = await Promise.all([
      this.mux.call<{
        body?: {
          summary?: {
            attempts?: number;
            tokens?: {
              input_tokens?: number;
              output_tokens?: number;
              reasoning_tokens?: number;
              cache_read_tokens?: number | null;
            };
            last_context?: {
              input_tokens?: number;
              description?: { profile?: { context_window_tokens?: number } };
            } | null;
          };
        };
      }>(`/api/v2/${SESSION_API}/session/metrics/1/read`, { target: sessionId, input: null }, signal).catch(() => null),
      includePanelDetails ? this.mux.call<{
        body?: {
          active_turn_id: string | null;
          tree: {descendants: Array<{task_name: string; parent_session_id: string; status: {
            session_id: string;
            has_open_turn: boolean; has_active_activation: boolean;
            has_waking_message: boolean; has_active_program: boolean;
          }}>};
        };
      }>(`/api/v2/${SESSION_API}/session/inspect/10/read`, { target: sessionId, input: null }, signal).catch(() => null) : null,
      includePanelDetails ? this.mux.call<{
        servers: Array<{ ready: boolean; tools: Array<{selected: boolean}> }>;
      }>(`/api/v2/${CONFIG_API}/mcp-configuration/status/1/read`, {}, signal).catch(() => null) : null,
    ]);

    const summary = metricsRes?.body?.summary;
    if (summary) {
      snapshot.attempts = summary.attempts;
      snapshot.inputTokens = summary.tokens?.input_tokens;
      snapshot.outputTokens = summary.tokens?.output_tokens;
      snapshot.reasoningTokens = summary.tokens?.reasoning_tokens;
      snapshot.cachedInputTokens = summary.tokens?.cache_read_tokens ?? undefined;
      const lastCtx = summary.last_context;
      if (lastCtx) {
        snapshot.contextUsedTokens = lastCtx.input_tokens;
        snapshot.contextWindowTokens = lastCtx.description?.profile?.context_window_tokens;
      }
    }
    const inspect = inspectRes?.body;
    if (inspect) {
      snapshot.runningTurns = inspect.active_turn_id ? 1 : 0;
      const catalog: SubagentCatalog = {byParent: new Map(), activeCount: 0};
      for (const {status, parent_session_id, task_name} of inspect.tree.descendants) {
        const running = status.has_open_turn || status.has_active_activation || status.has_active_program;
        const activity = running ? "running" : status.has_waking_message ? "waiting" : "idle";
        if (activity !== "idle") catalog.activeCount++;
        let siblings = catalog.byParent.get(parent_session_id);
        if (!siblings) {
          siblings = [];
          catalog.byParent.set(parent_session_id, siblings);
        }
        siblings.push({sessionId: status.session_id, taskName: task_name, status: activity});
      }
      snapshot.subagents = catalog;
    }
    if (mcpRes) {
      snapshot.mcpServersTotal = mcpRes.servers.length;
      snapshot.mcpServersReady = 0;
      snapshot.mcpToolsCount = 0;
      for (const server of mcpRes.servers) {
        if (!server.ready) continue;
        snapshot.mcpServersReady++;
        for (const tool of server.tools) if (tool.selected) snapshot.mcpToolsCount++;
      }
    }
    return snapshot;
  }

  async listSessionCommands(
    sessionId: string | null,
    signal?: AbortSignal,
  ): Promise<{ revision: CommandRevisionWire | null; commands: SessionCommandDescriptor[] }> {
    if (!sessionId) return { revision: null, commands: [] };
    try {
      const res = await this.mux.call<{
        body?: {
          revision?: CommandRevisionWire;
          commands?: Array<{
            id: string;
            name: string;
            description?: string;
            draft_safe?: boolean;
            composer_input?: { kind?: string; hint?: string; attachments?: boolean } | null;
          }>;
        };
      }>(`/api/v2/${SESSION_API}/session/commands/2/read`, { target: sessionId, input: null }, signal);
      const body = res?.body;
      const commands: SessionCommandDescriptor[] = (body?.commands ?? [])
        .filter(cmd => cmd.composer_input || cmd.id === "rsi.goal.command")
        .map(cmd => ({
        id: cmd.id,
        name: cmd.name,
        description: cmd.description ?? "",
        draftSafe: cmd.draft_safe === true,
        inputKind: cmd.composer_input?.kind === "text" ? "text" : "none",
        inputHint: cmd.composer_input?.hint ?? "",
        acceptsAttachments: cmd.composer_input?.attachments === true,
      }));
      return { revision: body?.revision ?? null, commands };
    } catch {
      return { revision: null, commands: [] };
    }
  }

  async executeSessionCommand(
    command: string,
    text: string,
    expectedRevision: CommandRevisionWire | null,
    files: readonly PublishedFileRef[] = [],
  ): Promise<boolean> {
    const {activeSessionId, activeWorkspaceId, draft} = this.store.getSnapshot();
    const target = activeSessionId ?? await this.#materializeDraft(activeWorkspaceId ?? undefined, draft);
    if (!target || this.store.getSnapshot().activeSessionId !== target) return false;
    const revision = expectedRevision ?? this.#commandRevision;
    const retry = draft.uncertainCommand;
    const requestId = retry?.target === target && retry.command === command && retry.text === text
      && sameCommandRevision(retry.revision, revision)
      && retry.files.length === files.length && files.every((file, i) => file === retry.files[i])
      ? retry.requestId : `cmd_${this.#clientMessageTag}_${++this.#nextMessageSeq}`;
    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/execute-command/3/mutation`, {
        target, input:{command, request_id:requestId, expected_revision:revision,
          arguments:files.length ? {text, attachments:files.map(file => ({type:"file", file}))} : text},
      });
    } catch (error) {
      let accepted = false;
      if (uncertainCommandOutcome(error)) {
        draft.uncertainCommand = {target, command, text, files, revision, requestId};
        try {
          const status = await this.mux.call<{body:{request_id:string; command:string} | null}>(
            `/api/v2/${SESSION_API}/session/command-status/1/read`, {target, input:requestId});
          accepted = status.body?.request_id === requestId && status.body.command === command;
        } catch { /* Keep the same invocation for an explicit retry. */ }
      } else if (draft.uncertainCommand?.requestId === requestId) {
        delete draft.uncertainCommand;
      }
      if (!accepted) {
        if (this.store.getSnapshot().activeSessionId === target) {
          this.store.setState(s => ({...s, lastError:error instanceof Error ? error.message : String(error)}));
        }
        return false;
      }
    }
    if (draft.uncertainCommand?.requestId === requestId) delete draft.uncertainCommand;
    return true;
  }

  async compactActiveSession(): Promise<boolean> {
    const target = this.store.getSnapshot().activeSessionId;
    if (!target) return false;
    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/compact/2/mutation`, {
        target,
        input: null,
      });
      return true;
    } catch (err) {
      this.store.setState(s => ({ ...s, lastError: err instanceof Error ? err.message : String(err) }));
      return false;
    }
  }

  async listSessionSkills(sessionId: string | null, signal?: AbortSignal): Promise<SessionSkillDescriptor[]> {
    if (!sessionId) return [];
    try {
      const sourcesRes = await this.mux.call<{
        body?: { kind?: string; sources?: Array<{ id?: string; name?: string } | string> };
      }>(`/api/v2/${SESSION_API}/session/resource/1/read`, { target: sessionId, input: { kind: "sources" } }, signal);
      const rawSources = sourcesRes?.body?.sources ?? [];
      const sourceIds = rawSources
        .map(s => (typeof s === "string" ? s : s.id ?? s.name ?? ""))
        .filter(Boolean);
      const results: SessionSkillDescriptor[] = [];
      for (const source of sourceIds) {
        if (signal?.aborted) break;
        const listRes = await this.mux.call<{
          body?: {
            items?: Array<{
              id: string;
              name?: string;
              description?: string;
              source?: string;
              model_readable?: boolean;
            }>;
          };
        }>(
          `/api/v2/${SESSION_API}/session/resource/1/read`,
          { target: sessionId, input: { kind: "list", source } },
          signal,
        ).catch(() => null);
        for (const item of listRes?.body?.items ?? []) {
          results.push({
            id: item.id,
            name: item.name ?? item.id,
            description: item.description ?? "",
            source: item.source ?? source,
            modelReadable: item.model_readable !== false,
          });
        }
      }
      return results;
    } catch {
      return [];
    }
  }

  feedbackFor({ id, factSeq }: Pick<ConversationEntry, "id" | "factSeq">) {
    const { activeSessionId } = this.store.getSnapshot();
    if (!activeSessionId || !factSeq) return null;
    const target = activeSessionId;
    const selection = this.#selectionSeq;
    const currentSession = () => this.#selectionSeq === selection
      && this.store.getSnapshot().activeSessionId === activeSessionId;
    const publish = (head: SavedAnswerFeedback | null) => {
      if (!currentSession()) return;
      this.store.setState(state => {
        const index = state.entries.findIndex(item => item.id === id);
        const current = state.entries[index];
        const rating = head?.value.rating;
        if (!current || (current.rating === rating && current.feedbackVersion === head?.version)) return state;
        const entries = state.entries.slice();
        entries[index] = { ...current, rating, feedbackVersion: head?.version };
        return { ...state, entries };
      });
    };
    return {
      currentSession,
      read: async () => {
        const { body } = await this.mux.call<{ body: SavedAnswerFeedback | null }>(
          `/api/v2/${SESSION_API}/session/message-feedback/1/read`, { target, input: factSeq });
        publish(body);
        return body;
      },
      change: async (observed: SavedAnswerFeedback | null, value: AnswerFeedback | null) => {
        if (!currentSession()) return null;
        const { body } = await this.mux.call<{ body: { status: "saved" | "conflict"; current: SavedAnswerFeedback | null } }>(
          `/api/v2/${SESSION_API}/session/change-message-feedback/1/mutation`,
          { target, input: { message_seq: factSeq, if_version: observed?.version ?? null, value } });
        publish(body.current);
        return body;
      },
    };
  }

  async completeFileReference(query: string, signal?: AbortSignal): Promise<string[]> {
    const items = await this.completeFileReferenceItems(query, signal);
    return items.map(item => item.displayPath);
  }

  async completeFileReferenceItems(
    query: string,
    signal?: AbortSignal,
  ): Promise<Array<{ path: string; displayPath: string; kind: "file" | "directory" }>> {
    const { activeSessionId, draft } = this.store.getSnapshot();
    if (!activeSessionId) return [];
    const target = activeSessionId;
    try {
      const { body } = await completeWorkspacePaths(this.mux, target, query, signal);
      if (this.store.getSnapshot().draft !== draft) return [];
      return body.items.map(item => ({
        path: item.path,
        displayPath: item.display_path,
        kind: item.kind,
      }));
    } catch {
      return [];
    }
  }

  async loadDiffReview(action: ReviewAction = {kind: "open"}): Promise<void> {
    this.#reviewRead?.abort();
    const snap = this.store.getSnapshot();
    const {activeSessionId, reviewPage: current} = snap;
    const reviewTurn = action.kind === "open" ? action.turn : snap.reviewTurn;
    const empty = {reviewTurn, reviewPage:undefined, reviewFile:null, reviewFiles:[], reviewHunks:[]};
    if (!activeSessionId) {
      this.store.setState(s => ({...s, ...empty, reviewStatus:"ready"}));
      return;
    }
    const workspace = this.#attachedWorkspace;
    if (!workspace) return;
    const read = new AbortController();
    this.#reviewRead = read;
    const call = <T>(operation: string, args: object) => this.mux.call<T>(
      `/api/v2/${REVIEW_API}/workspace_review/${operation}/1/read`, {operation, ...args}, read.signal);
    const status = (reviewStatus: "ready" | "pending" | "expired") => {
      if (!read.signal.aborted) this.store.setState(s => ({...s, ...empty, reviewStatus}));
    };
    try {
      let page = current;
      let files = snap.reviewFiles;
      if (!page || action.kind === "open" || action.kind === "refresh") {
        const scope: ReviewScope = current?.scope ?? {
          workspace: await computeWorkspaceKey(workspace),
          conversation:{kind:"native", id:activeSessionId},
        };
        const {items} = await call<{items: ReviewSummary[]}>("latest", {scope, ...(reviewTurn && {turn:reviewTurn})});
        const latest = items[0];
        if (!latest || latest.phase === "pending") {
          status(latest ? "pending" : "ready");
          return;
        }
        page = {...latest, scope, offset:0, previous:[], next:null};
      } else if (action.kind === "page") {
        const {direction} = action;
        const offset = direction === "next" ? page.next : page.previous.at(-1);
        if (offset == null) return;
        const previous = direction === "next" ? [...page.previous, page.offset] : page.previous.slice(0,-1);
        page = {...page, offset, previous, next:null};
      }
      if (page.changed_files === 0) {
        if (!read.signal.aborted) this.store.setState(s => ({...s, ...empty, reviewStatus:"ready", reviewPage:page}));
        return;
      }
      if (page !== current) {
        const list = await call<{kind:"expired"} | {kind:"files"; has_more:boolean; files:ReviewChangedFile[]}>(
          "files", {scope:page.scope, id:page.id, offset:page.offset});
        if (list.kind === "expired") { status("expired"); return; }
        files = list.files;
        if (list.has_more && !files.length) throw Error("Invalid review file cursor");
        page.next = list.has_more ? page.offset + files.length : null;
      }
      const requestedPath = action.kind === "open" || action.kind === "select" ? action.path : undefined;
      const target = requestedPath ?? files[0]?.path ?? null;
      const parser = new StreamingDiffParser();
      if (target) {
        let offset = 0;
        for (;;) {
          const diff = await call<{kind:"expired"} | {kind:"diff"; text:string; has_more:boolean; next_offset:number}>(
            "diff", {scope:page.scope, id:page.id, path:target, offset});
          if (diff.kind === "expired") { status("expired"); return; }
          parser.pushChunk(diff.text);
          if (!diff.has_more) break;
          if (!Number.isSafeInteger(diff.next_offset) || diff.next_offset <= offset || diff.next_offset > 4 * 1024 * 1024) {
            throw Error("Invalid review diff cursor");
          }
          offset = diff.next_offset;
        }
      }
      if (!read.signal.aborted) this.store.setState(s => ({...s, reviewStatus:"ready", reviewTurn, reviewPage:page,
        reviewFiles:files, reviewFile:target, reviewHunks:parser.finish()}));
    } catch (error) {
      if (!read.signal.aborted) this.store.setState(s => ({...s, lastError:sessionErrorMessage(error)}));
    }
  }

  #clearTerminals(): void {
    for (const tab of this.#terminals) {
      tab.stopObserving?.();
    }
    this.#terminals = [];
    this.#activeTerminalKey = null;
    this.#terminalCatalogSessionId = null;
  }

  #activeTerminal(key?: string): ActiveTerminalBinding | null {
    if (key) return this.#terminals.find(tab => tab.key === key) ?? null;
    if (this.#activeTerminalKey) {
      const exact = this.#terminals.find(tab => tab.key === this.#activeTerminalKey);
      if (exact) return exact;
    }
    return this.#terminals[0] ?? null;
  }

  #snapshotTerminalTabs(): TerminalTabView[] {
    return this.#terminals.map(tab => ({
      key: tab.key,
      terminalId: tab.terminalId,
      shell: tab.shell,
      title: tab.title,
      phase: tab.phase,
      sandbox: tab.sandbox,
      hasControl: tab.hasControl,
      cols: tab.screen.cols,
      rows: tab.screen.rows,
      notice: tab.notice,
    }));
  }

  #syncTerminalState(updateOutput = false): void {
    const active = this.#activeTerminal();
    this.#activeTerminalKey = active?.key ?? null;
    const tabs = this.#snapshotTerminalTabs();
    const open = tabs.length > 0;
    this.store.setState(s => ({
      ...s,
      terminalOpen: open,
      terminalTabs: tabs,
      activeTerminalKey: this.#activeTerminalKey,
      ...(updateOutput ? { terminalOutput: active ? active.screen.readVisibleText() : "" } : {}),
    }));
  }

  #notifyTerminalPaint(): void {
    for (const listener of this.#terminalScreenListeners) {
      listener();
    }
  }

  getActiveTerminalScreen(key?: string): Vt100Screen | null {
    return this.#activeTerminal(key)?.screen ?? null;
  }

  onTerminalScreenPaint(listener: () => void): () => void {
    this.#terminalScreenListeners.add(listener);
    return () => {
      this.#terminalScreenListeners.delete(listener);
    };
  }

  async refreshTerminalCatalog(sessionIdOverride?: string): Promise<TerminalCatalogView | null> {
    const target = sessionIdOverride ?? this.store.getSnapshot().activeSessionId;
    if (!target) return null;
    try {
      const { body } = await this.mux.call<{
        body: {
          location: WorkspaceLocation;
          sandbox: SandboxMode;
          program: string;
          arguments: string[];
          cwd: string;
          shells: Array<{ id: string; label: string; program: string; arguments: string[]; is_default: boolean }>;
          bindings: Array<{ key: string; shell: string; title?: string | null; terminal: { id: string } }>;
        };
      }>(`/api/v2/${SESSION_API}/session/terminal-shells/1/read`, { target, input: null });
      if (!body || !Array.isArray(body.shells) || this.store.getSnapshot().activeSessionId !== target) {
        return null;
      }
      const catalog: TerminalCatalogView = {
        location: body.location,
        sandbox: body.sandbox,
        program: body.program,
        arguments: Array.isArray(body.arguments) ? body.arguments : [],
        cwd: body.cwd,
        shells: body.shells.map(option => ({
          id: option.id,
          label: option.label,
          program: option.program,
          arguments: Array.isArray(option.arguments) ? option.arguments : [],
          isDefault: Boolean(option.is_default),
        })),
      };
      this.#terminalCatalogSessionId = target;
      // Synchronize existing tab metadata (shell/title) from authoritative catalog bindings.
      let metadataChanged = false;
      if (Array.isArray(body.bindings)) {
        for (const row of body.bindings) {
          const existing = this.#terminals.find(tab => tab.key === row.key);
          if (existing) {
            const nextTitle = typeof row.title === "string" ? row.title : null;
            if (existing.shell !== row.shell || existing.title !== nextTitle) {
              existing.shell = row.shell;
              existing.title = nextTitle;
              metadataChanged = true;
            }
          }
        }
      }
      this.store.setState(s => ({
        ...s,
        terminalCatalog: catalog,
        ...(metadataChanged ? { terminalTabs: this.#snapshotTerminalTabs() } : {}),
      }));
      return catalog;
    } catch {
      return null;
    }
  }

  async openTerminal(
    cols = 80,
    rows = 24,
    options?: { shell?: string; title?: string; createNew?: boolean },
  ): Promise<boolean> {
    let { activeSessionId } = this.store.getSnapshot();
    if (!activeSessionId) {
      activeSessionId = await this.createSession();
    }
    if (!activeSessionId) return false;
    const createNew = Boolean(options?.createNew);
    if (!createNew && this.#terminals.length > 0 && this.#terminals[0]!.sessionId === activeSessionId) {
      this.#syncTerminalState();
      return true;
    }
    if (this.#terminals.length >= MAX_TERMINAL_TABS && this.#terminals[0]?.sessionId === activeSessionId) {
      this.store.setState(s => ({ ...s, lastError: t("terminal.limitReached") }));
      return false;
    }

    const key = `term_${randomHex(8)}`;
    const target = activeSessionId;
    const reqInput: Record<string, unknown> = {
      type: "create",
      key,
      size: { columns: cols, rows },
    };
    if (options?.shell) reqInput.shell = options.shell;
    if (options?.title?.trim()) reqInput.title = options.title.trim();

    try {
      const { body } = await this.mux.call<{
        body: {
          type: "attached";
          value: {
            id: string;
            stream_epoch: number;
            terminal: {
              id: string;
              controller?: string | null;
              controller_epoch: number;
              sandbox?: SandboxMode;
              size?: { rows: number; columns: number };
              phase?: { state?: "running" | "exited" | "failed" };
            };
          };
        };
      }>(
        `/api/v2/${SESSION_API}/session/terminal/4/mutation`,
        { target, input: reqInput },
      );
      const attached = body?.value;
      if (body?.type !== "attached" || !attached?.id || !attached.terminal?.id ||
          !Number.isSafeInteger(attached.stream_epoch) || attached.stream_epoch < 1 ||
          !Number.isSafeInteger(attached.terminal.controller_epoch) || attached.terminal.controller_epoch < 1) {
        throw new Error("PTY terminal attachment missing live coordinates");
      }
      if (
        this.store.getSnapshot().activeSessionId !== activeSessionId ||
        (!createNew && this.#terminals.some(tab => tab.sessionId === activeSessionId)) ||
        this.#terminals.length >= MAX_TERMINAL_TABS
      ) {
        await this.#closeTerminalKey(target, key);
        return this.#terminals.some(tab => tab.sessionId === activeSessionId);
      }
      const catalog = this.store.getSnapshot().terminalCatalog;
      const defaultShellId = options?.shell ?? catalog?.shells[0]?.id ?? "shell";
      const termCols = attached.terminal.size?.columns ?? cols;
      const termRows = attached.terminal.size?.rows ?? rows;
      const binding: ActiveTerminalBinding = {
        sessionId: activeSessionId,
        key,
        terminalId: attached.terminal.id,
        attachmentId: attached.id,
        shell: defaultShellId,
        title: options?.title?.trim() || null,
        phase: attached.terminal.phase?.state ?? "running",
        sandbox: attached.terminal.sandbox ?? catalog?.sandbox ?? this.store.getSnapshot().sandboxMode,
        hasControl: attached.terminal.controller === undefined || attached.terminal.controller === attached.id,
        epoch: attached.terminal.controller_epoch,
        streamEpoch: attached.stream_epoch,
        cursor: 0,
        sequence: 1,
        notice: null,
        screen: new Vt100Screen(termCols, termRows),
        serverCols: termCols,
        serverRows: termRows,
        pendingResize: null,
        controlChain: Promise.resolve(),
      };
      this.#terminals.push(binding);
      this.#activeTerminalKey = binding.key;
      this.#syncTerminalState(true);
      this.#observeTerminal(binding);
      if (this.#terminalCatalogSessionId !== activeSessionId) {
        void this.refreshTerminalCatalog(activeSessionId);
      }
      return true;
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastError: sessionErrorMessage(err),
      }));
      return false;
    }
  }

  selectTerminalTab(key: string): void {
    const found = this.#terminals.find(tab => tab.key === key);
    if (!found || this.#activeTerminalKey === key) return;
    this.#activeTerminalKey = key;
    this.#syncTerminalState(true);
    this.#notifyTerminalPaint();
  }

  async renameTerminalTab(key: string, title: string): Promise<boolean> {
    const tab = this.#terminals.find(item => item.key === key);
    const trimmed = title.trim();
    if (!tab || !trimmed || trimmed.length > 120) return false;
    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/terminal/4/mutation`, {
        target: tab.sessionId,
        input: { type: "rename", key, title: trimmed },
      });
      tab.title = trimmed;
      this.#syncTerminalState();
      return true;
    } catch (err) {
      this.store.setState(s => ({ ...s, lastError: sessionErrorMessage(err) }));
      return false;
    }
  }

  #enqueueTerminalControl<T>(binding: ActiveTerminalBinding, task: () => Promise<T>): Promise<T> {
    const run = binding.controlChain.then(task, task);
    binding.controlChain = run.then(() => undefined, () => undefined);
    return run;
  }

  async takeoverTerminal(key?: string): Promise<boolean> {
    const tab = this.#activeTerminal(key);
    if (!tab) return false;
    return this.#enqueueTerminalControl(tab, async () => {
      if (!this.#terminals.includes(tab)) return false;
      try {
        const { body } = await this.mux.call<{
          body: {
            type: "terminal";
            value: {
              id: string;
              controller?: string | null;
              controller_epoch: number;
              phase?: { state?: "running" | "exited" | "failed" };
              sandbox?: SandboxMode;
            };
          };
        }>(`/api/v2/${SESSION_API}/session/terminal/4/mutation`, {
          target: tab.sessionId,
          input: {
            type: "operate",
            operation: {
              type: "takeover",
              terminal: tab.terminalId,
              attachment: tab.attachmentId,
            },
          },
        });
        const updated = body?.value;
        if (body?.type !== "terminal" || !updated || updated.id !== tab.terminalId) {
          throw new Error("Invalid terminal takeover reply");
        }
        tab.epoch = updated.controller_epoch;
        tab.sequence = 1;
        tab.hasControl = updated.controller === tab.attachmentId;
        tab.notice = null;
        if (updated.phase?.state) tab.phase = updated.phase.state;
        if (updated.sandbox) tab.sandbox = updated.sandbox;
        this.#syncTerminalState();
        return tab.hasControl;
      } catch (err) {
        this.store.setState(s => ({ ...s, lastError: sessionErrorMessage(err) }));
        return false;
      }
    });
  }

  async resizeTerminal(cols: number, rows: number, key?: string): Promise<void> {
    const tab = this.#activeTerminal(key);
    if (!tab || !tab.hasControl) return;
    if (cols < 1 || cols > 500 || rows < 1 || rows > 200) return;
    if (tab.pendingResize === null && cols === tab.serverCols && rows === tab.serverRows) {
      if (tab.screen.cols !== cols || tab.screen.rows !== rows) {
        tab.screen.resize(cols, rows);
      }
      return;
    }
    tab.screen.resize(cols, rows);
    tab.pendingResize = { cols, rows };
    await this.#enqueueTerminalControl(tab, async () => {
      const next = tab.pendingResize;
      tab.pendingResize = null;
      if (!next || !this.#terminals.includes(tab) || !tab.hasControl) return;
      if (next.cols === tab.serverCols && next.rows === tab.serverRows) return;
      try {
        const { body } = await this.mux.call<{
          body: { type: "terminal"; value: { size?: { columns: number; rows: number } } };
        }>(`/api/v2/${SESSION_API}/session/terminal/4/mutation`, {
          target: tab.sessionId,
          input: {
            type: "operate",
            operation: {
              type: "resize",
              terminal: tab.terminalId,
              attachment: tab.attachmentId,
              epoch: tab.epoch,
              size: { columns: next.cols, rows: next.rows },
            },
          },
        });
        if (body?.type === "terminal" && body.value?.size) {
          tab.serverCols = body.value.size.columns;
          tab.serverRows = body.value.size.rows;
          if (tab.pendingResize === null) {
            tab.screen.resize(tab.serverCols, tab.serverRows);
          }
        } else {
          tab.serverCols = next.cols;
          tab.serverRows = next.rows;
        }
        this.#syncTerminalState();
      } catch (err) {
        if (err instanceof MuxCallError && err.kind === "domain") {
          const detail = err.detail as { code?: string; error?: { type?: string } } | null;
          if (detail?.code === "terminal" && detail.error?.type === "stale_controller") {
            tab.hasControl = false;
            this.#syncTerminalState();
            return;
          }
        }
      }
    });
  }

  #observeTerminal(binding: ActiveTerminalBinding): void {
    const target = binding.sessionId;
    type Page = {
      target: typeof target;
      body: {
        terminal: {
          id: string;
          controller?: string | null;
          controller_epoch?: number;
          phase?: { state?: "running" | "exited" | "failed" };
          sandbox?: SandboxMode;
          size?: { rows: number; columns: number };
        };
        attachment: string;
        cursor: number;
        next_cursor: number;
        stream_epoch: number;
        reset: boolean;
      };
    };
    const isSyncEnv = typeof requestAnimationFrame !== "function";
    binding.stopObserving = this.mux.subscribe<Page>(
      `/api/v2/${SESSION_API}/session/terminal-output/4/stream`,
      {
        target,
        input: {
          type: "operate",
          operation: {
            type: "read",
            terminal: binding.terminalId,
            attachment: binding.attachmentId,
            stream_epoch: binding.streamEpoch,
            cursor: binding.cursor,
            wait_for_output: true,
          },
        },
      },
      {
        onItem: (page, _json, bytes) => {
          if (!this.#terminals.includes(binding)) return;
          const output = page.body;
          if (page.target !== binding.sessionId ||
              output.terminal.id !== binding.terminalId || output.attachment !== binding.attachmentId ||
              !Number.isSafeInteger(output.next_cursor) || !Number.isSafeInteger(output.stream_epoch) ||
              (output.reset ? output.stream_epoch <= binding.streamEpoch || output.cursor !== 0 :
                output.stream_epoch !== binding.streamEpoch || output.cursor !== binding.cursor) ||
              output.next_cursor - output.cursor !== bytes.length) {
            throw new Error("Invalid terminal output coordinates");
          }
          if (output.reset) binding.screen.reset();
          if (output.terminal.size) {
            binding.serverCols = output.terminal.size.columns;
            binding.serverRows = output.terminal.size.rows;
            if (binding.pendingResize === null) {
              binding.screen.resize(binding.serverCols, binding.serverRows);
            }
          }
          if (bytes.length > 0) {
            binding.screen.writeBytes(bytes);
          }
          binding.cursor = output.next_cursor;
          binding.streamEpoch = output.stream_epoch;

          let metaChanged = false;
          if (output.terminal.controller !== undefined) {
            const nextControl = output.terminal.controller === binding.attachmentId;
            if (nextControl !== binding.hasControl) {
              binding.hasControl = nextControl;
              metaChanged = true;
            }
          }
          if (output.terminal.phase?.state && output.terminal.phase.state !== binding.phase) {
            binding.phase = output.terminal.phase.state;
            metaChanged = true;
          }
          if (output.terminal.sandbox && output.terminal.sandbox !== binding.sandbox) {
            binding.sandbox = output.terminal.sandbox;
            metaChanged = true;
          }

          if (binding.key === this.#activeTerminalKey) {
            this.#notifyTerminalPaint();
          }
          if (metaChanged || (isSyncEnv && binding.key === this.#activeTerminalKey && (bytes.length > 0 || output.reset))) {
            this.#syncTerminalState(isSyncEnv);
          }
        },
        onError: error => {
          if (this.#terminals.includes(binding)) {
            this.store.setState(s => ({ ...s, lastError: sessionErrorMessage(error) }));
          }
        },
      },
    );
  }

  async sendTerminalBytes(rawBytes: Uint8Array, key?: string): Promise<boolean> {
    if (rawBytes.length === 0) return true;
    let binding = this.#activeTerminal(key);
    if (!binding) {
      const opened = await this.openTerminal();
      if (!opened) return false;
      binding = this.#activeTerminal(key);
    }
    if (!binding || !binding.hasControl) return false;
    const activeBinding = binding;

    return this.#enqueueTerminalControl(activeBinding, async () => {
      if (!this.#terminals.includes(activeBinding) || !activeBinding.hasControl) return false;
      const target = activeBinding.sessionId;
      const maxChunk = 64 * 1024;
      let offset = 0;
      let capacityRetried = false;

      while (offset < rawBytes.length) {
        const slice = rawBytes.subarray(offset, Math.min(rawBytes.length, offset + maxChunk));
        const seq = activeBinding.sequence;
        activeBinding.sequence = seq + 1;
        const bytes = Array.from(slice);
        try {
          const res = await this.mux.call<{
            body?: {
              type?: "input";
              value?: {
                epoch?: number;
                sequence?: number;
                result?:
                  | { state: "accepted"; bytes: number }
                  | { state: "pending" }
                  | { state: "unknown" };
              };
            };
          }>(`/api/v2/${SESSION_API}/session/terminal-input/1/mutation`, {
            target,
            input: {
              type: "operate",
              operation: {
                type: "input",
                terminal: activeBinding.terminalId,
                attachment: activeBinding.attachmentId,
                epoch: activeBinding.epoch,
                sequence: seq,
                bytes,
              },
            },
          });
          const receipt = res?.body?.type === "input" ? res.body.value : undefined;
          const outcome = receipt?.result;
          if (!outcome) {
            // Mock transports returning `{}` assume full acceptance.
            offset += slice.length;
            capacityRetried = false;
            continue;
          }
          if (outcome.state === "accepted") {
            const accepted = Math.max(0, Math.min(slice.length, outcome.bytes));
            if (accepted === 0) {
              activeBinding.notice = t("terminal.inputUnknown");
              this.#syncTerminalState();
              return false;
            }
            offset += accepted;
            capacityRetried = false;
            continue;
          }
          // Unknown or pending: never blindly replay an unconfirmed sequence.
          activeBinding.notice = t("terminal.inputUnknown");
          this.#syncTerminalState();
          return false;
        } catch (err) {
          if (err instanceof MuxCallError) {
            const detail = err.detail as { code?: string; error?: { type?: string } } | null;
            if (detail?.code === "terminal" && detail.error?.type === "capacity" && !capacityRetried) {
              capacityRetried = true;
              activeBinding.sequence = seq;
              await new Promise(resolve => setTimeout(resolve, 15));
              continue;
            }
            if (detail?.code === "terminal" && detail.error?.type === "stale_controller") {
              activeBinding.hasControl = false;
              this.#syncTerminalState();
              return false;
            }
            if (
              err.kind === "outcome_unknown" ||
              (detail?.code === "terminal" && detail.error?.type === "outcome_unknown")
            ) {
              activeBinding.notice = t("terminal.inputUnknown");
              this.#syncTerminalState();
              return false;
            }
          }
          this.store.setState(s => ({ ...s, lastError: sessionErrorMessage(err) }));
          return false;
        }
      }
      return true;
    });
  }

  async sendTerminalCommand(commandLine: string): Promise<void> {
    const encoded = utf8Encoder.encode(commandLine.replace(/\r?\n$|\r$/, "") + "\r");
    await this.sendTerminalBytes(encoded);
  }

  async closeTerminalTab(key: string): Promise<void> {
    const idx = this.#terminals.findIndex(tab => tab.key === key);
    if (idx < 0) return;
    const [binding] = this.#terminals.splice(idx, 1);
    binding!.stopObserving?.();
    if (this.#activeTerminalKey === key) {
      this.#activeTerminalKey = this.#terminals[Math.min(idx, this.#terminals.length - 1)]?.key ?? null;
    }
    this.#syncTerminalState(true);
    this.#notifyTerminalPaint();
    await this.#closeTerminalKey(binding!.sessionId, binding!.key);
  }

  async closeTerminal(): Promise<void> {
    const active = this.#activeTerminal();
    if (!active) {
      this.#syncTerminalState(true);
      return;
    }
    await this.closeTerminalTab(active.key);
  }

  async #closeTerminalKey(target: string, key: string): Promise<void> {
    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/terminal/4/mutation`, {
        target, input: { type: "close_key", key },
      });
    } catch {
      // Best-effort close on session/dock teardown.
    }
  }

  #observeControlRevision(control_seq: number) {
    if (this.#commandRevision?.kind !== "durable" || this.#commandRevision.control_seq < control_seq) {
      this.#commandRevision = {kind:"durable", control_seq};
    }
  }

  async refreshSessionModelAndRevision(
    sessionId: string,
    expectedSeq = this.#selectionSeq,
  ): Promise<boolean> {
    const catalog = this.setup.store.getSnapshot().configuredModels;
    const edit = this.#modelEdit;
    const target = sessionId;
    try {
      const { body } = await this.mux.call<{ body: {
        revision: CommandRevisionWire;
        current_model: {
          selection: ModelSelectionWire;
          availability:
            | { status: "available"; description: LanguageModelDescriptionWire }
            | { status: "unavailable"; reason: string };
        };
      } }>(`/api/v2/${SESSION_API}/session/model-selection/1/read`, { target, input: null });
      if (expectedSeq !== this.#selectionSeq || edit !== this.#modelEdit) return false;
      const { selection, availability } = body.current_model;
      if (this.setup.store.getSnapshot().configuredModels === catalog && availability.status === "available") {
        this.setup.rememberDescription(availability.description);
      }
      const revision = body.revision;
      if (revision.kind === "durable") this.#observeControlRevision(revision.control_seq);
      else if (!this.#commandRevision || (this.#commandRevision.kind === "draft" && this.#commandRevision.revision < revision.revision)) {
        this.#commandRevision = revision;
      }
      this.store.setState(s => ({
        ...s,
        sessionModelSelection: selection,
        sessionModelUnavailableReason: availability.status === "unavailable" ? availability.reason : null,
      }));
      return true;
    } catch {
      return false;
    }
  }

  setTurnModelOverride(override: ModelSelectionWire | null): void {
    this.store.setState(s => ({ ...s, turnModelOverride: override }));
  }

  async selectSessionModel(selection: ModelSelectionWire): Promise<boolean> {
    const snap = this.store.getSnapshot();
    const { activeSessionId } = snap;
    const scope = this.#selectionSeq;
    const edit = ++this.#modelEdit;
    const current = () => scope === this.#selectionSeq && edit === this.#modelEdit;
    if (!activeSessionId) {
      const ok = await this.setup.setDefaultConversationModel(
        selection.model,
        selection.reasoning_effort,
      );
      if (!ok && current() && this.setup.store.getSnapshot().lastDiagnostic) {
        this.store.setState(s => ({
          ...s,
          lastError: this.setup.store.getSnapshot().lastDiagnostic,
        }));
      }
      return ok;
    }

    const target = activeSessionId;
    let request = this.#modelRequests.get(activeSessionId);
    if (
      !request ||
      request.selection.model.deployment !== selection.model.deployment ||
      request.selection.model.model !== selection.model.model ||
      request.selection.reasoning_effort !== selection.reasoning_effort
    ) {
      let expected = this.#commandRevision;
      if (!expected) {
        await this.refreshSessionModelAndRevision(activeSessionId, scope);
        if (!current()) return false;
        expected = this.#commandRevision;
      }
      if (!expected) {
        this.store.setState(s => ({ ...s, lastError: "Session command revision is unavailable; refresh Session before selecting model." }));
        return false;
      }
      request = { request_id: `model_sel_${randomHex(16)}`, expected_revision: expected, selection };
      this.#modelRequests.set(activeSessionId, request);
    }

    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/select-model/1/mutation`, {
        target, input: request,
      });
    } catch (err) {
      let confirmed = false;
      if (uncertainCommandOutcome(err)) {
        try {
          const status = await this.mux.call<{body: {request_id: string; command: string} | null}>(
            `/api/v2/${SESSION_API}/session/command-status/1/read`,
            { target, input: request.request_id },
          );
          confirmed = status.body?.request_id === request.request_id && status.body.command === "rsi.model-selection.command";
        } catch { /* The original request remains available for an explicit retry. */ }
      } else {
        if (this.#modelRequests.get(activeSessionId) === request) this.#modelRequests.delete(activeSessionId);
        if (current() && err instanceof MuxCallError && err.kind === "domain") {
          await this.refreshSessionModelAndRevision(activeSessionId, scope);
        }
      }
      if (!confirmed) {
        if (current()) this.store.setState(s => ({ ...s, lastError: err instanceof Error ? err.message : String(err) }));
        return false;
      }
    }
    if (this.#modelRequests.get(activeSessionId) === request) this.#modelRequests.delete(activeSessionId);
    if (current()) {
      if (snap.turnModelOverride && this.store.getSnapshot().turnModelOverride === snap.turnModelOverride) {
        this.setTurnModelOverride(null);
      }
      const refreshed = await this.refreshSessionModelAndRevision(activeSessionId, scope);
      if (!refreshed && current()) {
        this.store.setState(s => ({ ...s, sessionModelSelection: selection, sessionModelUnavailableReason: null }));
      }
    }
    return true;
  }

  async exportActiveSession(
    format: "markdown" | "json" = "markdown",
    options?: {
      openWritable?: (suggestedName: string) => Promise<BrowserExportWritable | null>;
      triggerDownload?: (blob: Blob, filename: string) => void;
    },
  ): Promise<ExportResult | null> {
    const { activeSessionId } = this.store.getSnapshot();
    if (!activeSessionId) return null;
    const bridge = this.#bridge;
    let acquiredToken: string | null = null;
    let writable: BrowserExportWritable | null = null;

    try {
      if (options?.openWritable && !bridge?.isDesktop) {
        writable = await options.openWritable(`${activeSessionId}.${format === "json" ? "json" : "md"}`);
        if (!writable) return null;
      }
      if (!this.mux.connected) await this.mux.connect();
      const target = activeSessionId;
      function checkSource(event: Record<string, unknown>) {
        if (event.session_id !== activeSessionId) {
          throw new Error("Export source does not match request");
        }
      }

      if (bridge?.isDesktop) {
        return await new Promise<ExportResult>((resolve, reject) => {
          this.mux.subscribe<Record<string, unknown>>(
            `/api/v2/${SESSION_API}/session/export/2/stream`,
            { target, input: { format, include: ["header", "messages"] } },
            {
              onItem: async frame => {
                const ev = (frame?.body ?? frame) as Record<string, unknown>;
                if (acquiredToken === null) {
                  if (ev.type !== "start") throw new Error("Export stream did not begin with start metadata");
                  checkSource(ev);
                  const opened = await bridge.exportOpen(ev);
                  acquiredToken = opened.token;
                  this.#activeDesktopExportToken = acquiredToken;
                  return;
                }
                await bridge.exportWrite(acquiredToken, ev);
              },
              onError: reject,
              onEnd: async () => {
                if (!acquiredToken) {
                  throw new Error("Incomplete Desktop export stream framing");
                }
                const finishToken = acquiredToken;
                acquiredToken = null;
                if (this.#activeDesktopExportToken === finishToken) {
                  this.#activeDesktopExportToken = null;
                }
                const finished = await bridge.exportFinish(finishToken);
                resolve({
                  format,
                  filename: finished.filename,
                  bytes: finished.bytes,
                });
              },
            },
          );
        });
      }

      const chunks: Uint8Array[] = [];
      let sawStart = false;
      let sawComplete = false;
      let filename = "";
      let totalBytesBig = 0n;

      await new Promise<void>((resolve, reject) => {
        this.mux.subscribe<Record<string, unknown>>(
          `/api/v2/${SESSION_API}/session/export/2/stream`,
          { target, input: { format, include: ["header", "messages"] } },
          {
            onItem: frame => {
              const ev = (frame?.body ?? frame) as Record<string, unknown>;
              if (sawComplete) {
                throw new Error("Export item follows completion");
              }
              if (ev.type === "start") {
                if (sawStart) {
                  throw new Error("Unexpected export start event");
                }
                checkSource(ev);
                if (typeof ev.filename !== "string" || !isSafeExportFilename(ev.filename)) {
                  throw new Error("Invalid export filename");
                }
                filename = ev.filename;
                sawStart = true;
                return;
              }
              if (!sawStart) {
                throw new Error("Malformed export event sequence");
              }
              if (ev.type === "chunk") {
                if (typeof ev.text !== "string" || ev.text.length === 0) {
                  throw new Error("Malformed export chunk text");
                }
                if (ev.offset !== String(totalBytesBig)) {
                  throw new Error("Invalid export chunk offset");
                }
                const chunkBytes = utf8Encoder.encode(ev.text);
                const nextBytesBig = totalBytesBig + BigInt(chunkBytes.byteLength);
                if (!writable && nextBytesBig > MAXIMUM_BROWSER_EXPORT_BYTES) {
                  throw new Error(
                    "Browser export exceeds 32 MiB memory limit; use Desktop or CLI for larger exports",
                  );
                }
                totalBytesBig = nextBytesBig;
                if (writable) return writable.write(chunkBytes);
                chunks.push(chunkBytes);
                return;
              }
              if (ev.type === "complete") {
                if (ev.bytes !== String(totalBytesBig)) {
                  throw new Error("Export completion length mismatch");
                }
                sawComplete = true;
                return;
              }
              throw new Error(`Unknown export event type: ${String(ev.type)}`);
            },
            onError: reject,
            onEnd: async () => {
              if (!sawStart || !sawComplete) {
                throw new Error("Incomplete export stream framing");
              }
              if (writable) {
                await writable.close();
              } else {
                const mime =
                  format === "json"
                    ? "application/json;charset=utf-8"
                    : "text/markdown;charset=utf-8";
                const blob = new Blob(chunks as BlobPart[], { type: mime });
                chunks.length = 0;
                if (options?.triggerDownload) {
                  options.triggerDownload(blob, filename);
                } else {
                  const url = URL.createObjectURL(blob);
                  const anchor = document.createElement("a");
                  anchor.href = url;
                  anchor.download = filename;
                  anchor.click();
                  setTimeout(() => {
                    URL.revokeObjectURL(url);
                  }, 1_000);
                }
              }
              resolve();
            },
          },
        );
      });

      return {
        format,
        filename,
        bytes: Number(totalBytesBig),
      };
    } catch (err) {
      if (acquiredToken && bridge) {
        if (this.#activeDesktopExportToken === acquiredToken) this.#activeDesktopExportToken = null;
        await bridge.exportCancel(acquiredToken);
      }
      if (writable) await writable.abort(err).catch(() => {});
      const message = err instanceof Error ? err.message : String(err);
      if (!bridge?.isDesktop || acquiredToken || message !== "Export cancelled") {
        this.store.setState(s => ({...s, lastError:message}));
      }
      return null;
    }
  }

  async createWorkspaceEntry(
    path: string,
    kind: "file" | "directory",
    options?: { contentBytes?: Uint8Array; createParents?: boolean; sessionId?: string },
  ): Promise<WorkspaceFileMutationReceipt | null> {
    const target = options?.sessionId ?? this.store.getSnapshot().activeSessionId;
    if (!target) return null;
    try {
      const { body } = await this.mux.call<{ body: WorkspaceFileMutationReceipt }>(
        `/api/v2/${FILES_API}/files/create/1/mutation`,
        {
          target,
          input: {
            path,
            kind,
            create_parents: Boolean(options?.createParents),
            content_base64:
              kind === "file" && options?.contentBytes
                ? encodeBytesBase64(options.contentBytes)
                : null,
          },
        },
      );
      return body ?? null;
    } catch (err) {
      this.store.setState(s => ({ ...s, lastError: sessionErrorMessage(err) }));
      return null;
    }
  }

  async writeWorkspaceFile(
    path: string,
    contentBytes: Uint8Array,
    options?: { expectedVersion?: string; createParents?: boolean; sessionId?: string },
  ): Promise<WorkspaceFileMutationReceipt | null> {
    const target = options?.sessionId ?? this.store.getSnapshot().activeSessionId;
    if (!target) return null;
    try {
      const { body } = await this.mux.call<{ body: WorkspaceFileMutationReceipt }>(
        `/api/v2/${FILES_API}/files/write/1/mutation`,
        {
          target,
          input: {
            path,
            content_base64: encodeBytesBase64(contentBytes),
            create_parents: Boolean(options?.createParents),
            expected_version: options?.expectedVersion ?? null,
          },
        },
      );
      return body ?? null;
    } catch (err) {
      this.store.setState(s => ({ ...s, lastError: sessionErrorMessage(err) }));
      return null;
    }
  }

  async renameWorkspaceEntry(
    from: string,
    to: string,
    options?: { replace?: boolean; sessionId?: string },
  ): Promise<{ from: string; to: string; kind: "file" | "directory"; version: string | null } | null> {
    const target = options?.sessionId ?? this.store.getSnapshot().activeSessionId;
    if (!target) return null;
    try {
      const { body } = await this.mux.call<{
        body: { from: string; to: string; kind: "file" | "directory"; version: string | null };
      }>(`/api/v2/${FILES_API}/files/rename/1/mutation`, {
        target,
        input: {
          from,
          to,
          replace: Boolean(options?.replace),
        },
      });
      return body ?? null;
    } catch (err) {
      this.store.setState(s => ({ ...s, lastError: sessionErrorMessage(err) }));
      return null;
    }
  }

  async deleteWorkspaceEntry(
    path: string,
    options?: { recursive?: boolean; sessionId?: string },
  ): Promise<WorkspaceDeleteResult> {
    const target = options?.sessionId ?? this.store.getSnapshot().activeSessionId;
    if (!target) return { ok: false };
    try {
      // Single-shot mutation: never auto-replay a delete when a transport receipt is lost.
      await this.mux.call(`/api/v2/${FILES_API}/files/delete/1/mutation`, {
        target,
        input: {
          path,
          recursive: Boolean(options?.recursive),
        },
      });
      return { ok: true };
    } catch (err) {
      const detail =
        err instanceof MuxCallError && err.detail && typeof err.detail === "object"
          ? (err.detail as { code?: string })
          : null;
      const outcomeUnknown =
        (err instanceof MuxCallError && err.kind === "outcome_unknown") ||
        detail?.code === "outcome_unknown";
      this.store.setState(s => ({ ...s, lastError: sessionErrorMessage(err) }));
      return {
        ok: false,
        ...(outcomeUnknown ? { outcomeUnknown: true } : {}),
        ...(detail?.code ? { errorCode: detail.code } : {}),
      };
    }
  }

  watchWorkspaceFiles(
    path: string,
    handlers: {
      onReady?: (version: string | null) => void;
      onChanges: (events: WorkspaceFileWatchEvent[], rescanRequired: boolean) => void;
      onError?: (error: unknown) => void;
      sessionId?: string;
    },
  ): () => void {
    const target = handlers.sessionId ?? this.store.getSnapshot().activeSessionId;
    if (!target) return () => {};
    return this.mux.subscribe<
      | { type: "ready"; path: string; version: string | null }
      | { type: "changes"; events: WorkspaceFileWatchEvent[]; rescan_required: boolean }
    >(
      `/api/v2/${FILES_API}/files/watch/1/stream`,
      { target, input: { path } },
      {
        onItem: frame => {
          if (frame.type === "ready") {
            handlers.onReady?.(frame.version ?? null);
          } else if (frame.type === "changes") {
            handlers.onChanges(frame.events ?? [], Boolean(frame.rescan_required));
          }
        },
        onError: error => {
          handlers.onError?.(error);
        },
      },
    );
  }

  #disposeSessionStreams(): void {
    this.#toolIntentsByEffect.clear();
    this.#attachAbort?.abort();
    this.#attachAbort = undefined;
    this.#pendingStreamAttach?.cancel();
    this.#pendingStreamAttach = undefined;
    this.#commandRevision = null;
    this.#reviewRead?.abort();
    this.#stopInteractions?.();
    this.#stopModel?.();
    this.#cancelLiveFrame?.();
    this.#stopObservation?.();
    this.#stopSurfaces?.();
    this.#stopInteractions = this.#stopModel = this.#cancelLiveFrame = this.#stopObservation = this.#stopSurfaces = undefined;
  }

  dispose(): void {
    this.preferences.disconnect();
    this.#clearTerminals();
    this.#terminalScreenListeners.clear();
    const token = this.#activeDesktopExportToken;
    this.#activeDesktopExportToken = null;
    if (token && this.#bridge) {
      void this.#bridge.exportCancel(token);
    }
    this.#unsubBridgeClose?.();
    this.#unsubBridgeClose = null;
    for (const entry of this.#attachmentPreviews.values()) {
      try {
        URL.revokeObjectURL(entry.url);
      } catch {
        // Ignore non-browser environments.
      }
    }
    this.#attachmentPreviews.clear();
    this.#stopWorkspacePlugins();
    this.#clearPrefetchedHistory();
    this.#disposeSessionStreams();
    this.mux.close();
  }
}
