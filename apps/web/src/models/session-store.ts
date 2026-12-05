import type { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import {
  MuxCallError,
  MuxClient,
  StreamingSha256,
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
  ModelPrefixDecoder,
  type ModelLivePage,
} from "./model-live.ts";
import { StreamingDiffParser, type ParsedDiffHunk } from "./review-diff.ts";
import {
  SetupController,
  type AgentPresetRow,
  type LanguageModelDescriptionWire,
  type ModelSelectionWire,
} from "./setup-store.ts";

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
  headerKey?: string;
  title: string | null;
  draftKind?: DraftKind;
  cwd: string;
  workspaceCoordinates?: WorkspaceCoordinates;
  workspaceId?: string;
  attention: boolean;
  pinned?: boolean;
  archived?: boolean;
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

export interface ConversationEntry {
  id: string;
  role: "user" | "assistant" | "tool" | "system";
  turnId?: string;
  effectId?: string;
  factSeq?: number;
  previewOnly?: boolean;
  feedbackVersion?: number;
  text: string;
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
type ReviewAction = {kind: "open"; path?: string} | {kind: "select"; path: string} |
  {kind: "page"; direction: "next" | "previous"};
interface ReviewPage {
  scope: ReviewScope;
  id: string;
  offset: number;
  previous: number[];
  next: number | null;
}

export interface ReviewChangedFile {
  path: string;
  previous_path?: string | null;
  added: number;
  removed: number;
}

export const MAXIMUM_BROWSER_EXPORT_BYTES = 32 * 1024 * 1024;

export interface ExportResultSnapshot {
  format: "markdown" | "json";
  filename: string;
  bytes: number;
  sha256: string;
}

export type CommandRevisionWire =
  | { kind: "draft"; revision: number }
  | { kind: "durable"; control_seq: number };

export interface BrowserExportWritable {
  write(data: Uint8Array): Promise<void>;
  close(): Promise<void>;
  abort(reason?: unknown): Promise<void>;
}

export type SandboxMode = "" | "read-only" | "workspace-write" | "danger-full-access";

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
  activeHeaderKey: string | null;
  activeSessionRunning: boolean;
  viewMode: "chat" | "trajectory";
  sandboxMode: SandboxMode;
  sessionModelSelection: ModelSelectionWire | null;
  sessionModelUnavailableReason: string | null;
  sessionCommandRevision: CommandRevisionWire | null;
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
  reviewFiles: ReviewChangedFile[];
  reviewFile: string | null;
  reviewHunks: ParsedDiffHunk[];
  terminalOpen: boolean;
  terminalOutput: string;
  lastExport: ExportResultSnapshot | null;
  lastError: string | null;
}

export const SESSION_API = "rsi-session-api/48";
export const SESSION_SURFACES_API = "rsi-session-surfaces-api/1";
export const WORKSPACE_PLUGINS_API = "rsi-workspace-plugins-api/1";
export const FILES_API = "rsi-session-files/8";
const WORKSPACE_API = "rsi-workspace-api/6";
const WORKSPACE_DEFAULT_API = "rsi-workspace-default-api/3";
export const DIRECTORY_PICKER_API = "/api/v2/rsi-directory-picker-api/5/directory-picker";
const REVIEW_API = "rsi-workspace-review-api/7";

const utf8Encoder = new TextEncoder();

export function computeWorkspaceKey({location, path}: WorkspaceCoordinates): Promise<string> {
  return sha256Hex(utf8Encoder.encode(location.kind === "ssh" ? `ssh\0${location.target}\0${path}` : path));
}

function decodeSettledAttempt(attempt: unknown): { text: string; reasoning: string } {
  const chunks = (attempt as { chunks?: unknown })?.chunks;
  if (!Array.isArray(chunks) || chunks.length === 0) {
    return { text: "", reasoning: "" };
  }
  const decoder = new ModelPrefixDecoder();
  try {
    for (let i = 0; i < chunks.length; i += 1) {
      const chunkStr = chunks[i];
      if (typeof chunkStr === "string") {
        decoder.appendChunk(chunkStr);
      }
    }
    const blocks = decoder.blocks();
    const text = blocks
      .filter(b => b.kind === "text")
      .map(b => b.text)
      .join("");
    const reasoning = blocks
      .filter(b => b.kind === "reasoning")
      .map(b => b.text)
      .join("");
    return { text, reasoning };
  } catch {
    return { text: "", reasoning: "" };
  }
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

function projectConversationFact(
  factWrapper: Record<string, unknown>,
  reconciler: LiveTurnReconciler | null,
  durableHorizon: number,
  toolIntentsByEffect?: Map<string, { name: string; arguments: unknown }>,
): { sawTurnAccepted: boolean; sawTurnTerminal: boolean; kind: string; turnId?: string; messageId?: string; entry?: ConversationEntry } {
  const seq = Number(factWrapper.seq ?? 0);
  const factBody = (factWrapper.body ?? factWrapper) as Record<string, unknown>;
  const kind = String(factBody.type ?? "");
  const turnId = typeof factBody.turn_id === "string" ? factBody.turn_id : undefined;

  let entry: ConversationEntry | undefined;
  let messageId: string | undefined;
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
      for (const block of factBody.content as Array<Record<string, unknown>>) {
        const blockType = block?.type ?? block?.kind;
        if (blockType === "text" && typeof block.text === "string") {
          textParts.push(block.text);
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
        };
      }
    }
  } else if (kind === "model_attempt_settled") {
    const effectId = String(factBody.effect_id ?? `eff-${seq}`);
    const tId = String(factBody.turn_id ?? "");
    const decoded =
      typeof factBody.summary_text === "string"
        ? { text: factBody.summary_text, reasoning: "" }
        : decodeSettledAttempt(factBody.attempt);
    reconciler?.markDurableSettled(effectId, Math.max(durableHorizon, seq));
    if (decoded.text || decoded.reasoning) {
      entry = {
        id: `assistant-${effectId}`,
        role: "assistant",
        turnId: tId,
        effectId,
        factSeq: seq,
        text: decoded.text,
        reasoning: decoded.reasoning || undefined,
      };
    }
  } else if (kind === "tool_intent" && toolIntentsByEffect && typeof factBody.effect_id === "string") {
    toolIntentsByEffect.set(factBody.effect_id, {
      name: String(factBody.name ?? "tool"),
      arguments: factBody.arguments,
    });
  } else if (kind === "tool_result") {
    const effectId = typeof factBody.effect_id === "string" ? factBody.effect_id : undefined;
    const intent = effectId ? toolIntentsByEffect?.get(effectId) : undefined;
    const toolName = String(factBody.name ?? intent?.name ?? "tool");
    const rawResult = (factBody.result ?? {}) as Record<string, unknown>;
    const isError = Boolean(rawResult.is_error ?? false);
    const historicalSurface =
      !isError && toolName === "ui_mount"
        ? extractHistoricalSurfaceSummary(intent?.arguments ?? factBody.arguments)
        : undefined;
    entry = {
      id: `tool-${seq}`,
      role: "tool",
      turnId,
      effectId,
      factSeq: seq,
      toolName,
      historicalSurface,
      isError,
      text: "",
      toolResult: rawResult,
    };
  } else if (kind === "turn_terminal") {
    sawTurnTerminal = true;
  }

  return { sawTurnAccepted, sawTurnTerminal, kind, turnId, messageId, entry };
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

function parseExportCounter(raw: unknown): bigint | null {
  if (typeof raw === "number") {
    if (!Number.isSafeInteger(raw) || raw < 0) return null;
    return BigInt(raw);
  }
  if (typeof raw === "string" && /^(?:0|[1-9]\d*)$/.test(raw)) {
    return BigInt(raw);
  }
  return null;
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

function unwrapNullableSessionReply(raw: unknown): Record<string, unknown> | null {
  if (raw === null || raw === undefined || typeof raw !== "object") {
    return null;
  }
  const obj = raw as Record<string, unknown>;
  if ("body" in obj) {
    const body = obj.body;
    return body !== null && typeof body === "object" && Object.keys(body as object).length > 0
      ? (body as Record<string, unknown>)
      : null;
  }
  return Object.keys(obj).length > 0 ? obj : null;
}

interface ActiveTerminalBinding {
  sessionId: string;
  headerKey: string;
  stopObserving?: () => void;
  key: string;
  terminalId: string;
  attachmentId: string;
  epoch: number;
  streamEpoch: number;
  cursor: number;
  sequence: number;
  ansiPending: string;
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
  messageId: string;
  text: string;
  files: PublishedFileRef[];
}

class ComposerDraft {
  text = "";
  preset: Pick<AgentPresetRow, "id" | "name"> | null = null;
  readonly media = createStore<{files: PublishedFileRef[]; uploading: number}>({files: [], uploading: 0});
  submitting = 0;
  creating: Promise<string | null> | null = null;
  retry: UncertainSubmission | null = null;
  error: string | null = null;

  get retained() {
    const { files, uploading } = this.media.getSnapshot();
    return Boolean(this.text || this.preset || files.length || uploading || this.submitting || this.retry || this.error);
  }
}

export class WorkbenchController {
  readonly mux: MuxClient;
  readonly setup: SetupController;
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
    activeHeaderKey: null,
    activeSessionRunning: false,
    viewMode: "chat",
    sandboxMode: "",
    sessionModelSelection: null,
    sessionModelUnavailableReason: null,
    sessionCommandRevision: null,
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
    lastExport: null,
    lastError: null,
  });

  #selectionSeq = 0;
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
  #reconciler = new LiveTurnReconciler();
  #toolIntentsByEffect = new Map<string, { name: string; arguments: unknown }>();
  #stopInteractions?: () => void;
  #stopModel?: () => void;
  #stopObservation?: () => void;
  #stopSurfaces?: () => void;
  #durableTurnRunning = false;
  #lastTerminalTurn?: string;
  #terminal: ActiveTerminalBinding | null = null;
  #composerKey: string | null = null;
  #inactiveComposers = new Map<string, ComposerDraft>();
  #modelEdit = 0;
  readonly #modelRequests = new Map<string, {
    request_id: string;
    expected_revision: CommandRevisionWire;
    selection: ModelSelectionWire;
  }>();
  #bridge: DesktopBridgeClient | null = null;
  #unsubBridgeClose: (() => void) | null = null;
  #activeDesktopExportToken: string | null = null;
  #wasDisconnected = false;

  constructor(mux: MuxClient = new MuxClient()) {
    this.mux = mux;
    this.setup = new SetupController(mux);
    this.mux.onStatusChange(connected => {
      const prevConnected = this.store.getSnapshot().connected;
      this.store.setState(s => ({
        ...s,
        connected,
        liveSurfaces: connected ? s.liveSurfaces : [],
      }));
      if (!connected) {
        this.#wasDisconnected = true;
        this.#stopWorkspacePlugins();
      } else if (!prevConnected) {
        const { activeSessionId, activeHeaderKey } = this.store.getSnapshot();
        this.#watchWorkspacePlugins();
        if (this.#wasDisconnected && activeSessionId) {
          void this.#attachSession(activeSessionId, activeHeaderKey);
          if (this.#terminal?.sessionId === activeSessionId) this.#observeTerminal(this.#terminal);
        }
        this.#wasDisconnected = false;
      }
    });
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
    headerKeyOverride?: string | null,
    expectedSeq = this.#selectionSeq,
  ): Promise<void> {
    const snap = this.store.getSnapshot();
    const sessionId = sessionIdOverride ?? snap.activeSessionId;
    const headerKey = headerKeyOverride ?? snap.activeHeaderKey;
    if (!sessionId || !headerKey) return;
    try {
      const res = await this.mux.call<SessionSurfacesSnapshotWire>(
        `/api/v2/${SESSION_SURFACES_API}/session-surfaces/get/1/read`,
        { session_id: sessionId, header_key: headerKey },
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
    const { activeSessionId, activeHeaderKey, activeWorkspaceId } = this.store.getSnapshot();
    if (!activeSessionId || !activeHeaderKey) {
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
        header_key: activeHeaderKey,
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
    const { activeSessionId, activeHeaderKey, activeWorkspaceId } = this.store.getSnapshot();
    if (!activeSessionId || !activeHeaderKey) {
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
          header_key: activeHeaderKey,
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
      void this.selectSession(matching.sessionId, matching.headerKey ?? null);
    } else {
      this.#selectionSeq += 1;
      this.#disposeSessionStreams();
      this.#attachedWorkspace = undefined;
      this.#terminal?.stopObserving?.();
      this.#terminal = null;
      const unassigned = !snap.activeSessionId && !snap.activeWorkspaceId ? snap.draft : undefined;
      const draft = this.#selectComposer(`workspace:${workspaceId ?? ""}`, unassigned);
      this.store.setState(s => ({
        ...s,
        ...workspace,
        activeSessionId: null,
        reviewStatus: "idle", reviewPage: undefined, reviewFile: null, reviewFiles: [], reviewHunks: [],
        activeSummary: undefined,
        terminalOpen: false,
        terminalOutput: "",
        draft,
        lastError: draft.error,
        activeHeaderKey: null,
        activeSessionRunning: false,
        sessionModelSelection: null,
        sessionModelUnavailableReason: null,
        sessionCommandRevision: null,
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

  async refreshRecentSessions(page: "first" | "next" = "first"): Promise<void> {
    const after = page === "next" ? this.store.getSnapshot().recentNext : null;
    if (page === "next" && (!after || this.#recentRead)) return;
    this.#recentRead?.abort();
    const read = new AbortController();
    this.#recentRead = read;
    try {
      const {entries, next, metadata_revision, can_archive} = await readConversations(this.mux, "", after, read.signal);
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
        rows.set(entry.session, {
          sessionId: entry.session,
          title: entry.metadata.title,
          draftKind: entry.blank ? "shared" : undefined,
          cwd: entry.working_directory ?? entry.path,
          workspaceCoordinates: {location:entry.location, path:entry.path},
          workspaceId: entry.workspace ?? undefined,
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
    const row = this.store.getSnapshot().sessions.find(item => item.sessionId === session);
    if (row?.draftKind) throw Error(t("rename.unavailable"));
    if (!reload && row && this.#directoryRevision && !this.#recentRead) return {
      session, revision: this.#directoryRevision, metadata: {title: row.title, pinned: !!row.pinned, archived: false},
    };
    const {entry, revision} = await readNavigationEntry(this.mux, session, signal);
    if (!entry || entry.blank) throw Error(t("rename.unavailable"));
    return {session, revision, metadata:entry.metadata};
  }

  async renameSession(target: RenameTarget, title: string) {
    const revision = await renameConversation(this.mux, target, title);
    const refresh = this.#recentRead || this.store.getSnapshot().recentNext || this.#directoryRevision !== target.revision;
    this.#directoryRevision = refresh ? undefined : revision;
    this.store.setState(s => ({
      ...s, sessions: s.sessions.map(row => row.sessionId === target.session ? {...row, title} : row),
      activeSummary: s.activeSessionId === target.session ? {...s.activeSummary, sessionId: target.session, title} : s.activeSummary,
    }));
    if (refresh) void this.refreshRecentSessions();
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
    let uncertain = false;
    try {
      const activity = await changeArchive(this.mux, session, action);
      if (activity) return activity;
    } catch (error) {
      // The owner can commit the archive before a stop fails. Reconcile an
      // ambiguous write from its exact entry without replaying the mutation.
      if (action !== "stop_and_archive" && !(error instanceof MuxCallError && error.kind === "outcome_unknown")) throw error;
      const current = await readNavigationEntry(this.mux, session).catch(() => null);
      if (current?.entry?.metadata.archived !== (action !== "restore")) throw error;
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
      this.store.setState(s => ({
        ...s,
        sessions: [draftItem, ...s.sessions.filter(i => i.sessionId !== sessionId)],
      }));
      if (preset && opening.draft.preset === preset) opening.draft.preset = null;
      if (selection === this.#selectionSeq) await this.selectSession(sessionId, null, inherit);
      return sessionId;
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastError: sessionErrorMessage(err),
      }));
      return null;
    }
  }

  async forkThroughTurn(turnId: string): Promise<string | null> {
    const { activeSessionId, activeWorkspaceId } = this.store.getSnapshot();
    if (!activeSessionId || !turnId) return null;
    return this.createSession(activeWorkspaceId ?? undefined, {
      source_session_id: activeSessionId,
      point: { kind: "through_turn", turn_id: turnId },
      turns: "all",
    });
  }

  async forkLatestTurn(): Promise<string | null> {
    const {activeSessionId, activeHeaderKey, earlierHistoryBefore} = this.store.getSnapshot();
    const selection = this.#selectionSeq;
    try {
      if (activeSessionId) {
        // A long running turn can fill the entire visible tail.
        let before = typeof earlierHistoryBefore === "number" ? earlierHistoryBefore : null;
        while (!this.#lastTerminalTurn && before !== null) {
          const page = await this.#readHistoryPage(activeSessionId, activeHeaderKey, before);
          if (selection !== this.#selectionSeq) return null;
          for (let i = page.facts.length - 1; !this.#lastTerminalTurn && i >= 0; i--) {
            const record = page.facts[i]!;
            const body = (record.body ?? record) as Record<string, unknown>;
            if (body.type === "turn_terminal" && typeof body.turn_id === "string") this.#lastTerminalTurn = body.turn_id;
          }
          before = page.before;
        }
        if (this.#lastTerminalTurn) return this.forkThroughTurn(this.#lastTerminalTurn);
      }
      throw Error(t("fork.unavailable"));
    } catch (error) {
      if (selection === this.#selectionSeq) this.store.setState(s => ({...s, lastError:sessionErrorMessage(error)}));
      return null;
    }
  }

  async resolveHeaderKey(sessionId: string): Promise<string | null> {
    try {
      const { jsonBytes } = await this.mux.callRaw(
        `/api/v2/${SESSION_API}/session/attach/9/read`,
        { session_id: sessionId },
      );
      return jsonBytes.byteLength ? await sha256Hex(jsonBytes) : null;
    } catch {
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

  selectSession(selection: string | ConversationLabel, headerKey: string | null = null, inherit?: ComposerDraft): Promise<void> {
    const state = this.store.getSnapshot();
    const sessionId = typeof selection === "string" ? selection : selection.sessionId;
    if (!inherit && sessionId === state.activeSessionId && (headerKey === null || headerKey === state.activeHeaderKey)
      && this.mux.connected && this.#stopObservation) {
      if (typeof selection !== "string" && selection !== state.activeSummary) {
        this.store.setState(s => ({...s, activeSummary:selection}));
      }
      return Promise.resolve();
    }
    return this.#attachSession(selection, headerKey, inherit);
  }

  async #attachSession(selection: string | ConversationLabel, headerKey: string | null, inherit?: ComposerDraft): Promise<void> {
    const sessionId = typeof selection === "string" ? selection : selection.sessionId;
    const seq = ++this.#selectionSeq;
    this.#durableTurnRunning = false;
    this.#lastTerminalTurn = undefined;
    this.#disposeSessionStreams();
    const liveDecoder = new ModelLiveDecoder();
    const reconciler = new LiveTurnReconciler();
    const toolIntentsByEffect = new Map<string, { name: string; arguments: unknown }>();
    this.#reconciler = reconciler;
    this.#toolIntentsByEffect = toolIntentsByEffect;

    if (this.#terminal && this.#terminal.sessionId !== sessionId) {
      this.#terminal.stopObserving?.();
      this.#terminal = null;
    }

    if (sessionId !== this.store.getSnapshot().activeSessionId) this.#attachedWorkspace = undefined;
    this.#syncWorkspaceForSession(sessionId);
    const draft = this.#selectComposer(`session:${sessionId}`, inherit);

    this.store.setState(s => ({
      ...s,
      activeSessionId: sessionId,
      reviewStatus: "idle", reviewPage: undefined, reviewFile: null, reviewFiles: [], reviewHunks: [],
      activeSummary: typeof selection === "string"
        ? s.sessions.find(row => row.sessionId === sessionId) ?? (s.activeSessionId === sessionId ? s.activeSummary : undefined)
        : selection,
      draft,
      lastError: draft.error,
      activeSessionRunning: false,
      activeHeaderKey: headerKey,
      sessionModelSelection: null,
      sessionModelUnavailableReason: null,
      sessionCommandRevision: null,
      turnModelOverride: null,
      entries: [],
      inheritedEntries: [], earlierHistoryBefore: null,
      loadingEarlierHistory: false,
      liveEntries: [],
      liveSurfaces: [],
      approvals: [],
      questions: [],
      terminalOpen: Boolean(this.#terminal && this.#terminal.sessionId === sessionId),
      terminalOutput: this.#terminal?.sessionId === sessionId ? s.terminalOutput : "",
    }));

    let page;
    const entries: ConversationEntry[] = [];
    let running = false;
    try {
      page = await this.#readHistoryPage(sessionId, headerKey, null);
      if (seq !== this.#selectionSeq) return;
      for (const fact of page.facts) {
        const sig = projectConversationFact(fact, reconciler, page.durableSeq, toolIntentsByEffect);
        if (sig.entry) entries.push(sig.entry);
        if (sig.sawTurnAccepted) running = true;
        if (sig.sawTurnTerminal) {
          running = false;
          if (sig.turnId) this.#lastTerminalTurn = sig.turnId;
        }
      }
    } catch (err) {
      if (seq === this.#selectionSeq) this.store.setState(s => ({
        ...s, lastError: err instanceof Error ? err.message : String(err),
      }));
      return;
    }
    const { resolvedHeaderKey, durableSeq } = page;
    if (page.coordinates) {
      this.#attachedWorkspace = page.coordinates;
      this.#syncWorkspaceForSession(sessionId);
    }
    this.#durableTurnRunning = running;
    this.store.setState(s => ({
      ...s, activeHeaderKey: resolvedHeaderKey, entries, earlierHistoryBefore: page.before ?? (page.hasInherited ? {interval:0, before:null} : null), activeSessionRunning: running,
    }));

    if (page.hasInherited && page.before === null) void this.loadEarlierHistory();
    void this.refreshSessionModelAndRevision(sessionId, resolvedHeaderKey, seq);

    if (this.mux.connected) {
      const target = { session_id: sessionId, header_key: resolvedHeaderKey };
      let readInteractionLists = false;
      const resumeWithLists = () => {
        if (seq !== this.#selectionSeq || !this.mux.connected) return;
        readInteractionLists = true;
        void this.refreshInteractions(sessionId, resolvedHeaderKey, seq);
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
      this.#stopModel = this.mux.subscribe<{ target: unknown; body: ModelLivePage }>(
        `/api/v2/${SESSION_API}/session/model-observe/3/stream`,
        { target, input: null },
        {
          onItem: (wrapper, _json, bytes) => {
            if (seq !== this.#selectionSeq) return;
            const snapshot = liveDecoder.push(wrapper.body, bytes);
            if (snapshot) {
              reconciler.applyLiveSnapshot(snapshot);
              const liveEntries = this.#liveEntries(reconciler);
              this.store.setState(s => ({
                ...s, liveEntries,
                activeSessionRunning: this.#durableTurnRunning || snapshot.status.state === "streaming" || liveEntries.length > 0,
              }));
            }
          },
          onError: () => {
            if (seq !== this.#selectionSeq) return;
            liveDecoder.resetForReconnect();
          },
        },
      );
      let observedFactSeq = durableSeq;
      this.#stopObservation = this.mux.subscribe<{ target: unknown; body: Record<string, unknown> }>(
        `/api/v2/${SESSION_API}/session/observe/10/stream`,
        { target, input: { control_seq: 0, fact_seq: durableSeq } },
        {
          onItem: wrapper => {
            if (seq !== this.#selectionSeq) return;
            const obs = (wrapper?.body ?? wrapper) as Record<string, unknown>;
            if (obs?.kind === "control" && typeof obs.durable_control_seq === "number") {
              this.store.setState(s => ({
                ...s,
                sessionCommandRevision: {
                  kind: "durable",
                  control_seq: obs.durable_control_seq as number,
                },
              }));
            } else if (obs?.kind === "fact" && obs.fact && typeof obs.fact === "object") {
              const fact = obs.fact as Record<string, unknown>;
              if (typeof fact.seq !== "number" || fact.seq <= observedFactSeq) return;
              observedFactSeq = fact.seq;
              const horizon = Number(obs.durable_fact_seq ?? 0);
              const signals = projectConversationFact(
                fact,
                reconciler,
                horizon,
                toolIntentsByEffect,
              );
              if (readInteractionLists && (signals.kind === "tool_intent" || signals.kind === "tool_started" ||
                  signals.kind === "tool_result" || signals.kind === "tool_rejected" || signals.sawTurnTerminal)) {
                void this.refreshInteractions(sessionId, resolvedHeaderKey, seq);
              }
              const { entry } = signals;
              if (entry || signals.sawTurnTerminal || signals.sawTurnAccepted) {
                if (signals.sawTurnTerminal) {
                  this.#durableTurnRunning = false;
                  if (signals.turnId) this.#lastTerminalTurn = signals.turnId;
                } else if (signals.sawTurnAccepted) {
                  this.#durableTurnRunning = true;
                }
                const liveEntries = this.#liveEntries(reconciler);
                this.store.setState(s => {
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
                    activeSessionRunning: this.#durableTurnRunning || liveEntries.length > 0,
                  };
                });
                if (entry?.historicalSurface || signals.sawTurnTerminal) {
                  this.#ensureSurfacesSubscription(sessionId, resolvedHeaderKey, seq);
                  if (!this.#stopSurfaces) {
                    void this.refreshSessionSurfaces(sessionId, resolvedHeaderKey, seq);
                  }
                }
                if (signals.sawTurnTerminal) {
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
      this.#ensureSurfacesSubscription(sessionId, resolvedHeaderKey, seq);
    } else {
      void this.refreshInteractions(sessionId, resolvedHeaderKey, seq);
      void this.refreshSessionSurfaces(sessionId, resolvedHeaderKey, seq);
    }
  }

  #ensureSurfacesSubscription(
    sessionId: string,
    headerKey: string | null,
    seq: number,
  ): void {
    if (
      seq !== this.#selectionSeq ||
      !headerKey ||
      !this.mux.connected ||
      this.#stopSurfaces
    ) {
      return;
    }
    this.#stopSurfaces = this.mux.subscribe<
      SessionSurfacesSnapshotWire | { body: SessionSurfacesSnapshotWire }
    >(
      `/api/v2/${SESSION_SURFACES_API}/session-surfaces/observe/1/stream`,
      { session_id: sessionId, header_key: headerKey },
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

  async #readHistoryPage(sessionId: string, headerKey: string | null, before: number | null) {
    const target = headerKey ? { session_id: sessionId, header_key: headerKey } : sessionId;
    type Reply = {
      target: { session_id: string; header_key: string }; coordinates?: WorkspaceCoordinates; has_inherited?: boolean;
      body: { facts: Record<string, unknown>[]; durable_seq: number; has_more: boolean };
    };
    const reply = await this.mux.call<Reply>(
      `/api/v2/${SESSION_API}/session/history/9/read`, { target, input: { before, limit: 128, include_inherited: true } },
    );
    if (reply.target?.session_id !== sessionId ||
        (headerKey ? reply.target.header_key !== headerKey : !/^[0-9a-f]{64}$/.test(reply.target.header_key))) {
      throw new Error("Session history target mismatch");
    }
    const { facts, durable_seq, has_more } = reply.body;
    if (!Array.isArray(facts) || !Number.isSafeInteger(durable_seq) || durable_seq < 0 ||
        (has_more && (!Number.isSafeInteger(facts[0]?.seq) || Number(facts[0]!.seq) <= 0 ||
          (before !== null && Number(facts[0]!.seq) >= before)))) {
      throw new Error("Invalid session history page");
    }
    return { resolvedHeaderKey: reply.target.header_key, coordinates: reply.coordinates, facts,
      durableSeq: durable_seq, hasInherited: reply.has_inherited === true, before: has_more ? Number(facts[0]!.seq) : null };
  }

  async loadEarlierHistory(): Promise<void> {
    const { activeSessionId, activeHeaderKey, earlierHistoryBefore, loadingEarlierHistory } = this.store.getSnapshot();
    if (!activeSessionId || !activeHeaderKey || earlierHistoryBefore === null || loadingEarlierHistory) return;
    const selection = this.#selectionSeq;
    this.store.setState(s => ({ ...s, loadingEarlierHistory: true }));
    try {
      if (typeof earlierHistoryBefore === "object") {
        const target = {session_id:activeSessionId, header_key:activeHeaderKey};
        const cursor = earlierHistoryBefore;
        type Page = {source:string | null; messages:InheritedMessage[]; earlier:InheritedCursor | null};
        const reply = await this.mux.call<{target:typeof target; body:Page}>(
          `/api/v2/${SESSION_API}/session/inherited-history/1/read`, {target, input:cursor});
        if (selection !== this.#selectionSeq) return;
        if (reply.target?.session_id !== activeSessionId || reply.target.header_key !== activeHeaderKey) {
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
      const page = await this.#readHistoryPage(activeSessionId, activeHeaderKey, earlierHistoryBefore);
      if (selection !== this.#selectionSeq) return;
      const older: ConversationEntry[] = [];
      const intents = new Map<string, { name: string; arguments: unknown }>();
      let olderTerminal: string | undefined;
      for (const fact of page.facts) {
        const { entry, sawTurnTerminal, turnId } = projectConversationFact(fact, null, page.durableSeq, intents);
        if (entry) older.push(entry);
        if (sawTurnTerminal && turnId) olderTerminal = turnId;
      }
      this.#lastTerminalTurn ??= olderTerminal;
      for (const [id, intent] of intents) this.#toolIntentsByEffect.set(id, intent);
      this.store.setState(s => {
        for (const entry of s.entries) {
          const intent = entry.role === "tool" && entry.effectId ? intents.get(entry.effectId) : undefined;
          if (intent) {
            const toolName = entry.toolName && entry.toolName !== "tool" ? entry.toolName : intent.name;
            const historicalSurface = entry.historicalSurface ?? (
              !entry.isError && toolName === "ui_mount" ? extractHistoricalSurfaceSummary(intent.arguments) : undefined
            );
            older.push({ ...entry, toolName, historicalSurface });
          } else {
            older.push(entry);
          }
        }
        return { ...s, entries: older, earlierHistoryBefore: page.before ?? (page.hasInherited ? {interval:0, before:null} : null), loadingEarlierHistory: false };
      });
    } catch (err) {
      if (selection === this.#selectionSeq) this.store.setState(s => ({
        ...s, loadingEarlierHistory: false, lastError: err instanceof Error ? err.message : String(err),
      }));
    }
  }

  async refreshInteractions(
    sessionId: string,
    headerKey: string | null,
    expectedSeq = this.#selectionSeq,
  ): Promise<void> {
    if (!headerKey) return;
    const target = { session_id: sessionId, header_key: headerKey };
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
    const { activeSessionId, activeHeaderKey } = this.store.getSnapshot();
    if (!activeSessionId || !activeHeaderKey) return false;
    const selection = this.#selectionSeq;
    const target = { session_id: activeSessionId, header_key: activeHeaderKey };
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
    const { activeSessionId, activeHeaderKey } = this.store.getSnapshot();
    if (!activeSessionId || !activeHeaderKey) return false;
    const selection = this.#selectionSeq;
    if (!answer.review && (!answer.answers.length || answer.answers.some(text => !text.trim()))) {
      this.store.setState(s => ({ ...s, lastError: t("question.incomplete") }));
      return false;
    }
    const target = { session_id: activeSessionId, header_key: activeHeaderKey };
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

  #liveEntries(reconciler: LiveTurnReconciler): ConversationEntry[] {
    return reconciler.visibleLiveMessages().map(m => ({
      id: `live-${m.effectId}`,
      role: "assistant",
      turnId: m.turnId,
      effectId: m.effectId,
      text: m.text,
      reasoning: m.reasoning,
      streaming: true,
    }));
  }

  async submitPrompt(text: string): Promise<{ restoreText?: string }> {
    const hasText = /\S/.test(text);
    const snap = this.store.getSnapshot();
    const draft = snap.draft;
    const attachments = draft.media.getSnapshot().files;
    if (!hasText && attachments.length === 0) return {};

    draft.submitting++;
    if (attachments.length) draft.media.setState(s => ({...s, files: []}));
    try {
      const outcome = await this.#submitDraft(snap, text, hasText, attachments);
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
  ): Promise<{ restoreText?: string }> {
    const draft = snap.draft;
    let { activeSessionId, activeHeaderKey } = snap;
    if (!activeSessionId) {
      draft.creating ??= this.createSession(snap.activeWorkspaceId ?? undefined, undefined, draft);
      activeSessionId = await draft.creating;
      draft.creating = null;
      const current = this.store.getSnapshot();
      if (!activeSessionId || current.draft !== draft || current.activeSessionId !== activeSessionId) {
        if (attachments.length) draft.media.setState(s => ({...s, files: [...attachments, ...s.files]}));
        return { restoreText: text };
      }
      activeHeaderKey = current.activeHeaderKey;
    }
    const selected = () => this.store.getSnapshot().activeSessionId === activeSessionId;
    if (!activeHeaderKey) {
      activeHeaderKey = await this.resolveHeaderKey(activeSessionId);
      if (activeHeaderKey && selected()) {
        this.store.setState(s => ({ ...s, activeHeaderKey }));
      }
    }

    const retry = draft.retry;
    const sameMessage = retry && retry.text === text && retry.files.length === attachments.length &&
      retry.files.every((file, i) => file.id === attachments[i]!.id);
    const messageId = sameMessage ? retry.messageId : `msg_${randomHex(16)}`;

    const contentBlocks: Array<Record<string, unknown>> = [];
    if (hasText) {
      contentBlocks.push({ kind: "text", text });
    }
    for (const att of attachments) {
      contentBlocks.push({
        kind: "file",
        file: {
          id: att.id,
          name: att.name,
          bytes: att.bytes,
        },
      });
    }

    const optimisticId = `optimistic-${messageId}`;
    if (selected()) {
      this.#durableTurnRunning = true;
      this.store.setState(s => ({
        ...s,
        activeSessionRunning: true,
        entries: [
          ...s.entries.filter(e => e.id !== optimisticId),
          { id: optimisticId, role: "user", text: hasText ? text : attachments.map(a => `[${a.name}]`).join(" ") },
        ],
      }));
    }

    const target = activeHeaderKey
      ? { session_id: activeSessionId, header_key: activeHeaderKey }
      : { session_id: activeSessionId };

    const override = snap.turnModelOverride;

    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/submit/7/mutation`, {
        target,
        input: {
          origin: "user",
          delivery: "steer",
          message_id: messageId,
          content: contentBlocks,
          model: override ? override.model : null,
          reasoning_effort: override ? override.reasoning_effort : null,
          sandbox: snap.sandboxMode || null,
        },
      });
      draft.retry = null;
      draft.error = null;
      if (!selected()) {
        void this.refreshRecentSessions();
        return {};
      }
      if (override && this.store.getSnapshot().turnModelOverride === override) {
        this.store.setState(s => ({ ...s, turnModelOverride: null }));
      }
      const updatedHeaderKey = snap.sessionCommandRevision?.kind === "durable"
        ? activeHeaderKey
        : await this.resolveHeaderKey(activeSessionId);
      if (!selected()) return {};
      if (updatedHeaderKey && updatedHeaderKey !== activeHeaderKey) {
        await this.#attachSession(activeSessionId, updatedHeaderKey);
      } else {
        const effectiveKey = updatedHeaderKey ?? activeHeaderKey;
        this.#ensureSurfacesSubscription(activeSessionId, effectiveKey, this.#selectionSeq);
      }
      void this.refreshRecentSessions();
      return {};
    } catch (err) {
      if (err instanceof MuxCallError && err.kind === "outcome_unknown") {
        // Reconcile via `session/message-status/3/read` before deciding whether to restore or retain idempotent messageId!
        try {
          const statusRes = await this.mux.call<Record<string, unknown> | null>(
            `/api/v2/${SESSION_API}/session/message-status/3/read`,
            { target, input: messageId },
          );
          const found = unwrapNullableSessionReply(statusRes);
          if (
            found &&
            (typeof found.message_id !== "string" || found.message_id === messageId)
          ) {
            draft.retry = null;
            if (!selected()) return {};
            const updatedHeaderKey = await this.resolveHeaderKey(activeSessionId);
            if (updatedHeaderKey && selected()) {
              await this.#attachSession(activeSessionId, updatedHeaderKey);
            }
            return {};
          }
          // Authoritative `body: null` means the message was never accepted!
          draft.retry = null;
        } catch (statusErr) {
          if (statusErr instanceof MuxCallError && statusErr.kind === "domain") {
            // Determinate NotFound: message was never accepted!
            draft.retry = null;
          } else {
            // Still uncertain: retain exact `messageId` so user retry is idempotent!
            draft.retry = {
              messageId,
              text,
              files: attachments,
            };
          }
        }
      } else {
        draft.retry = null;
      }

      if (attachments.length) draft.media.setState(s => ({...s, files: [...attachments, ...s.files]}));
      draft.error = err instanceof Error ? err.message : String(err);
      if (selected()) {
        this.#durableTurnRunning = false;
        this.store.setState(s => ({
          ...s, activeSessionRunning: false,
          entries: s.entries.filter(e => e.id !== optimisticId), lastError: draft.error,
        }));
      }
      return { restoreText: text };
    }
  }

  async cancelActiveTurn(): Promise<void> {
    const { activeSessionId, activeHeaderKey } = this.store.getSnapshot();
    if (!activeSessionId || !activeHeaderKey) return;
    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/cancel/4/mutation`, {
        target: { session_id: activeSessionId, header_key: activeHeaderKey },
        input: {
          target: { kind: "session", id: { keep_inbox: true } },
          reason: "user",
        },
      });
      if (this.store.getSnapshot().activeSessionId !== activeSessionId) return;
      this.#durableTurnRunning = false;
      this.store.setState(s => ({ ...s, activeSessionRunning: false }));
    } catch (err) {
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

  feedbackFor({ id, factSeq }: Pick<ConversationEntry, "id" | "factSeq">) {
    const { activeSessionId, activeHeaderKey } = this.store.getSnapshot();
    if (!activeSessionId || !activeHeaderKey || !factSeq) return null;
    const target = { session_id: activeSessionId, header_key: activeHeaderKey };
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
    const { activeSessionId, activeHeaderKey, draft } = this.store.getSnapshot();
    if (!activeSessionId || !activeHeaderKey) return [];
    const target = { session_id: activeSessionId, header_key: activeHeaderKey };
    try {
      const { body } = await this.mux.call<{ body: { items: { display_path: string }[] } }>(
        `/api/v2/${FILES_API}/files/complete-reference/1/read`, { target, input: { query } }, signal);
      return this.store.getSnapshot().draft === draft ? body.items.map(item => item.display_path) : [];
    } catch {
      return [];
    }
  }

  async loadDiffReview(action: ReviewAction = {kind: "open"}): Promise<void> {
    this.#reviewRead?.abort();
    const snap = this.store.getSnapshot();
    const {activeSessionId, reviewPage: current} = snap;
    const empty = {reviewPage:undefined, reviewFile:null, reviewFiles:[], reviewHunks:[]};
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
      if (!page || action.kind === "open") {
        const scope: ReviewScope = current?.scope ?? {
          workspace: await computeWorkspaceKey(workspace),
          conversation:{kind:"native", id:activeSessionId},
        };
        const {items} = await call<{items: {id:string; phase:string}[]}>("latest", {scope});
        const latest = items[0];
        if (!latest || latest.phase === "pending") {
          status(latest ? "pending" : "ready");
          return;
        }
        page = {scope, id:latest.id, offset:0, previous:[], next:null};
      } else if (action.kind === "page") {
        const {direction} = action;
        const offset = direction === "next" ? page.next : page.previous.at(-1);
        if (offset == null) return;
        const previous = direction === "next" ? [...page.previous, page.offset] : page.previous.slice(0,-1);
        page = {...page, offset, previous, next:null};
      }
      if (page !== current) {
        const list = await call<{kind:"expired"} | {kind:"files"; has_more:boolean; files:ReviewChangedFile[]}>(
          "files", {scope:page.scope, id:page.id, offset:page.offset});
        if (list.kind === "expired") { status("expired"); return; }
        files = list.files;
        if (list.has_more && !files.length) throw Error("Invalid review file cursor");
        page.next = list.has_more ? page.offset + files.length : null;
      }
      const requestedPath = action.kind === "page" ? undefined : action.path;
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
      if (!read.signal.aborted) this.store.setState(s => ({...s, reviewStatus:"ready", reviewPage:page,
        reviewFiles:files, reviewFile:target, reviewHunks:parser.finish()}));
    } catch (error) {
      if (!read.signal.aborted) this.store.setState(s => ({...s, lastError:sessionErrorMessage(error)}));
    }
  }

  async openTerminal(cols = 80, rows = 24): Promise<boolean> {
    let { activeSessionId, activeHeaderKey } = this.store.getSnapshot();
    if (!activeSessionId) {
      activeSessionId = await this.createSession();
      activeHeaderKey = this.store.getSnapshot().activeHeaderKey;
    }
    if (!activeSessionId) return false;
    if (!activeHeaderKey) {
      activeHeaderKey = await this.resolveHeaderKey(activeSessionId);
    }
    if (!activeHeaderKey) return false;

    if (this.#terminal && this.#terminal.sessionId === activeSessionId) {
      this.store.setState(s => ({ ...s, terminalOpen: true }));
      return true;
    }

    const key = `term_${randomHex(8)}`;
    const target = { session_id: activeSessionId, header_key: activeHeaderKey };
    try {
      const { body } = await this.mux.call<{
        body: {type: "attached"; value: {id: string; stream_epoch: number; terminal: {id: string; controller_epoch: number}}};
      }>(
        `/api/v2/${SESSION_API}/session/terminal/3/mutation`,
        {
          target,
          input: {
            type: "create",
            key,
            size: { columns: cols, rows },
          },
        },
      );
      const attached = body?.value;
      if (body?.type !== "attached" || !attached?.id || !attached.terminal?.id ||
          !Number.isSafeInteger(attached.stream_epoch) || attached.stream_epoch < 1 ||
          !Number.isSafeInteger(attached.terminal.controller_epoch) || attached.terminal.controller_epoch < 1) {
        throw new Error("PTY terminal attachment missing live coordinates");
      }
      if (this.store.getSnapshot().activeSessionId !== activeSessionId || this.#terminal) {
        await this.#closeTerminalKey(target, key);
        return this.#terminal?.sessionId === activeSessionId;
      }
      const binding: ActiveTerminalBinding = {
        sessionId: activeSessionId,
        headerKey: activeHeaderKey,
        key,
        terminalId: attached.terminal.id,
        attachmentId: attached.id,
        epoch: attached.terminal.controller_epoch,
        streamEpoch: attached.stream_epoch,
        cursor: 0,
        sequence: 1,
        ansiPending: "",
      };
      this.#terminal = binding;
      this.store.setState(s => ({ ...s, terminalOpen: true, terminalOutput: "" }));
      this.#observeTerminal(binding);
      return true;
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastError: sessionErrorMessage(err),
      }));
      return false;
    }
  }

  #observeTerminal(binding: ActiveTerminalBinding): void {
    const target = { session_id: binding.sessionId, header_key: binding.headerKey };
    const decoder = new TextDecoder("utf-8", {fatal:true});
    type Page = {
      target: typeof target;
      body: { terminal: {id: string}; attachment: string; cursor: number; next_cursor: number; stream_epoch: number; reset: boolean };
    };
    binding.stopObserving = this.mux.subscribe<Page>(
      `/api/v2/${SESSION_API}/session/terminal-output/4/stream`,
      {
        target,
        input: { type: "operate", operation: {
          type: "read", terminal: binding.terminalId, attachment: binding.attachmentId,
          stream_epoch: binding.streamEpoch, cursor: binding.cursor, wait_for_output: true,
        } },
      },
      {
        onItem: (page, _json, bytes) => {
          if (this.#terminal !== binding) return;
          const output = page.body;
          if (page.target.session_id !== binding.sessionId || page.target.header_key !== binding.headerKey ||
              output.terminal.id !== binding.terminalId || output.attachment !== binding.attachmentId ||
              !Number.isSafeInteger(output.next_cursor) || !Number.isSafeInteger(output.stream_epoch) ||
              (output.reset ? output.stream_epoch <= binding.streamEpoch || output.cursor !== 0 :
                output.stream_epoch !== binding.streamEpoch || output.cursor !== binding.cursor) ||
              output.next_cursor - output.cursor !== bytes.length) {
            throw new Error("Invalid terminal output coordinates");
          }
          const stripped = stripTerminalAnsiChunk(output.reset ? "" : binding.ansiPending, decoder.decode(bytes));
          binding.ansiPending = stripped.pending;
          binding.cursor = output.next_cursor;
          binding.streamEpoch = output.stream_epoch;
          if (stripped.visible || output.reset) {
            this.store.setState(s => ({
              ...s, terminalOutput: ((output.reset ? "" : s.terminalOutput) + stripped.visible).slice(-65_536),
            }));
          }
        },
        onError: error => {
          if (this.#terminal === binding) {
            this.store.setState(s => ({ ...s, lastError: sessionErrorMessage(error) }));
          }
        },
      },
    );
  }

  async sendTerminalCommand(commandLine: string): Promise<void> {
    if (!this.#terminal) {
      const opened = await this.openTerminal();
      if (!opened) return;
    }
    const binding = this.#terminal;
    if (!binding) return;
    const target = { session_id: binding.sessionId, header_key: binding.headerKey };
    const bytes = Array.from(utf8Encoder.encode(commandLine.replace(/\r?\n$|\r$/, "") + "\r"));
    const seq = binding.sequence++;

    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/terminal-input/1/mutation`, {
        target,
        input: {
          type: "operate",
          operation: {
            type: "input",
            terminal: binding.terminalId,
            attachment: binding.attachmentId,
            epoch: binding.epoch,
            sequence: seq,
            bytes,
          },
        },
      });
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastError: sessionErrorMessage(err),
      }));
    }
  }

  async closeTerminal(): Promise<void> {
    const binding = this.#terminal;
    binding?.stopObserving?.();
    this.#terminal = null;
    this.store.setState(s => ({ ...s, terminalOpen: false }));
    if (binding) await this.#closeTerminalKey({session_id:binding.sessionId, header_key:binding.headerKey}, binding.key);
  }

  async #closeTerminalKey(target: {session_id: string; header_key: string}, key: string): Promise<void> {
    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/terminal/3/mutation`, {
        target, input: {type:"close_key", key},
      });
    } catch {
      // Best-effort close on session/dock teardown.
    }
  }

  async refreshSessionModelAndRevision(
    sessionId: string,
    headerKey: string | null,
    expectedSeq = this.#selectionSeq,
  ): Promise<boolean> {
    if (!headerKey) return false;
    const catalog = this.setup.store.getSnapshot().configuredModels;
    const edit = this.#modelEdit;
    const target = { session_id: sessionId, header_key: headerKey };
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

      this.store.setState(s => ({
        ...s,
        sessionModelSelection: selection,
        sessionModelUnavailableReason: availability.status === "unavailable" ? availability.reason : null,
        sessionCommandRevision: body.revision,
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

    const headerKey = snap.activeHeaderKey ?? (await this.resolveHeaderKey(activeSessionId));
    if (!current()) return false;
    if (!headerKey) {
      this.store.setState(s => ({
        ...s,
        lastError: "Unable to resolve active Session header key before selecting model.",
      }));
      return false;
    }

    const target = { session_id: activeSessionId, header_key: headerKey };
    let request = this.#modelRequests.get(activeSessionId);
    if (
      !request ||
      request.selection.model.deployment !== selection.model.deployment ||
      request.selection.model.model !== selection.model.model ||
      request.selection.reasoning_effort !== selection.reasoning_effort
    ) {
      let expected = snap.sessionCommandRevision;
      if (!expected) {
        await this.refreshSessionModelAndRevision(activeSessionId, headerKey, scope);
        if (!current()) return false;
        expected = this.store.getSnapshot().sessionCommandRevision;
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
      if (err instanceof MuxCallError && err.kind === "outcome_unknown") {
        try {
          const statusRes = await this.mux.call<{ body?: unknown } | null>(
            `/api/v2/${SESSION_API}/session/command-status/1/read`,
            { target, input: request.request_id },
          );
          const found = unwrapNullableSessionReply(statusRes);
          confirmed = found?.request_id === request.request_id && found.command === "rsi.model-selection.command";
        } catch { /* The original request remains available for an explicit retry. */ }
      } else {
        if (this.#modelRequests.get(activeSessionId) === request) this.#modelRequests.delete(activeSessionId);
        if (current() && err instanceof MuxCallError && err.kind === "domain") {
          await this.refreshSessionModelAndRevision(activeSessionId, headerKey, scope);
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
      const refreshed = await this.refreshSessionModelAndRevision(activeSessionId, headerKey, scope);
      if (!refreshed && current()) {
        this.store.setState(s => ({ ...s, sessionModelSelection: selection, sessionModelUnavailableReason: null }));
      }
    }
    return true;
  }

  async exportActiveSession(
    format: "markdown" | "json" = "markdown",
    options?: {
      writable?: BrowserExportWritable;
      triggerDownload?: (blob: Blob, filename: string) => void;
    },
  ): Promise<ExportResultSnapshot | null> {
    const { activeSessionId, activeHeaderKey } = this.store.getSnapshot();
    if (!activeSessionId) return null;
    const headerKey = activeHeaderKey ?? (await this.resolveHeaderKey(activeSessionId));
    if (!headerKey) return null;
    if (!this.mux.connected) {
      await this.mux.connect();
    }
    const target = { session_id: activeSessionId, header_key: headerKey };
    const bridge = this.#bridge;

    if (bridge?.isDesktop) {
      let acquiredToken: string | null = null;
      let filename = `${activeSessionId}.${format === "json" ? "json" : "md"}`;
      let expectedSha = "";
      let sawComplete = false;

      try {
        const snapshot = await new Promise<ExportResultSnapshot>((resolve, reject) => {
          this.mux.subscribe<Record<string, unknown>>(
            `/api/v2/${SESSION_API}/session/export/1/stream`,
            { target, input: { format, include: ["header", "messages"] } },
            {
              onItem: async frame => {
                const ev = (frame?.body ?? frame) as Record<string, unknown>;
                if (sawComplete) {
                  throw new Error("Export item follows completion");
                }
                if (ev.type === "start") {
                  if (acquiredToken !== null) {
                    throw new Error("Duplicate export start event");
                  }
                  if (typeof ev.filename === "string" && ev.filename) {
                    if (!isSafeExportFilename(ev.filename)) {
                      throw new Error("Invalid export filename");
                    }
                    filename = ev.filename;
                  }
                  const opened = await bridge.exportOpen(ev);
                  acquiredToken = opened.token;
                  this.#activeDesktopExportToken = acquiredToken;
                  return;
                }
                if (!acquiredToken) {
                  throw new Error("Export stream did not begin with start metadata");
                }
                if (ev.type === "complete") {
                  sawComplete = true;
                  expectedSha = typeof ev.sha256 === "string" ? ev.sha256 : "";
                }
                await bridge.exportWrite(acquiredToken, ev);
              },
              onError: reject,
              onEnd: async () => {
                if (!acquiredToken || !sawComplete) {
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
                  filename: finished.filename || filename,
                  bytes: finished.bytes,
                  sha256: expectedSha,
                });
              },
            },
          );
        });
        this.store.setState(s => ({ ...s, lastExport: snapshot }));
        return snapshot;
      } catch (err) {
        const cancelToken = acquiredToken;
        acquiredToken = null;
        if (cancelToken && this.#activeDesktopExportToken === cancelToken) {
          this.#activeDesktopExportToken = null;
        }
        if (cancelToken) {
          await bridge.exportCancel(cancelToken);
        }
        this.store.setState(s => ({
          ...s,
          lastError: String(err instanceof Error ? err.message : err),
        }));
        return null;
      }
    }

    const writable = options?.writable;
    const chunks: Uint8Array[] = [];
    const sha256Hasher = new StreamingSha256();
    let sawStart = false;
    let sawComplete = false;
    let writableClosed = false;
    let filename = `${activeSessionId}.${format === "json" ? "json" : "md"}`;
    let totalBytesBig = 0n;
    let serverSha256 = "";

    try {
      await new Promise<void>((resolve, reject) => {
        this.mux.subscribe<Record<string, unknown>>(
          `/api/v2/${SESSION_API}/session/export/1/stream`,
          { target, input: { format, include: ["header", "messages"] } },
          {
            onItem: async frame => {
              const ev = (frame?.body ?? frame) as Record<string, unknown>;
              if (sawComplete) {
                throw new Error("Export item follows completion");
              }
              if (ev.type === "start") {
                if (sawStart) {
                  throw new Error("Unexpected export start event");
                }
                if (typeof ev.session_id === "string" && ev.session_id !== activeSessionId) {
                  throw new Error("Export start session_id does not match request");
                }
                if (
                  typeof ev.header_sha256 === "string" &&
                  /^[0-9a-f]{64}$/.test(headerKey) &&
                  ev.header_sha256 !== headerKey
                ) {
                  throw new Error("Export start header_sha256 does not match request");
                }
                if (typeof ev.filename === "string" && ev.filename) {
                  if (!isSafeExportFilename(ev.filename)) {
                    throw new Error("Invalid export filename");
                  }
                  filename = ev.filename;
                }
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
                const chunkOffset = parseExportCounter(ev.offset);
                if (chunkOffset === null || chunkOffset !== totalBytesBig) {
                  throw new Error("Invalid export chunk offset");
                }
                const chunkBytes = utf8Encoder.encode(ev.text);
                const nextBytesBig = totalBytesBig + BigInt(chunkBytes.byteLength);
                if (!writable && nextBytesBig > BigInt(MAXIMUM_BROWSER_EXPORT_BYTES)) {
                  throw new Error(
                    "Browser export exceeds 32 MiB memory limit; use Desktop or CLI for larger exports",
                  );
                }
                totalBytesBig = nextBytesBig;
                sha256Hasher.update(chunkBytes);
                if (writable) {
                  await writable.write(chunkBytes);
                } else {
                  chunks.push(chunkBytes);
                }
                return;
              }
              if (ev.type === "complete") {
                const declaredBytes = parseExportCounter(ev.bytes);
                const declaredSha =
                  typeof ev.sha256 === "string" ? ev.sha256.toLowerCase() : "";
                const computedSha = sha256Hasher.digestHex();
                if (
                  declaredBytes === null ||
                  declaredBytes !== totalBytesBig ||
                  !/^[0-9a-f]{64}$/.test(declaredSha) ||
                  computedSha !== declaredSha
                ) {
                  throw new Error("Export completion length or digest mismatch");
                }
                sawComplete = true;
                serverSha256 = computedSha;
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
                writableClosed = true;
              } else {
                const mime =
                  format === "json"
                    ? "application/json;charset=utf-8"
                    : "text/markdown;charset=utf-8";
                const blob = new Blob(chunks as BlobPart[], { type: mime });
                chunks.length = 0;
                if (options?.triggerDownload) {
                  options.triggerDownload(blob, filename);
                } else if (
                  typeof document !== "undefined" &&
                  typeof URL !== "undefined" &&
                  typeof URL.createObjectURL === "function"
                ) {
                  const url = URL.createObjectURL(blob);
                  const anchor = document.createElement("a");
                  anchor.href = url;
                  anchor.download = filename;
                  anchor.rel = "noopener";
                  anchor.hidden = true;
                  document.body.appendChild(anchor);
                  anchor.click();
                  anchor.remove();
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

      const snapshot: ExportResultSnapshot = {
        format,
        filename,
        bytes: Number(totalBytesBig),
        sha256: serverSha256,
      };
      this.store.setState(s => ({ ...s, lastExport: snapshot }));
      return snapshot;
    } catch (err) {
      chunks.length = 0;
      if (writable && !writableClosed) {
        await writable.abort(err).catch(() => {});
      }
      this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
      return null;
    }
  }

  #disposeSessionStreams(): void {
    this.#reviewRead?.abort();
    this.#stopInteractions?.();
    this.#stopModel?.();
    this.#stopObservation?.();
    this.#stopSurfaces?.();
    this.#stopInteractions = this.#stopModel = this.#stopObservation = this.#stopSurfaces = undefined;
  }

  dispose(): void {
    this.#terminal?.stopObserving?.();
    this.#terminal = null;
    const token = this.#activeDesktopExportToken;
    this.#activeDesktopExportToken = null;
    if (token && this.#bridge) {
      void this.#bridge.exportCancel(token);
    }
    this.#unsubBridgeClose?.();
    this.#unsubBridgeClose = null;
    this.#stopWorkspacePlugins();
    this.#disposeSessionStreams();
    this.mux.close();
  }
}
