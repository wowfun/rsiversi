import { DocumentBufferRegistry } from "./document-editor.ts";
import type { ScheduleMark } from "./schedule.ts";
import { joinRequests, requestStage, type ModelRequest, type RequestEvidencePage, type RequestSection } from "./model-requests.ts";
export type { ModelRequest, RequestEvidencePage, RequestSection } from "./model-requests.ts";
import { appendEntry, flatEntries, prependEntries, transcript, type EntryList } from "./conversation-entries.ts";
import { questionDrafts } from "./question-drafts.ts";
import { AttentionStore } from "./attention-store.ts";
import { emptyInbox, hasUnsettled, inboxControl, removeInput, restoredInbox, submitting, type InboxDisplay, type QueueSlot } from "./input-queue.ts";
import { branchable, TurnUsageWindow, isCount, readTokenCounts, type MetricsRead, type SessionMetrics, type TurnEnd, type TurnUsagePage } from "./usage.ts";
import { directoryLabel, pathLeaf } from "../primitives/path-label.ts";
import { completeWorkspacePaths } from "./workspace-files.ts";
import type { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import {
  DIRECTORY_PICKER_API_CONTRACT,
  SESSION_API,
  SESSION_SURFACES_API,
  WORKSPACE_API,
  WORKSPACE_DEFAULT_API,
  WORKSPACE_PLUGINS_API,
  WORKSPACE_REVIEW_API as REVIEW_API,
} from "../kernel/wire-contracts.ts";
import {
  MuxCallError,
  MuxClient,
  type MuxPreconnection,
  randomHex,
  sha256Hex,
} from "../kernel/mux-client.ts";
import {
  archiveWorkspaceSessions,
  changeArchive, deleteConversation,
  changePin,
  navigationRow,
  observeNavigation,
  readConversations,
  readNavigationEntries,
  readNavigationEntry,
  renameConversation,
  reorderWorkspaceSession,
  type ArchiveAction,
  type ArchiveWorkspaceConflict,
  type DraftKind,
  type NavigationPage,
  type RenameTarget,
} from "./navigation.ts";
import { createStore, type ReadableStore } from "../kernel/store.ts";
import { t } from "../kernel/i18n.ts";
import {
  AttachmentRefused, DEVICE_STREAMING_UPLOAD_SLOTS, MAXIMUM_STREAMING_FILE_BYTES,
  publishFileAttachment, type PublishedFileRef,
} from "../kernel/streaming-upload.ts";
import {
  assistantEntryId,
  LiveTurnReconciler,
  ModelLiveDecoder,
  decodeSettledAttempt,
  type LiveCursors,
  type ModelLivePage,
} from "./model-live.ts";
import {toolIntentMeta, type ToolIntentMeta} from "./tool-preview.ts";
import { StreamingDiffParser, type ParsedDiffHunk } from "./review-diff.ts";
import { clientPreferences, type ClientPreferenceSnapshot, type Delivery } from "./client-preferences.ts";
import {
  CONFIG_API,
  SetupController,
  type AgentPresetRow,
  type LanguageModelDescriptionWire,
  type ModelSelectionWire,
  type ModelRefWire,
  type PermissionMode,
} from "./setup-store.ts";
import type { Vt100Screen, TerminalAppearance } from "../features/terminal/vt100.ts";
import type { AgentLocation, McpSummary, Subagent, SubagentCatalog, SessionPanelDetails, TeamTask } from "./session-observations.ts";

export type WorkspaceLocation = { kind: "local" } | { kind: "ssh"; target: string };
type WorkspaceCoordinates = { path: string; location: WorkspaceLocation };
type ConversationFork = {
  source_session_id: string;
  point: {kind: "through_turn"; turn_id: string};
  turns: "all";
};
type NewSessionRequest = { agentPreset?: string | null; shared?: boolean };
type CreatedConversation = {
  creation: {workspace_id: string; session_id: string};
  draft: {revision: number; header: {
    session_id: string; coordinates: WorkspaceCoordinates; creation_cwd?: string;
    agent_preset_id: string; execution_owner?: unknown; protection?: unknown;
    fork_origin: {kind: string; history?: {
      parent_session_id: string; point: ConversationFork["point"]; requested_turns: string;
    }} | null;
  }};
};

interface WorkspaceRecord {
  id: string;
  extra_paths?: string[];
  created_at_ms?: number | null;
  environment_revision: number;
  name?: string | null;
  coordinates: WorkspaceCoordinates;
}

interface WorkspacePage {
  records: WorkspaceRecord[];
  next: { after_order: number } | null;
  display_order?: string[];
}

interface SshTargetChoice { name: string; endpoint: string; connected: boolean }

export interface CreatedDirectory {
  name: string;
  parent: string;
  path: string;
}

export interface DirectoryListing {
  path: string;
  home: string | null;
  breadcrumbs: string[];
  entries: Array<{ name: string; path: string; hidden: boolean; symlink: boolean }>;
  truncated: boolean;
  unrepresentable: boolean;
}

function workspaceItem(record: WorkspaceRecord, sshName?: string): WorkspaceItem {
  const { path, location } = record.coordinates;
  return {
    id: record.id, name: record.name ?? (pathLeaf(path) || directoryLabel(path).name),
    path, location, extraPaths: record.extra_paths ?? [], environmentRevision: record.environment_revision,
    ...(record.created_at_ms != null ? {createdAtMs: record.created_at_ms} : {}),
    ...(sshName ? {sshName} : {}),
  };
}

export interface WorkspaceItem extends WorkspaceCoordinates {
  id: string;
  /** Display only. The SSH target id in location remains authoritative. */
  sshName?: string;
  name: string;
  extraPaths: string[];
  createdAtMs?: number;
  environmentRevision: number;
}

function withSshCaptions(workspaces: WorkspaceItem[], choices?: Map<string, SshTargetChoice>): WorkspaceItem[] {
  let rows: WorkspaceItem[] | undefined;
  for (const [index, row] of workspaces.entries()) {
    if (row.location.kind === "local") continue;
    const sshName = choices?.get(row.location.target)?.name;
    if (sshName !== row.sshName) (rows ??= workspaces.slice())[index] = { ...row, sshName };
  }
  return rows ?? workspaces;
}

function orderedWorkspaces(workspaces: WorkspaceItem[], ids: readonly string[]): WorkspaceItem[] {
  const byId = new Map(workspaces.map(item => [item.id, item]));
  const ordered: WorkspaceItem[] = [];
  for (const id of ids) {
    const item = byId.get(id);
    if (item) {
      ordered.push(item);
      byId.delete(id);
    }
  }
  return ordered.concat([...byId.values()]);
}

function emptyWorkspacePlugins(workspace?: WorkspaceItem) {
  return {workspacePluginsSupported: workspace?.location.kind === "local", workspacePlugins: [], mountedWorkspacePlugins: []};
}

export interface SessionSummaryItem {
  schedule?: ScheduleMark;
  sessionId: string;
  title: string | null;
  draftKind?: DraftKind;
  agentPresetId?: string;
  isFork?: boolean;
  cwd: string;
  workspaceCoordinates?: WorkspaceCoordinates;
  workspaceId?: string;
  lastActivityMs?: number;
  pinned?: boolean;
  archived?: boolean;
}

export function sortSessionsForFlatList(
  sessions: readonly SessionSummaryItem[],
  activeSessionId: string | null,
): readonly SessionSummaryItem[] {
  const visible = (item: SessionSummaryItem) =>
    !item.archived && (!item.draftKind || item.sessionId === activeSessionId);
  const group = (item: SessionSummaryItem) =>
    item.draftKind && item.sessionId === activeSessionId ? 0 : item.pinned ? 1 : 2;
  const compare = (a: SessionSummaryItem, b: SessionSummaryItem) =>
    group(a) - group(b) || (b.lastActivityMs ?? 0) - (a.lastActivityMs ?? 0) ||
    (a.sessionId < b.sessionId ? -1 : a.sessionId > b.sessionId ? 1 : 0);
  for (let i = 0; i < sessions.length; i++) {
    const item = sessions[i]!;
    if (!visible(item) || (i > 0 && compare(sessions[i - 1]!, item) > 0)) {
      return sessions.filter(visible).sort(compare);
    }
  }
  return sessions;
}

interface CapturedReference {
  metadata: {
    source: {kind: string; binding?: {session_id: string}};
    target: {session_id: string};
    capture: {kind: string};
  };
  preview: string;
}

export type DraftReference = {
  label: string;
  sourceSessionId: string;
} & (
  | {pending: AbortController; raw?: never}
  | {pending?: never; raw: CapturedReference}
);

interface SessionModelRead {
  selection: ModelSelectionWire;
  availability:
    | { status: "available"; description: LanguageModelDescriptionWire }
    | { status: "unavailable"; reason: string };
}

type SessionMetricsPage = MetricsRead & {current_model:SessionModelRead};

async function readMetricsPage(mux:MuxClient, target:string, signal?:AbortSignal) {
  const reply = await mux.call<{target:string;body:SessionMetricsPage}>(
    `/api/v2/${SESSION_API}/session/metrics/2/read`, {target,input:null}, signal).catch(() => null);
  return reply?.target === target ? reply.body : undefined;
}

function summarizeMetrics(sessionId:string, metrics?:MetricsRead): SessionMetrics {
  const snapshot:SessionMetrics = {sessionId};
  if (metrics?.complete && metrics.summary) {
    const {attempts, reported_attempts, failed_attempts, timing, tokens, last_context} = metrics.summary;
    if (isCount(attempts)) {
      snapshot.attempts = attempts;
      if (isCount(failed_attempts) && failed_attempts <= attempts) snapshot.failedAttempts = failed_attempts;
      if (attempts && attempts === reported_attempts) snapshot.tokens = readTokenCounts(tokens);
    }
    if (timing) snapshot.timing = timing;
    const used = last_context?.input_tokens;
    const window = last_context?.description?.profile?.context_window_tokens;
    if (isCount(used) && isCount(window) && window > 0) {
      snapshot.context = {used, window};
      const mix = last_context?.composition;
      if (mix && isCount(mix.system) && isCount(mix.tools) && isCount(mix.messages)) {
        snapshot.context.composition = mix;
      }
    }
  } else if (metrics?.complete === false) {
    snapshot.incomplete = true;
  }

  return snapshot;
}

export const MAXIMUM_MESSAGE_REFERENCES = 4;

export function canReference(references:readonly DraftReference[], sessionId:string) {
  return references.length < MAXIMUM_MESSAGE_REFERENCES && !references.some(ref => ref.sourceSessionId === sessionId);
}

export function referencesReady(references: readonly DraftReference[]): boolean {
  return references.length <= MAXIMUM_MESSAGE_REFERENCES && !references.some(ref => ref.pending);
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
  name: string;
  description: string;
  model_readable: boolean;
}

export type ConversationLabel = Pick<SessionSummaryItem, "sessionId" | "title" | "draftKind" | "archived"> & {cwd?: string};

function workspaceTarget(location: WorkspaceLocation) {
  return location.kind === "local" ? null : location.target;
}

export function sameWorkspace(ws: WorkspaceCoordinates, coordinates: WorkspaceCoordinates | undefined): boolean {
  return !!coordinates && ws.path === coordinates.path &&
    workspaceTarget(ws.location) === workspaceTarget(coordinates.location);
}

/** Resolve a batch of directory rows without repeatedly scanning registrations. */
export function sessionWorkspaceIds(workspaces: readonly WorkspaceItem[]) {
  let machines: Map<string | null, Map<string, string>> | undefined;
  return (item: SessionSummaryItem) => {
    const coordinates = item.workspaceCoordinates;
    if (item.workspaceId || !coordinates?.location) return item.workspaceId;
    if (!machines) {
      machines = new Map();
      for (const ws of workspaces) {
        const target = workspaceTarget(ws.location);
        let paths = machines.get(target);
        if (!paths) {
          paths = new Map();
          machines.set(target, paths);
        }
        paths.set(ws.path, ws.id);
      }
    }
    return machines.get(workspaceTarget(coordinates.location))?.get(coordinates.path);
  };
}

function sessionWorkspace(
  state: WorkbenchModelState,
  item: SessionSummaryItem | undefined,
  coordinates = item?.workspaceCoordinates,
  workspaces = state.workspaces,
) {
  const registered = item?.workspaceId
    ? workspaces.find(w => w.id === item.workspaceId)
    : workspaces.find(w => sameWorkspace(w, coordinates));
  const id = registered?.id ?? null;
  return {
    activeWorkspaceId: id, activeWorkspace: coordinates,
    ...(id !== state.activeWorkspaceId ? emptyWorkspacePlugins(registered) : {}),
  };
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

interface WorkspacePluginsSnapshot {
  workspace_id: string;
  supported_location: boolean;
  plugins: DiscoveredWorkspacePluginWire[];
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
interface SavedAnswerFeedback {
  version: number;
  value: AnswerFeedback;
}

type InheritedCursor = {interval: number; before: number | null};
type ImportedRow = "question" | "answer" | "unfinished" | "template" | "empty";
type InheritedMessage = {
  imported?: ImportedRow;
  seq: number; role: "user" | "assistant" | "tool"; text: string;
  reasoning?: string; truncated?: boolean; is_error?: boolean;
};

export interface ConversationSubcall {
  parent_effect_id: string;
  ordinal: number;
}

export type ContextSource = "command" | "application" | "continuation" | "agent" | "completion"
  | "completion_cancelled" | "completion_failed" | "schedule" | "goal" | "job" | "team" | "plugin" | "webhook" | "github"
  | "agent_instructions" | "skill_catalog" | "user_skill_invocation" | "runtime_context" | "plugin_context" | "step_inputs";

export type ConversationNotice =
  | {kind:"context"; source:ContextSource}
  | {kind:"system_prompt" | "plugin_compaction" | "compact_command" | "max_tokens"}
  | {kind:"compaction"; summary_seq:number}
  | {kind:"retry"; number:number; delay_ms:number; cause:string};

export type ReviewDecision = "exempt" | "allowed" | "denied" | "user_allowed" | "user_rejected" | "failed";
export type ReviewFailure = "AUTO_REVIEW_DENIED" | "AUTO_REVIEW_STOPPED" | "AUTO_REVIEW_USER_REJECTED"
  | "AUTO_REVIEW_FAILED" | "AUTO_REVIEW_STORAGE_EXHAUSTED";
interface ReviewBadge {source:string; decision:ReviewDecision}

export interface ConversationEntry extends LiveCursors {
  messageId?:string;
  notice?: ConversationNotice;
  imported?: ImportedRow;
  id: string;
  role: "user" | "assistant" | "tool" | "system";
  timestampMs?: number;
  turnId?: string;
  effectId?: string;
  subcall?: ConversationSubcall;
  factSeq?: number;
  intentSeq?: number;
  previewOnly?: boolean;
  text: string;
  promptText?: string;
  files?: readonly PublishedFileRef[];
  reasoning?: string;
  toolName?: string;
  review?: ReviewDecision | ReviewFailure;
  toolPhase?: "preparing" | "running";
  toolMeta?: ToolIntentMeta;
  toolResult?: Record<string, unknown>;
  historicalSurface?: HistoricalSurfaceSummary;
  isError?: boolean;
  streaming?: boolean;
}

type Waiting<T> = {request: Omit<T, "deadline_ms">; deadline_ms:number | null};
export interface ResponseApproval {
  request: {
    session_id:string;
    turn_id:string;
    claim_id:number;
    source_model_effect_id:string;
    calls:{name:string; arguments:unknown}[];
  };
  deadline_ms:number | null;
}

type InteractionPage = {
  approvals:Waiting<PendingApprovalItem>[];
  questions:Waiting<PendingQuestionItem>[];
  response?:ResponseApproval;
};

export function hasPendingInteraction(s: Pick<WorkbenchModelState, "approvals" | "questions" | "responseApproval">) {
  return !!(s.responseApproval || s.approvals.length || s.questions.length);
}

type HoldInteraction = {kind:"approval"; owner:string; id:string} | {kind:"question"; id:string};

function pending<T extends {deadline_ms:number|null}>(items: Waiting<T>[]):T[] {
  return items.map(({request, deadline_ms}) => Object.assign(request, {deadline_ms}) as T);
}

export interface PermissionScope {
  tool_name: string;
  request_sha256: string;
  coordinates: WorkspaceCoordinates;
  sandbox: PermissionMode;
  target_revision?: number;
  workspace?: string;
}
export type PermissionRule = {scope:PermissionScope; allow:boolean};
type CommandArgument = string | boolean | {action:"forget"; scope:PermissionScope};

export interface PendingApprovalItem {
  deadline_ms: number | null;
  id: string;
  subject: {session_id: string};
  action: string;
  reason: string;
  review?: {
    can_remember?: boolean;
    arguments: unknown;
    cwd: string;
    sandbox: Exclude<SandboxMode, "">;
    request_sha256: string;
    execution?: {binding: {location: WorkspaceLocation; target_revision:number}; workspace: string} | null;
  } | null;
}

export interface PendingQuestionPrompt {
  id: string;
  prompt: string;
  options: string[];
  multi_select?: boolean;
}

export interface PendingQuestionItem {
  session_id: string;
  deadline_ms: number | null;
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
  turn: string | null;
  phase: "pending" | "partial" | "complete";
  changed_files: number;
  added_lines: number;
  removed_lines: number;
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

export interface SessionPreset {
  preset_id: string;
  revision: CommandRevisionWire | null;
}

export function uncertainCommandOutcome(error: unknown) {
  return error instanceof MuxCallError && (error.kind === "outcome_unknown" ||
    error.kind === "domain" && (error.detail as {code?:string} | null)?.code === "command_outcome_unknown");
}

export type CommandInput = {
  command: string;
  request_id: string;
  expected_revision: CommandRevisionWire | null;
  arguments: unknown;
};

type CommandOutcome =
  | { kind: "committed"; control_seq: number }
  | { kind: "draft_changed"; revision: number };
type CommandReceipt = { command: string; request_id: string; outcome: CommandOutcome };

export async function readCommandReceipt(mux: MuxClient, target: string, requestId: string, command: string) {
  try {
    const {body} = await mux.call<{body: CommandReceipt | null}>(
      `/api/v2/${SESSION_API}/session/command-status/1/read`, {target, input: requestId});
    if (body?.request_id === requestId && body.command === command) return body;
  } catch { return; }
}

export function sameCommandRevision(a: CommandRevisionWire | null, b: CommandRevisionWire | null) {
  if (a === b) return true;
  if (a?.kind === "draft") return b?.kind === "draft" && a.revision === b.revision;
  return a?.kind === "durable" && b?.kind === "durable" && a.control_seq === b.control_seq;
}

function outcomeToRevision(outcome: CommandOutcome | undefined): CommandRevisionWire | null {
  if (!outcome) return null;
  if (outcome.kind === "draft_changed" && Number.isSafeInteger(outcome.revision) && outcome.revision >= 0) {
    return { kind: "draft", revision: outcome.revision };
  }
  if (outcome.kind === "committed" && Number.isSafeInteger(outcome.control_seq) && outcome.control_seq >= 0) {
    return { kind: "durable", control_seq: outcome.control_seq };
  }
  return null;
}

function domainErrorCode(error: unknown): string | undefined {
  return error instanceof MuxCallError && error.kind === "domain"
    ? (error.detail as { code?: string } | null)?.code
    : undefined;
}

function isCommandRevisionConflict(error: unknown): boolean {
  return domainErrorCode(error) === "command_revision_conflict";
}

function laterRevision(
  a: CommandRevisionWire | null,
  b: CommandRevisionWire | null,
): CommandRevisionWire | null {
  if (!a) return b;
  if (!b) return a;
  if (a.kind === "durable") {
    return b.kind === "durable" && b.control_seq > a.control_seq ? b : a;
  }
  if (b.kind === "durable") return b;
  return b.revision > a.revision ? b : a;
}

function commandRevisionConflictActual(error: unknown): CommandRevisionWire | null {
  if (!isCommandRevisionConflict(error)) return null;
  const actual = ((error as MuxCallError).detail as { actual?: CommandRevisionWire } | null)?.actual;
  if (actual?.kind === "draft" && Number.isSafeInteger(actual.revision) && actual.revision >= 0) return actual;
  if (actual?.kind === "durable" && Number.isSafeInteger(actual.control_seq) && actual.control_seq >= 0) return actual;
  return null;
}

type BrowserExportWritable = Pick<FileSystemWritableFileStream, "write" | "close" | "abort">;

export type SandboxMode = "" | PermissionMode;

export interface TerminalCatalogView {
  location: WorkspaceLocation;
  sandbox: SandboxMode;
  shells: Array<{ id: string; label: string; is_default: boolean }>;
}

interface TerminalBindingInfo {
  key: string;
  shell: string;
  title?: string | null;
  terminal?: { id: string };
}

type TerminalPhase =
  | { state: "running" | "failed" }
  | { state: "exited"; exit_code: number | null; signal: number | null };

export interface TerminalTabView {
  key: string;
  interrupted: boolean;
  shell: string;
  title: string | null;
  phase: TerminalPhase;
  sandbox: SandboxMode;
  hasControl: boolean;
  agentControlled: boolean;
  handBackEpoch: number | null;
  notice: string | null;
}

export const MAX_TERMINAL_TABS = 8;

// Live tabs exist only after their renderer has loaded.
export let terminalPane: typeof import("../features/terminal/terminal-pane.ts");

export interface WorkbenchModelState {
  inbox: InboxDisplay;
  connected: boolean;
  signInRequired: boolean;
  workspaces: WorkspaceItem[];
  activeWorkspaceId: string | null;
  activeWorkspace?: WorkspaceCoordinates;
  sessions: SessionSummaryItem[];
  recentNext: object | null;
  recentError: string | null;
  canArchive: boolean;
  activeSessionId: string | null;
  activeSummary?: ConversationLabel;
  historyLoaded: boolean;
  activeSessionRunning: boolean;
  lastTerminalTurn?: string;
  completedThrough?: number;
  viewMode: "chat" | "trajectory";
  sessionModelSelection: ModelSelectionWire | null;
  sessionModelUnavailableReason: string | null;
  earlierHistoryBefore: number | InheritedCursor | null;
  inheritedEntries: ConversationEntry[];
  loadingEarlierHistory: boolean;
  entries: EntryList;
  modelRequests: readonly ModelRequest[];
  liveEntries: ConversationEntry[];
  liveSurfaces: PublishedSurfaceWire[];
  workspacePluginsSupported: boolean;
  workspacePlugins: DiscoveredWorkspacePluginWire[];
  mountedWorkspacePlugins: LoadedWorkspacePluginWire[];
  composerPrefill: { seq: number; text: string } | null;
  draft: ComposerDraft;
  responseApproval?: ResponseApproval | undefined;
  approvals: PendingApprovalItem[];
  questions: PendingQuestionItem[];
  reviewStatus: "idle" | "loading" | "ready" | "pending" | "expired" | "failed";
  reviewPage?: ReviewPage;
  reviewTurn?: string;
  reviewFiles: ReviewChangedFile[];
  reviewFile: string | null;
  reviewHunks: ParsedDiffHunk[];
  terminalCatalog: TerminalCatalogView | null;
  terminalTabs: TerminalTabView[];
  lastError: string | null;
  languageUnavailable?: boolean;
}

export { SESSION_API, SESSION_SURFACES_API, WORKSPACE_PLUGINS_API };
export const DIRECTORY_PICKER_API = `/api/v2/${DIRECTORY_PICKER_API_CONTRACT}/directory-picker`;

const utf8Encoder = new TextEncoder();
const workspaceKeyCache = new Map<string, Promise<string>>();

export function computeWorkspaceKey({location, path}: WorkspaceCoordinates): Promise<string> {
  const raw = location.kind === "ssh" ? `ssh\0${location.target}\0${path}` : path;
  const cacheKey = location.kind === "ssh" ? raw : `local\0${path}`;
  let cached = workspaceKeyCache.get(cacheKey);
  if (!cached) {
    if (workspaceKeyCache.size >= 256) workspaceKeyCache.clear();
    cached = sha256Hex(utf8Encoder.encode(raw));
    workspaceKeyCache.set(cacheKey, cached);
  }
  return cached;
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
  review?: ReviewDecision;
  turn_id: string;
  effect_id: string;
  intent_seq: number;
  name: string;
  subcall?: ConversationSubcall;
  historical_surface?: HistoricalSurfaceSummary;
  tool_meta?: ToolIntentMeta;
  started?: boolean;
  row?:ConversationEntry;
}

type PendingTools = Map<string, Map<string, ToolIntentSummary>>;

function rememberTool(pending: PendingTools, intent: ToolIntentSummary) {
  let effects = pending.get(intent.turn_id);
  if (!effects) {
    effects = new Map();
    pending.set(intent.turn_id, effects);
  }
  effects.set(intent.effect_id, intent);
}

function takeTool(pending: PendingTools, turn: string, effect: string) {
  const effects = pending.get(turn);
  if (!effects) return;
  const intent = effects.get(effect);
  if (intent) effects.delete(effect);
  return intent;
}

function pendingToolRow(intent:ToolIntentSummary):ConversationEntry {
  return intent.row ??= {
    id:`pending-tool-${intent.intent_seq}`, role:"tool", turnId:intent.turn_id, effectId:intent.effect_id, text:"",
    intentSeq:intent.intent_seq, toolName:intent.name, toolMeta:intent.tool_meta, subcall:intent.subcall,
    review:intent.review,
    toolPhase:intent.started ? "running" : "preparing", streaming:true,
  };
}

type Claim = {type:"human"; message_id:string} | {
  type:ContextSource;
  attribution?:{source:{kind?:string; provider?:string} | null};
  source?:{domain?:{id:string};command?:string};
  outcome?:{status:string};
};

function contextSource(input: Exclude<Claim,{type:"human"}>):ContextSource {
  if (input.type === "application") {
    const source = input.attribution?.source;
    switch (source?.kind) {
      case "tool-jobs": return "job";
      case "team-message": return "team";
      case "webhook": return source.provider === "github" ? "github" : "webhook";
      case "schedule": case "plugin": return source.kind;
    }
  } else if (input.type === "completion") {
    if (input.outcome?.status === "failed") return "completion_failed";
    if (input.outcome?.status === "cancelled") return "completion_cancelled";
  } else if (input.type === "continuation") {
    if (input.source?.domain?.id === "rsi.schedule") return "schedule";
    if (input.source?.domain?.id === "rsi.goal") return "goal";
  } else if (input.type === "command" && input.source?.command === "rsi.schedule.run") return "schedule";
  return input.type;
}

type ChatFact = {kind:"fact"; fact:Record<string,unknown>} | {kind:"model_settled"; request:ModelRequest};

function appendFileLabel(text: string | undefined, file: PublishedFileRef) {
  return (text === undefined ? "" : text + "\n") + "[" + file.name + "]";
}

interface ConversationUpdate {
  kind: string;
  turnId?: string;
  sawTurnAccepted?: boolean;
  failureCode?: string;
  messageId?: string;
  settledId?: string;
  entry?: ConversationEntry;
  request?: ModelRequest;
}

// The wire can represent u64 totals beyond JavaScript's safe integer range.
function admitRequestUsage(request: ModelRequest) {
  if (request.tokens !== undefined && !readTokenCounts(request.tokens)) delete request.tokens;
}

function projectSettlement(
  request: ModelRequest,
  reply: ReturnType<typeof decodeSettledAttempt>,
  usage: TurnUsageWindow,
  settledId?: string,
): ConversationUpdate {
  const {seq, turn_id:turnId, effect_id:effectId, retry} = request;
  if (turnId) usage.settle(turnId, request.tokens);
  let entry: ConversationEntry | undefined;
  if (settledId && (reply.text || reply.reasoning)) {
    entry = {
      id:settledId, role:"assistant", turnId, effectId, factSeq:seq,
      text:reply.text, reasoning:reply.reasoning || undefined,
      ...((request.failure || reply.failed) && {isError:true}),
    };
  }
  if (retry) {
    entry ??= {id:"system-" + seq, role:"system", factSeq:seq, turnId, text:""};
    entry.notice = {kind:"retry", number:retry.number, delay_ms:retry.delay_ms, cause:request.failure!.kind};
  }
  if (entry && typeof request.timestamp_ms === "number") entry.timestampMs = request.timestamp_ms;
  return {kind:"model_attempt_settled", turnId, settledId, entry, request};
}

function projectConversationFact(
  update: ChatFact,
  turnUsage: TurnUsageWindow,
  pendingTools: PendingTools,
  live: LiveTurnReconciler,
  review?:ReviewBadge,
): ConversationUpdate {
  if (update.kind === "model_settled") {
    const {request} = update;
    const {turn_id, effect_id, purpose, settled_seq, seq} = request;
    if (typeof turn_id !== "string" || typeof effect_id !== "string" || purpose !== "conversation" || settled_seq !== seq) {
      throw Error("Invalid committed reply");
    }
    const id = assistantEntryId(turn_id, effect_id);
    const reply = live.committedMessage(id, seq);
    admitRequestUsage(request);
    return projectSettlement(request, reply, turnUsage, id);
  }
  const factWrapper = update.fact;
  const seq = factWrapper.seq as number;
  const factBody = (factWrapper.body ?? factWrapper) as Record<string, unknown>;
  const kind = String(factBody.type ?? "");
  const turnId = typeof factBody.turn_id === "string" ? factBody.turn_id : undefined;

  let entry: ConversationEntry | undefined;
  let messageId: string | undefined;
  let request: ModelRequest | undefined;
  const system = (notice: ConversationNotice): ConversationEntry => ({
    id:"system-" + seq, role:"system", factSeq:seq, turnId, notice, text:"",
  });
  let sawTurnAccepted = kind === "message_turn_accepted" || kind === "turn_accepted";
  let failureCode: string | undefined;

  if (sawTurnAccepted) {
    if (turnId) turnUsage.admit(turnId, factWrapper.timestamp_ms as number);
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
    const source = factBody.source as Claim;
    if (source.type === "human") {
      messageId = source.message_id;
      let joined: string | undefined;
      let promptText: string | undefined;
      let files: PublishedFileRef[] | undefined;
      for (const block of factBody.content as Array<Record<string, unknown>>) {
        const blockType = block?.type ?? block?.kind;
        if (blockType === "text" && typeof block.text === "string") {
          if (joined === undefined) joined = block.text;
          else {
            promptText = (promptText ?? joined) + block.text;
            joined += "\n" + block.text;
          }
        } else if (blockType === "file") {
          const file = block.file as PublishedFileRef;
          (files ??= []).push(file);
          promptText ??= joined ?? "";
          joined = appendFileLabel(joined, file);
        } else if (blockType === "reference" || blockType === "image") {
          const label = t(blockType === "image" ? "queue.image" : "queue.reference");
          joined = joined ? joined + "\n" + label : label;
        }
      }
      if (joined) {
        entry = {
          id: `user-${seq}`, messageId,
          role: "user",
          turnId,
          factSeq: seq,
          text: joined,
          ...(promptText !== undefined && {promptText}),
          ...(files && {files}),
        };
      }
    }
    else entry = system({kind:"context", source:contextSource(source)});
  } else if (kind === "step_inputs_prepared") {
    const decision = factBody.decision as {messages?:{kind:string}[]};
    if (decision.messages?.some(item => item.kind !== "claimed")) entry = system({kind:"context", source:"step_inputs"});
  } else if (kind === "step_prepared") {
    const prompt = factBody.prompt as {sections:unknown[]} | null;
    if (prompt?.sections.length) entry = system({kind:"system_prompt"});
  } else if (kind === "step_ended" && (factBody.outcome as TurnEnd).status === "max_tokens") {
    entry = system({kind:"max_tokens"});
  } else if (kind === "context_compaction_installed") {
    entry = system({kind:"compaction", summary_seq:factBody.settlement_seq as number});
  } else if (kind === "plugin_context_compacted") {
    entry = system({kind:"plugin_compaction"});
  } else if (kind === "model_intent" || kind === "model_started") {
    request = requestStage(factBody, seq, factWrapper.timestamp_ms as number);
    if (kind === "model_started" && turnId) turnUsage.start(turnId);
  } else if (kind === "manual_compaction") {
    request = requestStage(factBody, seq, factWrapper.timestamp_ms as number);
    const event = factBody.event as {stage:string; attempt?:{records:{k:string; e?:{type:string}}[]}};
    if (event.stage === "settled") {
      entry = system({kind:"compact_command"});
      if (event.attempt?.records.at(-1)?.e?.type === "failed") entry.isError = true;
    }
  } else if (kind === "model_attempt_settled" && turnId && typeof factBody.effect_id === "string") {
    const visible = factBody.purpose === "conversation";
    const decoded = decodeSettledAttempt(factBody.attempt, visible);
    const stage = requestStage(factBody, seq, factWrapper.timestamp_ms as number, decoded.usage)!;
    return projectSettlement(stage, decoded, turnUsage, visible ? assistantEntryId(turnId, factBody.effect_id) : undefined);
  } else if ((kind === "tool_intent" || kind === "tool_rejected") && turnId && typeof factBody.effect_id === "string") {
    const name = String(factBody.name ?? "tool");
    const origin = factBody.origin as ({kind:"model";effect_id:string} | ({kind:"program"} & ConversationSubcall)) | undefined;
    if (kind === "tool_rejected") {
      const rejection = factBody.rejection as {type:string;code:ReviewFailure;reason:string};
      if (rejection?.type === "auto_review") {
        entry = {id:`tool-${seq}`, role:"tool", factSeq:seq, turnId, effectId:factBody.effect_id,
          toolName:name, toolMeta:toolIntentMeta(name,factBody.arguments), isError:true,
          text:rejection.reason, review:rejection.code};
      }
    } else rememberTool(pendingTools, {
      ...(origin?.kind === "model" && review?.source === origin.effect_id && {review:review.decision}),
      turn_id: turnId,
      effect_id: factBody.effect_id,
      intent_seq: seq,
      name,
      ...(origin?.kind === "program" && {subcall: {parent_effect_id: origin.parent_effect_id, ordinal: origin.ordinal}}),
      historical_surface: name === "ui_mount" ? extractHistoricalSurfaceSummary(factBody.arguments) : undefined,
      tool_meta: toolIntentMeta(name, factBody.arguments),
    });
  } else if (kind === "tool_started" && turnId && typeof factBody.effect_id === "string") {
    const intent = pendingTools.get(turnId)?.get(factBody.effect_id);
    if (intent) {
      intent.started = true;
      intent.row = undefined;
    }
  } else if (kind === "tool_result") {
    const effectId = typeof factBody.effect_id === "string" ? factBody.effect_id : undefined;
    const intent = turnId && effectId ? takeTool(pendingTools, turnId, effectId) : undefined;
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
      intentSeq: intent?.intent_seq,
      review:intent?.review,
      toolName,
      ...(intent?.tool_meta && { toolMeta: intent.tool_meta }),
      subcall: intent?.subcall,
      historicalSurface,
      isError,
      text: "",
      toolResult: rawResult,
    };
  } else if (kind === "turn_terminal" && turnId && factBody.outcome) {
    pendingTools.delete(turnId);
    const end = factBody.outcome as TurnEnd;
    const {status} = end;
    if (status === "failed" || status === "partial_failed") {
      failureCode = end.code;
      const message = (factBody.outcome as {message?:string}).message;
      const diagnostic = message && message !== "Diagnostic withheld" ? message : undefined;
      turnUsage.finish(turnId, {status, code:failureCode, ...(diagnostic && {diagnostic})});
    } else {
      turnUsage.finish(turnId, status === "completed" ? {status, at_ms:factWrapper.timestamp_ms as number} : {status});
    }
  }

  if (entry && typeof factWrapper.timestamp_ms === "number") {
    entry.timestampMs = factWrapper.timestamp_ms;
  }
  return { sawTurnAccepted, failureCode, kind, turnId, messageId, entry, request };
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
  interrupted: boolean;
  inputHeader: Uint8Array;
  key: string;
  terminalId: string;
  attachmentId: string;
  shell: string;
  title: string | null;
  phase: TerminalPhase;
  sandbox: SandboxMode;
  hasControl: boolean;
  agentControlled: boolean;
  canHandBack: boolean;
  epoch: number;
  streamEpoch: number;
  cursor: number;
  sequence: number;
  notice: string | null;
  screen: Vt100Screen;
  serverCols: number;
  serverRows: number;
  pendingResize: { cols: number; rows: number } | null;
  controlChain: Promise<unknown>;
}

function terminalTabTitle({title, shell, screen}: ActiveTerminalBinding): string | null {
  if (title !== null) return title;
  const osc = screen.shellTitle;
  if (!osc) return null;
  const slash = Math.max(osc.lastIndexOf("/"), osc.lastIndexOf("\\"));
  if (slash >= 0) {
    const name = osc.slice(slash + 1);
    if (name === shell || name.toLowerCase() === shell + ".exe") return null;
  }
  return osc;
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
  input: {
    origin: "user"; delivery: Delivery; message_id: string; content: Array<Record<string, unknown>>;
    model: ModelSelectionWire["model"] | null; reasoning_effort: string | null; sandbox: SandboxMode | null;
  };
}

export function serializePromptWithQuotes(quotes: readonly string[], text: string): string {
  if (!quotes.length) return text;
  const prefix = quotes.map(quote => "> " + quote.replace(/\r?\n/g, "\n> ")).join("\n\n");
  const body = text.trimStart();
  if (!body) return prefix;
  const breaks = text.slice(0, text.length - body.length).replace(/[^\n]/g, "");
  return prefix + "\n\n" + breaks + body;
}

type UploadSource = Blob & {name?:string};
export type DraftFile = PublishedFileRef | DraftUpload;

type PreviewMode = "defer" | "if-room" | "visible";

interface DraftUpload {
  name: string;
  bytes: number;
  source?: UploadSource;
  error?: string;
  abort?: AbortController;
  loaded?: number;
  report?: (bytes: number) => void;
}

export function isPublished(item: DraftFile): item is PublishedFileRef {
  return "id" in item;
}

interface AttachmentPreview {
  url: string;
  /** Omitted once a submitted message can refer to the preview. */
  drafts?: Set<PublishedFileRef>;
}

const inactiveDraftReminder = 64;
const editSeparator = "\n\n";

class ComposerDraft {
  messageModel: ModelRefWire | null = null;
  text = "";
  quotes: string[] = [];
  preset: Pick<AgentPresetRow, "id" | "name" | "source"> | null = null;
  readonly media = createStore<{files: DraftFile[]; uploading: number}>({files: [], uploading: 0});
  readonly references = createStore<DraftReference[]>([]);
  submitting = 0;
  selectingPermission = false;
  creating: Promise<string | null> | null = null;
  retry: UncertainSubmission | null = null;
  uncertainCommand?: {target:string; command:string; argument:CommandArgument; files:readonly PublishedFileRef[];
    revision:CommandRevisionWire | null; requestId:string};
  error: string | null = null;

  appendEdit(text: string) {
    this.text = this.text ? this.text + editSeparator + text : text;
  }

  get hasUnsentWork() {
    const {files, uploading} = this.media.getSnapshot();
    return Boolean(this.text || this.quotes.length || files.length || uploading || this.references.getSnapshot().length ||
      this.submitting || this.retry || this.uncertainCommand);
  }

  get retained() {
    return this.hasUnsentWork || Boolean(this.preset || this.creating || this.selectingPermission);
  }
}

interface HistoryEntryWire {
  review?: ReviewDecision;
  review_failure?: ReviewFailure;
  role: ConversationEntry["role"];
  notice?: ConversationNotice;
  imported?: ImportedRow;
  turn_id?: string;
  effect_id?: string;
  subcall?: ConversationSubcall;
  fact_seq: number;
  intent_seq?: number;
  timestamp_ms?: number;
  message_id?: string;
  text: string;
  prompt_text?: string;
  files?: PublishedFileRef[];
  reasoning?: string;
  tool_name?: string;
  tool_meta?:ToolIntentMeta;
  tool_result?: Record<string, unknown>;
  historical_surface?: HistoricalSurfaceSummary;
  is_error?: boolean;
}

function historyEntry(row: HistoryEntryWire): ConversationEntry {
  const review = row.review_failure ?? row.review;
  return {
    id: row.role !== "assistant" ? `${row.role}-${row.fact_seq}`
      : row.effect_id ? assistantEntryId(row.turn_id!, row.effect_id) : `imported-${row.fact_seq}`,
    role: row.role,
    ...(row.notice && {notice:row.notice}),
    ...(row.imported && { imported:row.imported }),
    text: row.text,
    turnId: row.turn_id,
    ...(row.effect_id !== undefined && { effectId: row.effect_id }),
    ...(row.subcall !== undefined && { subcall: row.subcall }),
    factSeq: row.fact_seq,
    ...(row.intent_seq !== undefined && { intentSeq: row.intent_seq }),
    ...(row.timestamp_ms !== undefined && { timestampMs: row.timestamp_ms }),
    ...(row.prompt_text !== undefined && { promptText: row.prompt_text }),
    ...(row.files && {files:row.files}),
    ...(row.reasoning !== undefined && { reasoning: row.reasoning }),
    ...(row.tool_name !== undefined && { toolName: row.tool_name }),
    ...(review && {review}),
    ...(row.tool_meta && {toolMeta:row.tool_meta}),
    ...(row.tool_result !== undefined && { toolResult: row.tool_result }),
    ...(row.historical_surface !== undefined && { historicalSurface: row.historical_surface }),
    ...(row.is_error && { isError: true }),
  };
}

export interface TurnOutlineEntry {
  number: number;
  seq: number;
  prompt: string;
  response: string;
}

interface HistoryPageSnapshot {
  reviews?: ReviewBadge[];
  earlierTurns: number;
  inbox: InboxDisplay;
  coordinates?: WorkspaceCoordinates;
  entries: HistoryEntryWire[];
  modelRequests: readonly ModelRequest[];
  lastSettledSeq: number;
  turnUsage?: TurnUsagePage;
  isRoot: boolean;
  unmatchedToolIntents: ToolIntentSummary[];
  running: boolean;
  lastTerminalTurn?: string;
  durableSeq: number;
  durableControlSeq: number;
  hasInherited: boolean;
  before: number | null;
}

async function readHistoryPage(
  mux: MuxClient,
  sessionId: string,
  before: number | null,
  includeCoordinates = false,
  signal?: AbortSignal,
  options?: {limit:number; includeInherited:boolean},
): Promise<HistoryPageSnapshot> {
  type Reply = {
    target: string;
    coordinates?: WorkspaceCoordinates;
    has_inherited?: boolean;
    body: {
      earlier_turns?: number;
      entries: HistoryEntryWire[];
      reviews?: ReviewBadge[];
      last_settled_seq?: number;
      turn_usage?: TurnUsagePage;
      model_requests?:ModelRequest[];
      is_root: boolean;
      unmatched_tool_intents?: HistoryPageSnapshot["unmatchedToolIntents"];
      pending?: QueueSlot[];
      inbox_paused?: boolean;
      running?: boolean;
      last_terminal_turn?: string;
      durable_seq: number;
      durable_control_seq: number;
      next_before_seq?: number;
    };
  };
  const reply = await mux.call<Reply>(
    `/api/v2/${SESSION_API}/session/conversation-history/16/read`,
    {
      target: sessionId,
      input: {
        before,
        limit: options?.limit ?? (before === null ? 32 : 128),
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
    earlier_turns = 0,
    last_settled_seq = 0,
    model_requests = [],
    unmatched_tool_intents = [],
    running = false,
    last_terminal_turn,
    durable_seq,
    durable_control_seq,
    next_before_seq: nextCursor = null,
  } = reply.body;
  if (
    !Array.isArray(entries) ||
    !Number.isSafeInteger(durable_seq) ||
    durable_seq < 0 ||
    !Number.isSafeInteger(earlier_turns) || earlier_turns < 0 || earlier_turns >= (nextCursor ?? 1) ||
    !Number.isSafeInteger(last_settled_seq) || last_settled_seq < 0 || last_settled_seq > durable_seq ||
    !Number.isSafeInteger(durable_control_seq) ||
    durable_control_seq < 0 ||
    (nextCursor !== null &&
      (!Number.isSafeInteger(nextCursor) ||
        nextCursor <= 0 ||
        (before !== null && nextCursor >= before)))
  ) {
    throw new Error("Invalid session history page");
  }
  for (const request of model_requests) admitRequestUsage(request);
  return {
    coordinates: reply.coordinates,
    reviews: reply.body.reviews,
    earlierTurns: earlier_turns,
    entries,
    turnUsage: reply.body.turn_usage,
    modelRequests: model_requests,
    isRoot: reply.body.is_root === true,
    lastSettledSeq: last_settled_seq,
    unmatchedToolIntents: Array.isArray(unmatched_tool_intents) ? unmatched_tool_intents : [],
    inbox: restoredInbox(reply.body.pending, reply.body.inbox_paused ? durable_control_seq : undefined),
    running: Boolean(running),
    lastTerminalTurn: typeof last_terminal_turn === "string" ? last_terminal_turn : undefined,
    durableSeq: durable_seq,
    durableControlSeq: durable_control_seq,
    hasInherited: reply.has_inherited === true,
    before: nextCursor,
  };
}

type SessionViewState = Pick<WorkbenchModelState,
  "activeSessionId" | "draft" | "inbox" | "entries" | "modelRequests" | "liveEntries" | "historyLoaded" | "lastTerminalTurn" |
  "activeSessionRunning" | "completedThrough" | "earlierHistoryBefore" | "inheritedEntries" |
  "loadingEarlierHistory" | "responseApproval" | "approvals" | "questions" | "lastError"> & {
    archivedBy?: ConversationLabel;
    lineage?: AgentLocation;
  };

interface SessionViewStore extends ReadableStore<SessionViewState> {
  setState(update:<S extends SessionViewState>(state:S) => S):void;
}

interface PrimaryEvents {
  published(): Pick<WorkbenchModelState, "activeSummary" | "sessions"> | undefined;
  workspaceChange(turn:string):void;
  surfaces():void;
  terminal(failure?:string):void;
}

/** A view never follows changes to the workbench's main selection. */
export class SessionViewController {
  readonly targetSessionId:string;
  coordinates?:WorkspaceCoordinates;
  readonly parentSessionId?:string;
  readonly store: SessionViewStore;
  readonly usage:TurnUsageWindow;
  readonly #owner:WorkbenchController;
  readonly #pendingTools:PendingTools = new Map();
  #scope = new AbortController();
  #historyStopped = false;
  #stopObservation?: () => void;
  #liveFrame?: number;
  #liveVisible = true;
  #pendingLive?: () => void;
  #durableTurnRunning = false;
  #stopInteractions?: () => void;
  #interactionRead = 0;
  #disposed = false;
  #writable = false;
  #attaching = false;
  onDispose?: () => void;
  onUnavailable?: (id: string) => void;
  onQueueDraft?: () => void;
  isRoot = false;
  earlierTurns = 0;
  commandRevision:CommandRevisionWire | null = null;
  factSeq = 0;
  runningTurn?:string;

  constructor(owner:WorkbenchController, target:string, store: SessionViewStore, usage:TurnUsageWindow, parent?:string) {
    this.#owner = owner;
    this.targetSessionId = target;
    this.parentSessionId = parent;
    this.store = store;
    this.usage = usage;
  }

  get signal() { return this.#scope.signal; }
  get observing() { return !!this.#stopObservation && !this.#historyStopped; }
  get writable() { return this.#writable && !this.signal.aborted; }
  get archiveRoot() { return this.parentSessionId ?? this.targetSessionId; }
  updateArchive(root: ConversationLabel | null | undefined) {
    if (root === null) {
      if (this.onUnavailable) this.onUnavailable(this.targetSessionId);
      else this.dispose();
      return;
    }
    if (!root || !!root.archived === !!this.store.getSnapshot().archivedBy) return;
    this.store.setState(s => ({...s, archivedBy:root.archived ? root : undefined}));
  }
  get mux() { return this.#owner.mux; }
  get hostOwner() { return this.#owner.hostOwner; }
  get questionDrafts() { return this.#owner.questionDrafts; }
  requestHostOwner(target:string) { this.#owner.requestHostOwner(target); }

  #ratings?: WeakMap<ConversationEntry, {rating: FeedbackRating; version:number} | null>;

  feedbackFor(entry:ConversationEntry) {
    const {factSeq} = entry;
    if (!factSeq || entry.imported) return;
    const {signal, targetSessionId:target} = this;
    const remember = (reply:string, saved:SavedAnswerFeedback | null) => {
      if (reply !== target) throw Error(t("feedback.unconfirmed"));
      const head = saved && {version:saved.version, rating:saved.value.rating};
      if (!signal.aborted) (this.#ratings ??= new WeakMap()).set(entry,head);
      return head;
    };
    return {
      signal, current:() => this.#ratings?.get(entry),
      read: async () => {
        const reply = await this.mux.call<{target:string; body:SavedAnswerFeedback | null}>(
          `/api/v2/${SESSION_API}/session/message-feedback/1/read`, {target, input:factSeq}, signal);
        return remember(reply.target, reply.body);
      },
      change: async (observed:{version:number} | null, value:AnswerFeedback | null) => {
        if (signal.aborted) return null;
        const {target:reply,body} = await this.mux.call<{target:string; body:{status:"saved" | "conflict"; current:SavedAnswerFeedback | null}}>(
          `/api/v2/${SESSION_API}/session/change-message-feedback/1/mutation`,
          {target,input:{message_seq:factSeq, if_version:observed?.version ?? null, value}});
        return {status:body.status,current:remember(reply,body.current)};
      },
    };
  }

  async readMetrics(signal:AbortSignal) {
    const data = await readMetricsPage(this.mux, this.targetSessionId, signal);
    return {
      summary:summarizeMetrics(this.targetSessionId, data),
      model:data?.current_model?.availability.status === "available" ? data.current_model.selection.model : undefined,
    };
  }

  async recordedFact(seq: number, signal: AbortSignal) {
    const target = this.targetSessionId;
    const reply = await this.mux.call<{
      target:string; body:{facts:({seq:number; timestamp_ms:number; type:string} & Record<string,unknown>)[]};
    }>(`/api/v2/${SESSION_API}/session/history/12/read`, {target,input:{before:seq + 1,limit:1}},
      AbortSignal.any([signal, this.signal]));
    const source = reply.body.facts[0];
    if (reply.target !== target || source?.seq !== seq) throw new Error(t("history.unavailable"));
    return source;
  }

  observeRevision(revision:CommandRevisionWire) {
    this.commandRevision = laterRevision(this.commandRevision, revision);
  }

  acceptPage(page:HistoryPageSnapshot, running = page.running) {
    this.usage.include(page.turnUsage);
    this.coordinates = page.coordinates;
    this.isRoot = page.isRoot;
    this.earlierTurns = page.earlierTurns;
    this.factSeq = page.durableSeq;
    this.#durableTurnRunning = running;
    this.runningTurn = running ? page.entries.findLast(row => row.turn_id)?.turn_id : undefined;
    if (page.durableControlSeq) this.observeRevision({kind:"durable",control_seq:page.durableControlSeq});
    for (const intent of page.unmatchedToolIntents) rememberTool(this.#pendingTools, intent);
    return this.#withPending([]);
  }

  #withPending(rows:ConversationEntry[]) {
    if (this.#durableTurnRunning) for (const effects of this.#pendingTools.values()) {
      for (const intent of effects.values()) rows.push(pendingToolRow(intent));
    }
    return rows;
  }

  async refresh(inspected?:Subagent) {
    if (this.#disposed) return;
    if (this.signal.aborted || this.#attaching || this.store.getSnapshot().historyLoaded) {
      this.disconnect();
      this.#scope = new AbortController();
    }
    this.#attaching = true;
    const {signal, targetSessionId:id, parentSessionId:parent} = this;
    try {
      const lineage = parent && !inspected ? await this.#owner.readAgentLocation(parent,id,signal) : this.store.getSnapshot().lineage;
      if (signal.aborted) return;
      const page = await readHistoryPage(this.mux,id,null,false,signal,{limit:32,includeInherited:!parent});
      if (signal.aborted) return;
      if (page.isRoot !== !parent) throw Error(t("childChat.outsideTree"));
      this.#writable = page.isRoot || !!(inspected ?? lineage?.agent)?.continuable;
      const liveEntries = this.acceptPage(page);
      this.store.setState(s => ({...s, lineage, liveEntries, historyLoaded:true, entries:transcript(page.entries.map(historyEntry)),modelRequests:page.modelRequests,
        inbox:page.inbox, activeSessionRunning:page.running, lastTerminalTurn:page.lastTerminalTurn,
        earlierHistoryBefore:page.before ?? (page.hasInherited ? {interval:0,before:null} : null),
        lastError:s.draft.error}));
      if (signal.aborted) return;
      if (this.mux.connected) this.follow(page);
      else await this.refreshInteractions();
    } catch (error) {
      if (!signal.aborted) this.store.setState(s => ({...s,lastError:sessionErrorMessage(error)}));
    } finally {
      if (!signal.aborted) this.#attaching = false;
    }
  }

  follow(page:HistoryPageSnapshot, primary?:PrimaryEvents) {
    const {targetSessionId:target, signal} = this;
    const liveDecoder = new ModelLiveDecoder();
    const {durableSeq, durableControlSeq} = page;
    let firstInteractions = true;
    const acceptInteractions = (body:InteractionPage) => {
      if ((body.response && body.response.request.session_id !== target) ||
          body.questions.some(q => q.request.session_id !== target)) throw Error("Interaction target mismatch");
      const approvals = pending<PendingApprovalItem>(body.approvals);
      const questions = this.questionDrafts.reconcile(target, pending<PendingQuestionItem>(body.questions),
        firstInteractions ? undefined : this.store.getSnapshot().questions);
      firstInteractions = false;
      this.store.setState(s => !hasPendingInteraction(s) && !body.response && !approvals.length && !questions.length
        ? s : {...s, approvals, questions, responseApproval:body.response});
    };
    const resumeInteractions = () => {
      if (signal.aborted || !this.mux.connected || this.#stopInteractions) return;
      firstInteractions = true;
      this.#stopInteractions = this.mux.subscribe<{target:string;body:InteractionPage}>(
        `/api/v2/${SESSION_API}/session/interactions/4/stream`, {target, input:null}, {
          onItem: reply => {
            if (signal.aborted) return;
            if (reply.target !== target) throw Error("Interaction target mismatch");
            acceptInteractions(reply.body);
          },
          onError: err => {
            if (err.kind !== "disconnected") this.setError(err);
          },
          onEnd: () => this.setError(t("interaction.unavailable")),
        });
    };
    type Frame = {source:"history"; body:ChatFact | {kind:"control"; durable_control_seq:number; fact_cursor:number; record:unknown}; stopped?:false}
      | {source:"model"; body:ModelLivePage; stopped?:false}
      | {source:"interactions"; body:InteractionPage; stopped?:false}
      | {source:"history" | "model" | "interactions"; stopped:true};
    let review = page.running ? page.reviews?.at(-1) : undefined;
    const reconciler = new LiveTurnReconciler(page.lastSettledSeq);
    const flushLiveEntries = () => {
      if (signal.aborted) return;
      this.#liveFrame = undefined;
      this.#pendingLive = undefined;
      const liveEntries = this.#withPending(reconciler.visibleLiveMessages());
      this.store.setState(s => ({
        ...s, liveEntries,
        activeSessionRunning: this.#durableTurnRunning || liveEntries.length > 0,
      }));
    };
    this.#historyStopped = false;
    this.#stopObservation = this.mux.subscribe<Frame & {target:string}>(
      `/api/v2/${SESSION_API}/session/surface-observe/11/stream`,
      {target, input:{chat:{control_seq:durableControlSeq, fact_seq:durableSeq}}},
      {
        onItem: (wrapper, binary) => {
          if (signal.aborted) return;
          if (wrapper.target !== target) throw Error("Observation target mismatch");
          if (wrapper.stopped) {
            switch (wrapper.source) {
              case "model": return liveDecoder.resetForReconnect();
              case "interactions": return resumeInteractions();
              case "history":
                this.#historyStopped = true;
                this.store.setState(s => ({...s,lastError:t("history.unavailable")}));
                return;
            }
          }
          if (wrapper.source === "interactions") return acceptInteractions(wrapper.body);
          if (wrapper.source === "model") {
            const {body} = wrapper;
            if (body.session_id !== target) throw Error("Model stream target mismatch");
            if (binary.length) throw Error("Unexpected binary model data");
            if (body.purpose === "context_compaction") return;
            const snapshot = liveDecoder.push(body);
            if (!snapshot) return;
            const change = reconciler.applyLiveSnapshot(snapshot, this.factSeq);
            if (!change) return;
            if (change === "row" || typeof window === "undefined") {
              this.#cancelLiveFrame();
              flushLiveEntries();
            } else if (!this.#pendingLive) {
              this.#pendingLive = flushLiveEntries;
              if (this.#liveVisible) this.#liveFrame = window.requestAnimationFrame(flushLiveEntries);
            }
            return;
          }
          const obs = wrapper.body;
          if (obs?.kind === "control" && typeof obs.durable_control_seq === "number") {
            this.observeRevision({kind:"durable", control_seq:obs.durable_control_seq});
            const state = this.store.getSnapshot();
            const record = obs.record as {
              type:"domain_state_committed"; commit:{source:{type:string; turn_id?:string};
                updates:{snapshot:{state:{outcome?:{badge:ReviewBadge}}}}[]};
            } | {
              type:"message_accepted"; message:{message_id:string};
            } | {
              type:"message_claimed"; claimed_fact_seq:number; message_id:string;
            } | {
              type:"message_discarded"; message_id:string;
            } | undefined;
            if (record?.type === "domain_state_committed") {
              const {source,updates} = record.commit;
              if (source.type === "workspace_changes_recorded" && source.turn_id) primary?.workspaceChange(source.turn_id);
              if (source.type === "auto_review") review = updates[0]!.snapshot.state.outcome?.badge;
            }
            // Only skew across the two cursors can put the durable Human row ahead of acceptance.
            const late = record?.type === "message_accepted" && obs.fact_cursor < this.factSeq &&
              state.entries.findLastIndex(e => e.messageId === record.message.message_id) >= 0;
            const inbox = inboxControl(state.inbox, this.factSeq, late ? undefined : record);
            if (record?.type === "message_claimed" && record.claimed_fact_seq > this.factSeq) {
              this.#durableTurnRunning = true;
            }
            const running = this.#durableTurnRunning || state.activeSessionRunning;
            if (inbox !== state.inbox || running !== state.activeSessionRunning) {
              this.store.setState(s => ({...s, inbox, activeSessionRunning:running}));
            }
          } else if (obs?.kind === "fact" || obs?.kind === "model_settled") {
            const factSeq = obs.kind === "fact" ? obs.fact?.seq : obs.request.seq;
            if (typeof factSeq !== "number" || factSeq <= this.factSeq) return;
            const signals = projectConversationFact(obs, this.usage, this.#pendingTools, reconciler, review);
            if (signals.settledId || signals.kind === "turn_terminal") review = undefined;
            const published = this.factSeq ? undefined : primary?.published();
            this.factSeq = factSeq;
            const terminal = signals.kind === "turn_terminal";
            const toolChanged = signals.kind === "tool_intent" || signals.kind === "tool_started" || signals.kind === "tool_result";
            const { entry, request } = signals;
            const retired = signals.settledId !== undefined && reconciler.markDurableSettled(signals.settledId, factSeq);
            if (published || entry || request || retired || terminal || toolChanged || signals.sawTurnAccepted) {
              if (retired || toolChanged || terminal) this.#cancelLiveFrame();
              if (terminal) {
                this.#durableTurnRunning = false;
                this.runningTurn = undefined;
              } else if (signals.sawTurnAccepted) {
                this.#durableTurnRunning = true;
                this.runningTurn = signals.turnId;
              }
              this.store.setState(s => {
                const liveEntries = retired || toolChanged || terminal ? this.#withPending(reconciler.visibleLiveMessages()) : s.liveEntries;
                return {
                  ...s, ...published, liveEntries, entries:entry ? appendEntry(s.entries, entry) : s.entries,
                  inbox: signals.messageId ? removeInput(s.inbox,signals.messageId) : s.inbox,
                  modelRequests: request ? joinRequests(s.modelRequests,[request]) : s.modelRequests,
                  lastTerminalTurn: terminal ? signals.turnId : s.lastTerminalTurn,
                  completedThrough: terminal ? factSeq : s.completedThrough,
                  activeSessionRunning: this.#durableTurnRunning || liveEntries.length > 0,
                };
              });
              if (primary && (entry?.historicalSurface || terminal)) primary.surfaces();
              if (terminal) primary?.terminal(signals.failureCode);
            }
          }
        },
        onError: err => {
          if (signal.aborted) return;
          this.#stopObservation = undefined;
          liveDecoder.resetForReconnect();
          if (err.kind !== "disconnected") {
            resumeInteractions();
            this.store.setState(s => ({...s, lastError:err.message}));
          }
        },
        onEnd: () => {
          if (signal.aborted) return;
          this.#stopObservation = undefined;
          resumeInteractions();
          liveDecoder.finish();
        },
      },
    );
  }

  get partialHistory() { return typeof this.store.getSnapshot().earlierHistoryBefore === "number"; }

  async turnOutline(number:number, signal:AbortSignal) {
    const target = this.targetSessionId;
    const {body, target:source} = await this.mux.call<{target:string;body:TurnOutlineEntry}>(
      `/api/v2/${SESSION_API}/session/turn-outline/1/read`, {target,input:number},
      AbortSignal.any([this.signal, signal]));
    if (source !== target || body.number !== number || !Number.isSafeInteger(body.seq) || body.seq < number ||
        typeof body.prompt !== "string" || typeof body.response !== "string") {
      throw Error(t("history.unavailable"));
    }
    return body;
  }

  async loadThroughTurn(seq:number, signal:AbortSignal) {
    const scope = AbortSignal.any([this.signal, signal]);
    while (!scope.aborted) {
      const before = this.store.getSnapshot().earlierHistoryBefore;
      if (typeof before !== "number" || before <= seq) return true;
      await this.loadEarlierHistory(Math.min(512, before - seq), scope);
      if (before === this.store.getSnapshot().earlierHistoryBefore) return false;
    }
    return false;
  }

  async loadEarlierHistory(limit = 128, signal = this.signal): Promise<void> {
    const { activeSessionId, earlierHistoryBefore, loadingEarlierHistory } = this.store.getSnapshot();
    if (!activeSessionId || earlierHistoryBefore === null || loadingEarlierHistory) return;
    this.store.setState(s => ({ ...s, loadingEarlierHistory: true }));
    try {
      if (typeof earlierHistoryBefore === "object") {
        const target = activeSessionId;
        const cursor = earlierHistoryBefore;
        type Page = {source:string | null; messages:InheritedMessage[]; earlier:InheritedCursor | null};
        const reply = await this.mux.call<{target:typeof target; body:Page}>(
          `/api/v2/${SESSION_API}/session/inherited-history/2/read`, {target, input:cursor}, signal);
        if (signal.aborted) return;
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
          id:`inherited-${source}-${row.seq}-${row.role}`, role:row.role, text:row.text, imported:row.imported,
          reasoning:row.reasoning, isError:row.is_error, previewOnly:row.truncated,
        }));
        this.store.setState(s => ({...s, inheritedEntries:entries.concat(s.inheritedEntries),
          earlierHistoryBefore:earlier, loadingEarlierHistory:false}));
        return;
      }
      const page = await readHistoryPage(this.mux, activeSessionId, earlierHistoryBefore, false, signal, {limit, includeInherited:!this.parentSessionId});
      if (signal.aborted) {
        if (!this.signal.aborted) this.store.setState(s => ({...s,loadingEarlierHistory:false}));
        return;
      }
      this.earlierTurns = page.earlierTurns;
      this.usage.include(page.turnUsage);
      const older = page.entries.map(historyEntry);
      const intents = page.unmatchedToolIntents;
      this.store.setState(s => {
        let merged = prependEntries(older, s.entries);
        if (intents.length) {
          for (const intent of intents) rememberTool(this.#pendingTools, intent);
          let remaining = intents.length;
          for (let i = older.length; i < merged.length; i++) {
            const entry = merged.at(i)!;
            if (entry.role !== "tool" || entry.intentSeq !== undefined || !entry.turnId || !entry.effectId) continue;
            const intent = takeTool(this.#pendingTools, entry.turnId, entry.effectId);
            if (!intent) continue;
            merged = merged.with(i, {
              ...entry, toolName:intent.name, toolMeta:intent.tool_meta, intentSeq:intent.intent_seq, subcall:intent.subcall,
              historicalSurface:entry.isError ? undefined : intent.historical_surface,
              review:intent.review,
            });
            if (--remaining === 0) break;
          }
          for (const {turn_id} of intents) {
            if (this.usage.result(turn_id)?.end) this.#pendingTools.delete(turn_id);
          }
        }
        return {
          ...s,
          entries: merged,
          modelRequests: joinRequests(page.modelRequests,s.modelRequests),
          lastTerminalTurn: s.lastTerminalTurn ?? page.lastTerminalTurn,
          earlierHistoryBefore: page.before ?? (page.hasInherited ? {interval:0, before:null} : null),
          loadingEarlierHistory: false,
        };
      });
    } catch (err) {
      if (!this.signal.aborted) this.store.setState(s => ({
        ...s, loadingEarlierHistory: false,
        lastError: signal.aborted ? s.lastError : err instanceof Error ? err.message : String(err),
      }));
    }
  }

  async refreshInteractions(): Promise<void> {
    const {targetSessionId:target, signal} = this;
    const read = ++this.#interactionRead;
    const load = async <T extends {deadline_ms:number|null}>(route: string): Promise<T[] | undefined> => {
      try {
        const reply = await this.mux.call<{target:string; body: Waiting<T>[]}>(`/api/v2/${SESSION_API}/session/${route}/read`, {target, input:null}, signal);
        if (reply.target !== target) throw Error("Interaction target mismatch");
        return pending<T>(reply.body);
      } catch (err) {
        const code = err instanceof MuxCallError ? (err.detail as {code?: string} | null)?.code : undefined;
        if (code === "unauthorized" || code === "not_found") return [];
        return undefined;
      }
    };
    const [approvals, questions] = await Promise.all([
      load<PendingApprovalItem>("approvals/2"), load<PendingQuestionItem>("questions/3"),
    ]);
    if (signal.aborted || read !== this.#interactionRead || (!approvals && !questions)) return;
    if (questions?.some(q => q.session_id !== target)) return;
    const live = questions && this.questionDrafts.reconcile(target,questions);
    this.store.setState(s => ({...s, approvals: approvals ?? s.approvals, questions: live ?? s.questions}));
  }

  async #decide(operation:string, input:unknown) {
    const target = this.targetSessionId;
    const reply = await this.mux.call<{target:string;body:boolean}>(
      `/api/v2/${SESSION_API}/session/${operation}/mutation`, {target, input});
    if (reply.target !== target || typeof reply.body !== "boolean") throw Error(t("interaction.unavailable"));
    return reply.body;
  }

  async holdInteraction(input: HoldInteraction): Promise<void> {
    const {signal} = this;
    if (signal.aborted) return;
    try {
      const held = await this.#decide("hold-interaction/1",input);
      if (signal.aborted) return;
      if (!held) {
        this.store.setState(s => ({...s,lastError:t("interaction.unavailable")}));
        await this.refreshInteractions();
        return;
      }
      // HTTP-only clients receive no stream notification.
      this.store.setState(s => input.kind === "approval"
        ? {...s,approvals:s.approvals.map(a => a.id === input.id && a.subject.session_id === input.owner ? {...a,deadline_ms:null} : a)}
        : {...s,questions:s.questions.map(q => q.id === input.id ? {...q,deadline_ms:null} : q)});
    } catch (error) {
      if (!signal.aborted) this.store.setState(s => ({...s,lastError:error instanceof Error ? error.message : String(error)}));
    }
  }

  #ruleWarning?: {owner:string; digest:string; message:string};

  async answerResponse({request}:ResponseApproval, allow:boolean):Promise<boolean> {
    const {signal} = this;
    const {session_id,claim_id,source_model_effect_id} = request;
    const current = (s:SessionViewState) => s.responseApproval?.request.claim_id === claim_id &&
      s.responseApproval.request.source_model_effect_id === source_model_effect_id;
    if (signal.aborted || session_id !== this.targetSessionId || !current(this.store.getSnapshot())) return false;
    try {
      const accepted = await this.#decide("answer-response/1",{claim_id,source_model_effect_id,allow});
      if (!signal.aborted) this.store.setState(s => !current(s) ? s : {...s, responseApproval:undefined,
        lastError:accepted ? s.lastError : t("interaction.unavailable")});
      return accepted;
    } catch (error) {
      if (!signal.aborted && current(this.store.getSnapshot())) this.setError(error);
      return false;
    }
  }

  async answerApproval(item: PendingApprovalItem, approved: boolean, remember = false): Promise<boolean> {
    const {signal} = this;
    if (signal.aborted) return false;
    const owner = item.subject.session_id;
    const decision = approved ? "allow_once" : "deny";
    const digest = remember && item.review?.can_remember && this.hostOwner.getSnapshot()
      ? item.review.request_sha256 : undefined;
    const warning = this.#ruleWarning;
    try {
      const result = digest
        ? await this.#owner.answerAndRemember(this,owner,{id:item.id,decision,request_sha256:digest})
        : await this.#decide("answer-approval/1", {owner,id:item.id,decision}) ? "accepted" : "unavailable";
      const accepted = result !== "unavailable";
      if (signal.aborted) return accepted;
      const error = result === "unavailable" ? t("interaction.unavailable")
        : result === "changed" ? t("approval.changed")
        : result === "failed" ? t("approval.unsaved")
        : result === "unknown" ? t("approval.unconfirmed") : undefined;
      const resolved = result === "saved" && warning === this.#ruleWarning &&
        warning?.owner === owner && warning.digest === digest;
      if (resolved) this.#ruleWarning = undefined;
      else if (accepted && digest && error) this.#ruleWarning = {owner,digest,message:error};
      this.store.setState(s => ({
        ...s,
        approvals:s.approvals.filter(a => a.id !== item.id || a.subject.session_id !== owner
          || a.review?.request_sha256 !== item.review?.request_sha256),
        lastError:error ?? (resolved && s.lastError === warning.message ? null : s.lastError),
      }));
      return accepted;
    } catch (err) {
      if (signal.aborted) return false;
      const lastError = err instanceof Error ? err.message : String(err);
      if (digest) this.#ruleWarning = {owner,digest,message:lastError};
      this.store.setState(s => ({...s,lastError}));
      return false;
    }
  }

  async answerQuestion(questionId: string, answer: QuestionAnswer): Promise<boolean> {
    const {targetSessionId:target, signal} = this;
    if (signal.aborted || this.parentSessionId) return false;
    const question = this.store.getSnapshot().questions.find(q => q.id === questionId);
    if (!question || question.session_id !== target) return false;
    if (!answer.review && (!answer.answers.length || answer.answers.some(text => !text.trim()))) {
      this.store.setState(s => ({ ...s, lastError: t("question.incomplete") }));
      return false;
    }
    try {
      const accepted = await this.#decide("answer-question/2", {id:questionId, answer});
      this.questionDrafts.settled(target, question);
      if (!signal.aborted) this.store.setState(s => ({
        ...s,
        questions: s.questions.filter(q => q.id !== questionId || q.turn_id !== question.turn_id || q.review?.binding !== answer.review?.binding),
        lastError: accepted ? s.lastError : t("interaction.unavailable"),
      }));
      return accepted;
    } catch (err) {
      if (!signal.aborted) this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
      return false;
    }
  }

  attachFiles(files: FileList | readonly File[]) {
    if (this.writable) this.#owner.attachFiles(files, this.store.getSnapshot());
  }

  attachFile(file: UploadSource, retry?:DraftFile) {
    if (!this.writable) return Promise.resolve(null);
    return this.#owner.attachFile(file,retry,this.store.getSnapshot());
  }

  removePendingAttachment(file:DraftFile) {
    this.#owner.removePendingAttachment(file,this.store.getSnapshot().draft);
  }

  draftImageUrl(file: DraftFile, mode?: PreviewMode) {
    return this.#owner.draftImageUrl(file, mode);
  }

  discardFailedPreview(url: string) {
    this.#owner.discardFailedPreview(url);
  }

  async send() {
    const {draft} = this.store.getSnapshot();
    if (!this.writable || draft.submitting) return false;
    const {restoreText} = await this.#owner.submitPrompt(draft.text,"next_turn",this);
    return restoreText === undefined;
  }

  setError(error:unknown) {
    if (!this.signal.aborted) this.store.setState(s => ({...s,lastError:sessionErrorMessage(error)}));
  }

  async stop() {
    if (!this.runningTurn || !this.writable) return;
    await this.mux.call(`/api/v2/${SESSION_API}/session/cancel/5/mutation`, {
      target:this.targetSessionId, input:{target:{kind:"turn",id:this.runningTurn},reason:"user"},
    });
  }

  setLiveVisible(visible: boolean) {
    if (visible === this.#liveVisible) return;
    this.#liveVisible = visible;
    if (visible) this.#pendingLive?.();
    else this.#cancelLiveFrame(true);
  }

  #cancelLiveFrame(keepContent = false): void {
    if (!keepContent) this.#pendingLive = undefined;
    if (this.#liveFrame === undefined) return;
    window.cancelAnimationFrame(this.#liveFrame);
    this.#liveFrame = undefined;
  }

  disconnect() {
    if (this.signal.aborted) return;
    this.#scope.abort();
    this.#writable = false;
    this.#stopInteractions?.();
    this.#stopInteractions = undefined;
    this.#stopObservation?.();
    this.#stopObservation = undefined;
    this.#cancelLiveFrame();
    this.#pendingTools.clear();
    this.usage.clear();
    this.factSeq = 0;
    this.commandRevision = null;
    this.runningTurn = undefined;
    if (this.onDispose && !this.#disposed) this.store.setState(s => ({...s,lineage:undefined,historyLoaded:false,entries:[],modelRequests:[],
      inheritedEntries:[],liveEntries:[],responseApproval:undefined,approvals:[],questions:[],activeSessionRunning:false,inbox:emptyInbox,
      earlierHistoryBefore:null,loadingEarlierHistory:false,lastError:null}));
  }

  dispose() {
    this.#disposed = true;
    this.disconnect();
    this.onDispose?.();
    this.onDispose = undefined;
    this.onUnavailable = undefined;
  }
}

// Navigation revisions are canonical decimal u64s, including beyond Number precision.
function isNewerDirectoryRevision(next: string, current?: string | null) {
  return !current || (next.length === current.length ? next > current : next.length > current.length);
}

export class WorkbenchController {
  readonly documents = new DocumentBufferRegistry();
  readonly #deleteGuards = new Set<(session:string)=>Promise<boolean>>();
  registerBeforeSessionDeleteGuard(guard:(session:string)=>Promise<boolean>) {
    this.#deleteGuards.add(guard);
    return () => this.#deleteGuards.delete(guard);
  }
  async beforeSessionDelete(session:string) {
    for (const guard of this.#deleteGuards) if (!await guard(session)) return false;
    return true;
  }
  readonly mux: MuxClient;
  readonly questionDrafts: ReturnType<typeof questionDrafts>;
  readonly setup: SetupController;
  readonly attention: AttentionStore;
  readonly preferences: ReturnType<typeof clientPreferences>;
  readonly hostOwner = createStore<boolean | null>(null);
  readonly store = createStore<WorkbenchModelState>({
    connected: false,
    signInRequired: false,
    workspaces: [],
    activeWorkspaceId: null,
    sessions: [],
    recentNext: null,
    recentError: null,
    canArchive: false,
    activeSessionId: null,
    inbox: emptyInbox,
    historyLoaded: false,
    activeSessionRunning: false,
    viewMode: "chat",
    sessionModelSelection: null,
    sessionModelUnavailableReason: null,
    entries: [], modelRequests: [],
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
    terminalCatalog: null,
    terminalTabs: [],
    lastError: null,
  });

  #selectionSeq = 0;
  #primary?: SessionViewController;
  #pendingStreamAttach?: { run: () => void; cancel: () => void };
  readonly #sideViews = new Map<string, SessionViewController>();
  readonly #inactiveSideDrafts = new Map<string, ComposerDraft>();
  #workspacePluginRead?: AbortController;
  #workspacePluginWatch?: () => void;
  #prefillSeq = 0;
  #recentRead?: AbortController;
  #ownerRead?: AbortController;
  #reviewRead?: AbortController;
  #recordedReviewTurn?: string;
  #directory?: { readonly revision: string | null };
  #localDrafts = new Map<string, SessionSummaryItem>();
  #startingBlank = new Map<string, { presetId: string | null; attempt: Promise<string | null> }>();
  #firstWorkspaceSelection?: number;
  #workspaceRead?: { cancel: AbortController; done: Promise<void>; order?: string[] };
  #sshTargetRead?: { cancel: AbortController; done: Promise<Map<string, SshTargetChoice>>; picker?: AbortSignal };
  #stopWorkspaceObserve?: () => void;
  #workspacePublication = 0;
  onTurnFailure?: (code: string) => void;
  readonly #turnUsage = new TurnUsageWindow();
  canOfferAction(turn: string) { return !!this.#primary?.isRoot && this.#turnUsage.answered(turn); }
  get usageVersion() { return this.#turnUsage.version; }
  get primaryView() { return this.#primary; }
  get runningSince() {
    const id = this.#primary?.runningTurn;
    return id ? this.#turnUsage.result(id)?.admitted_ms : undefined;
  }
  turnUsage(turn: string) { return this.#turnUsage.complete(turn); }
  turnResult(turn: string) { return this.#turnUsage.result(turn); }
  get #observedFactSeq() { return this.#primary?.factSeq ?? 0; }
  get #commandRevision() { return this.#primary?.commandRevision ?? null; }

  #currentView() {
    const id = this.store.getSnapshot().activeSessionId;
    if (!id) return;
    if (this.#primary?.targetSessionId !== id) {
      this.#primary?.dispose();
      this.#primary = new SessionViewController(this, id, this.store, this.#turnUsage);
    }
    return this.#primary;
  }

  #stopSurfaces?: () => void;
  #stopNavigationObserve?: () => void;
  #pendingDirectoryRevision?: string;
  #terminals: ActiveTerminalBinding[] = [];
  #selectedTerminal?: ActiveTerminalBinding;
  #firstTerminal: Promise<boolean> | null = null;
  #terminalCatalogRead: Promise<TerminalCatalogView | null> | null = null;
  #terminalScreenListeners = new Map<string, () => void>();
  #terminalAttachments = Promise.resolve();
  #composerKey = "workspace:";
  #inactiveComposers = new Map<string, ComposerDraft>();
  #modelEdit = 0;
  #modelFromMeterSeq?: number;
  readonly #modelRequests = new Map<string, {
    request_id: string;
    expected_revision: CommandRevisionWire;
    selection: ModelSelectionWire;
  }>();
  #bridge: DesktopBridgeClient | null = null;
  #unsubBridgeClose: (() => void) | null = null;
  #activeDesktopExportToken: string | null = null;
  #wasDisconnected = false;
  #disposed = false;
  readonly #clientMessageTag = randomHex(8);
  #nextMessageSeq = 0;
  #activeUploads = 0;
  #waitingUploads?: Map<DraftUpload, (admitted:boolean) => void>;
  #attachmentPreviews?: Map<string | DraftUpload, AttachmentPreview>;
  #previewReaders?: Set<(expired: ReadonlySet<string>) => void>;
  #expiredPreviews?: Set<string>;
  #draftImages?: WeakMap<DraftFile, Blob>;

  constructor(mux: MuxClient = new MuxClient(), bootPreferences?: ClientPreferenceSnapshot) {
    this.mux = mux;
    this.questionDrafts = questionDrafts(mux);
    this.setup = new SetupController(mux);
    const report = (lastError: string) => this.store.setState(s => ({...s, lastError}));
    this.preferences = clientPreferences(mux, report, bootPreferences);
    this.attention = new AttentionStore(mux, report);
    this.mux.onStatusChange((connected, signInRequired) => this.#connectionChanged(connected, signInRequired));
    if (typeof window !== "undefined") window.addEventListener("pagehide", this.#leaveDocument);
  }

  #connectionChanged(connected: boolean, signInRequired = false): void {
    const prevConnected = this.store.getSnapshot().connected;
    const reconnect = connected && !prevConnected && this.#wasDisconnected;
    if (reconnect) this.#stopSshTargets();
    this.store.setState(s => ({
      ...s,
      connected,
      signInRequired,
      canArchive: connected && s.canArchive,
      workspaces: reconnect ? withSshCaptions(s.workspaces) : s.workspaces,
      responseApproval: connected ? s.responseApproval : undefined,
      liveSurfaces: connected ? s.liveSurfaces : [],
      workspacePlugins: connected ? s.workspacePlugins : [],
      mountedWorkspacePlugins: connected ? s.mountedWorkspacePlugins : [],
    }));
    if (!connected) {
      for (const side of this.#sideViews.values()) side.disconnect();
      this.#recentRead?.abort();
      this.#ownerRead?.abort();
      this.#ownerRead = undefined;
      this.hostOwner.setState(null);
      this.setup.disconnect();
      this.preferences.disconnect();
      this.attention.disconnect();
      this.#stopWorkspaceObserve?.();
      this.#stopSshTargets();
      this.#stopNavigationObserve?.();
      this.#wasDisconnected = true;
      this.#clearAttachmentPreviews();
      this.#stopWorkspacePlugins();
    } else if (!prevConnected) {
      this.preferences.connect();
      this.attention.connect();
      const { activeSessionId } = this.store.getSnapshot();
      this.#watchWorkspacePlugins();
      if (reconnect) {
        void this.#loadCatalogs();
        for (const side of this.#sideViews.values()) void side.refresh();
      }
      if (reconnect && activeSessionId) {
        void this.#attachSession(activeSessionId);
        for (const tab of this.#terminals) {
          if (tab.sessionId === activeSessionId) this.#observeTerminal(tab);
        }
      }
      this.#wasDisconnected = false;
    }
  }

  get desktopBridge() {
    return this.#bridge?.isDesktop ? this.#bridge : undefined;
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

  #workspaceDraft(id: string | null): ComposerDraft {
    const unassigned = this.#composerKey === "workspace:" ? this.store.getSnapshot().draft : undefined;
    return this.#selectComposer(`workspace:${id ?? ""}`, unassigned);
  }

  #selectComposer(key: string, inherit?: ComposerDraft): ComposerDraft {
    const current = this.store.getSnapshot().draft;
    if (key === this.#composerKey) return current;
    const saved = this.#inactiveComposers.get(key);
    const next = saved ?? inherit ?? new ComposerDraft();
    if (current !== next && current.retained) {
      this.#inactiveComposers.set(this.#composerKey, current);
    }
    if (saved) this.#inactiveComposers.delete(key);
    const drafts = this.#inactiveComposers;
    if (drafts.size >= inactiveDraftReminder) {
      // A submission or selection can finish while its composer is offscreen.
      for (const [id, draft] of drafts) if (!draft.retained) drafts.delete(id);
    }
    this.#composerKey = key;
    return next;
  }

  /** Return rescued text for the mounted editor or retain it with its own Session. */
  rescueQueueDraft(sessionId: string, text: string): string | undefined {
    const key = "session:" + sessionId;
    const state = this.store.getSnapshot();
    const active = state.activeSessionId === sessionId;
    const draft = active ? state.draft : this.#inactiveComposers.get(key) ?? new ComposerDraft();
    draft.appendEdit(text);
    if (active) return draft.text;
    this.#inactiveComposers.set(key, draft);
  }

  rescueSideQueueDraft(sessionId: string, text: string) {
    const view = this.#sideViews.get(sessionId);
    const draft = view?.store.getSnapshot().draft ?? this.#inactiveSideDrafts.get(sessionId) ?? new ComposerDraft();
    draft.appendEdit(text);
    if (view) view.onQueueDraft?.();
    else this.#inactiveSideDrafts.set(sessionId, draft);
  }

  prefillPrompt(text: string): void {
    const bounded = text.length > 65_536 ? text.slice(0, 65_536) : text;
    const seq = ++this.#prefillSeq;
    this.store.setState(s => ({
      ...s,
      composerPrefill: { seq, text: bounded },
    }));
  }

  #publishSurfaces(sessionId: string, snapshot?: SessionSurfacesSnapshotWire): void {
    if (snapshot && snapshot.session_id !== sessionId) return;
    const surfaces = Array.isArray(snapshot?.surfaces) ? snapshot.surfaces : [];
    this.store.setState(s => surfaces.length || s.liveSurfaces.length ? {...s, liveSurfaces:surfaces} : s);
  }

  async #refreshSessionSurfaces(sessionId: string, seq: number): Promise<void> {
    try {
      const snapshot = await this.mux.call<SessionSurfacesSnapshotWire>(
        `/api/v2/${SESSION_SURFACES_API}/session-surfaces/get/1/read`,
        {session_id:sessionId}, this.#primary?.signal,
      );
      if (seq === this.#selectionSeq && !this.#stopSurfaces) this.#publishSurfaces(sessionId, snapshot);
    } catch {
      // Live cards are optional on a finite connection.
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
    if (expectedWorkspaceId !== undefined && activeWorkspaceId && expectedWorkspaceId !== activeWorkspaceId) {
      throw new Error("workspace_mismatch");
    }
    return this.mux.call(
      `/api/v2/${SESSION_SURFACES_API}/session-surfaces/read-workspace-text/1/read`,
      {session_id:activeSessionId, path, expected_workspace_id:expectedWorkspaceId ?? activeWorkspaceId ?? undefined},
      this.#primary?.signal,
    );
  }

  #stopWorkspacePlugins(): void {
    const watch = this.#workspacePluginWatch;
    this.#workspacePluginWatch = undefined;
    watch?.();
    this.#workspacePluginRead?.abort();
    this.#workspacePluginRead = undefined;
  }

  #applyWorkspacePluginsSnapshot(wsId: string, snapshot?: WorkspacePluginsSnapshot): void {
    const state = this.store.getSnapshot();
    if (state.activeWorkspaceId !== wsId || (snapshot && snapshot.workspace_id !== wsId)) return;
    const supported = snapshot ? snapshot.supported_location === true : state.workspacePluginsSupported;
    const discovered = supported && Array.isArray(snapshot?.plugins) ? snapshot.plugins : [];
    if (!discovered.length && !state.workspacePlugins.length && supported === state.workspacePluginsSupported) return;
    const loaded: LoadedWorkspacePluginWire[] = [];
    for (const item of discovered) {
      const plugin = item.loaded;
      if (item.approval_state === "approved" && item.plugin_id && item.content_sha256 &&
        plugin?.workspace_id === wsId && plugin.plugin_id === item.plugin_id &&
        plugin.content_sha256 === item.content_sha256) {
        loaded.push(plugin);
      }
    }
    this.store.setState({...state, workspacePluginsSupported:supported,
      workspacePlugins:discovered, mountedWorkspacePlugins:loaded});
  }

  #watchWorkspacePlugins(): void {
    this.#clearAttachmentPreviews(this.store.getSnapshot().draft);
    this.#stopWorkspacePlugins();
    const {activeWorkspaceId: wsId, workspacePluginsSupported} = this.store.getSnapshot();
    if (!wsId || !workspacePluginsSupported) return;
    if (!this.mux.connected) {
      void this.refreshWorkspacePlugins(wsId);
      return;
    }
    const ended = () => {
      if (this.#workspacePluginWatch !== watch) return;
      this.#workspacePluginWatch = undefined;
      if (this.mux.connected) {
        this.#applyWorkspacePluginsSnapshot(wsId);
        void this.refreshWorkspacePlugins(wsId);
      }
    };
    const watch = this.mux.subscribe<WorkspacePluginsSnapshot>(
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
    this.#workspacePluginWatch = watch;
  }

  async refreshWorkspacePlugins(wsId = this.store.getSnapshot().activeWorkspaceId): Promise<void> {
    const {activeWorkspaceId, workspacePluginsSupported} = this.store.getSnapshot();
    if (!wsId || activeWorkspaceId !== wsId || !workspacePluginsSupported) return;
    this.#workspacePluginRead?.abort();
    const read = new AbortController();
    this.#workspacePluginRead = read;
    try {
      const snapshot = await this.mux.call<WorkspacePluginsSnapshot>(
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
      if (this.store.getSnapshot().activeWorkspaceId !== wsId) return false;
      this.store.setState(s => ({...s, lastError: sessionErrorMessage(err)}));
      await this.refreshWorkspacePlugins(wsId);
      return false;
    }
  }

  async graduateSurfaceToWorkspace(
    surfaceId: string,
    expectedRevision: number,
    replacePluginId?: string,
  ): Promise<GraduateSurfaceOutcome> {
    const pluginId = replacePluginId ?? surfaceId.toLowerCase().replace(/^[._-]+/, "p_").slice(0, 64).replace(/\.+$/, "");
    const {activeSessionId, activeWorkspaceId} = this.store.getSnapshot();
    if (!activeSessionId) {
      this.store.setState(s => ({...s, lastError: t("surface.noActiveSession")}));
      return {status:"error", pluginId};
    }
    const overwrite = replacePluginId !== undefined;
    try {
      const receipt = await this.mux.call<{workspace_id: string; plugin_id: string}>(
        `/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/graduate/1/mutation`,
        {session_id:activeSessionId, surface_id:surfaceId, expected_revision:expectedRevision, plugin_id:pluginId, overwrite},
      );
      if (receipt?.plugin_id !== pluginId || typeof receipt.workspace_id !== "string" || !receipt.workspace_id ||
          (activeWorkspaceId && receipt.workspace_id !== activeWorkspaceId)) {
        throw new Error(t("surface.saveUnconfirmed"));
      }
      if (!this.#workspacePluginWatch) await this.refreshWorkspacePlugins(receipt.workspace_id);
      return {status:"graduated", pluginId};
    } catch (err) {
      if (!overwrite && err instanceof MuxCallError && err.kind === "domain" &&
          (err.detail as {code?: string} | null)?.code === "already_exists") {
        return {status:"conflict_exists", pluginId};
      }
      if (this.store.getSnapshot().activeSessionId === activeSessionId) {
        this.store.setState(s => ({...s, lastError:sessionErrorMessage(err)}));
      }
      return {status:"error", pluginId};
    }
  }

  async initialize(preconnected?: MuxPreconnection): Promise<void> {
    const opening = this.mux.connect(preconnected).catch(() => {
      // HTTP fallback remains operational while WebSocket reconnects.
      this.#wasDisconnected = true;
    });
    if (!this.mux.connected) await opening;
    if (this.#disposed) return;
    if (this.mux.connected && !this.store.getSnapshot().connected) this.#connectionChanged(true);
    this.#firstWorkspaceSelection = this.#selectionSeq;
    await this.#loadCatalogs();
  }

  async #loadCatalogs() {
    const recent = this.refreshRecentSessions();
    const first = this.#firstWorkspaceSelection === undefined ? undefined : recent;
    const directory = this.mux.connected ? this.#observeWorkspaces(first) : this.refreshWorkspaces(first);
    await Promise.all([recent, directory, this.setup.refreshModelChoices()]);
  }

  refreshWorkspaces(initialSessions?: Promise<void>): Promise<void> {
    if (this.#workspaceRead) return this.#workspaceRead.done;
    const cancel = new AbortController();
    const done = this.#readWorkspaces(cancel.signal, initialSessions).finally(() => {
      if (this.#workspaceRead?.cancel === cancel) this.#workspaceRead = undefined;
    });
    this.#workspaceRead = {cancel, done};
    return done;
  }

  async #readWorkspaces(signal: AbortSignal, initialSessions?: Promise<void>): Promise<void> {
    const initial = this.store.getSnapshot().workspaces;
    try {
      let workspaces: WorkspaceItem[] = [];
      let order: string[] | undefined;
      let after: { after_order: number } | null = null;
      do {
        const page: WorkspacePage = await this.mux.call(
          `/api/v2/${WORKSPACE_API}/workspace/list/7/read`, { after, limit: 256, include_order: !after }, signal,
        );
        if (signal.aborted) return;
        if (!after) order = page.display_order;
        for (const record of page.records) workspaces.push(workspaceItem(record));
        after = page.next;
      } while (after);
      if (initialSessions && !initial.length && !workspaces.length) {
        return this.#initializeDefaultWorkspace(initialSessions, initial);
      }
      const state = this.store.getSnapshot();
      if (initial !== state.workspaces) {
        // A live inventory supersedes an HTTP read from the disconnected client.
        if (this.#stopWorkspaceObserve) return;
        const previous = new Map(initial.map(w => [w.id, w]));
        const merged = new Map(workspaces.map(w => [w.id, w]));
        for (const w of state.workspaces) {
          const prior = previous.get(w.id);
          const edited = prior && (prior.name !== w.name || prior.environmentRevision !== w.environmentRevision);
          if (!prior || edited && merged.has(w.id)) merged.set(w.id, w);
          previous.delete(w.id);
        }
        for (const removed of previous.keys()) merged.delete(removed);
        workspaces = [...merged.values()];
        order = this.#workspaceRead?.order ?? order;
      }
      this.#publishWorkspaces(order ? orderedWorkspaces(workspaces, order) : workspaces);
    } catch (error) {
      if (!signal.aborted) this.store.setState(s => ({ ...s, lastError: error instanceof Error ? error.message : String(error) }));
    }
  }

  #observeWorkspaces(initialSessions?: Promise<void>) {
    this.#workspaceRead?.cancel.abort();
    this.#workspaceRead = undefined;
    this.#stopWorkspaceObserve?.();
    return new Promise<void>(ready => {
      const initial = this.store.getSnapshot().workspaces;
      const empty = initialSessions && !initial.length ? initial : undefined;
      let rows: WorkspaceItem[] = [];
      let order: string[] | undefined;
      const stop = () => {
        if (this.#stopWorkspaceObserve !== stop) return;
        this.#stopWorkspaceObserve = undefined;
        unsubscribe();
        ready();
      };
      const failed = () => {
        if (this.#stopWorkspaceObserve !== stop) return;
        stop();
        if (this.mux.connected) this.#publishWorkspaces([]);
      };
      const unsubscribe = this.mux.subscribe<WorkspacePage & { first: boolean }>(
        `/api/v2/${WORKSPACE_API}/workspace/observe/1/stream`, {}, {
          onItem: page => {
            if (this.#stopWorkspaceObserve !== stop) return;
            if (page.first) {
              rows = [];
              order = page.display_order;
            }
            for (const record of page.records) rows.push(workspaceItem(record));
            if (page.next) return;
            const recent = initialSessions;
            initialSessions = undefined;
            if (recent && empty && !rows.length) {
              void this.#initializeDefaultWorkspace(recent, empty).finally(ready);
            } else {
              this.#publishWorkspaces(order ? orderedWorkspaces(rows, order) : rows);
              ready();
            }
            rows = [];
            order = undefined;
          },
          onError: failed,
          onEnd: failed,
        },
      );
      this.#stopWorkspaceObserve = stop;
    });
  }

  async #initializeDefaultWorkspace(initialSessions: Promise<void>, initial: WorkspaceItem[]) {
    const observer = this.#stopWorkspaceObserve;
    await initialSessions;
    // A stopped subscription also settles its first read, even without a page.
    if (observer !== this.#stopWorkspaceObserve || !this.#directory) return;
    const selection = this.#firstWorkspaceSelection;
    this.#firstWorkspaceSelection = undefined;
    const current = this.store.getSnapshot();
    if (current.sessions.length || current.activeSessionId || current.recentError ||
        current.workspaces !== initial || selection !== this.#selectionSeq) return;
    const prepared = await this.mux.call<WorkspaceRecord | null>(
      `/api/v2/${WORKSPACE_DEFAULT_API}/workspace-default/initialize/4/mutation`, {},
    ).catch(error => {
      if (error instanceof MuxCallError && error.kind === "api" &&
          (error.detail as {code?: string})?.code === "unauthorized") return null;
      if (selection === this.#selectionSeq && this.store.getSnapshot().workspaces === initial) {
        this.store.setState(s => ({...s, lastError:t("workspace.defaultFailed", {action:t("workspace.choose")})}));
      }
      return null;
    });
    if (prepared && selection === this.#selectionSeq && this.store.getSnapshot().workspaces === initial) {
      this.#publishWorkspaces([workspaceItem(prepared)]);
    }
  }

  #publishWorkspaces(workspaces: WorkspaceItem[]) {
    ++this.#workspacePublication;
    this.#firstWorkspaceSelection = undefined;
    const state = this.store.getSnapshot();
    // Captions never hold up a workspace list or a Session restore.
    if (workspaces.some(w => w.location.kind === "ssh")) {
      const names = new Map<string, string>();
      for (const row of state.workspaces) {
        if (row.location.kind === "ssh" && row.sshName) names.set(row.location.target, row.sshName);
      }
      let missing = false;
      for (const [index, row] of workspaces.entries()) {
        if (row.location.kind !== "ssh" || row.sshName) continue;
        const sshName = names.get(row.location.target);
        if (sshName) workspaces[index] = { ...row, sshName };
        else missing = true;
      }
      if (missing && !this.#sshTargetRead) void this.sshDirectoryTargets().catch(() => {});
    } else if (this.#sshTargetRead && !this.#sshTargetRead.picker) {
      this.#stopSshTargets();
    }
    if (state.activeSessionId) {
      const item = state.sessions.find(row => row.sessionId === state.activeSessionId);
      const workspace = sessionWorkspace(state, item, state.activeWorkspace, workspaces);
      this.store.setState(s => ({...s, workspaces, ...workspace}));
      if (workspace.activeWorkspaceId !== state.activeWorkspaceId) this.#watchWorkspacePlugins();
      return;
    }
    const selected = workspaces.find(w => w.id === state.activeWorkspaceId) ?? workspaces[0];
    const id = selected?.id ?? null;
    const changed = id !== state.activeWorkspaceId;
    const draft = changed ? this.#workspaceDraft(id) : state.draft;
    if (draft !== state.draft) ++this.#selectionSeq;
    this.store.setState({
      ...state, workspaces, activeWorkspaceId: id, activeWorkspace: selected, draft,
      lastError: draft === state.draft ? state.lastError : draft.error,
      ...(changed ? emptyWorkspacePlugins(selected) : {}),
    });
    if (changed) this.#watchWorkspacePlugins();
  }

  #stopSshTargets() {
    this.#sshTargetRead?.cancel.abort();
    this.#sshTargetRead = undefined;
  }

  async sshDirectoryTargets(picker?: AbortSignal) {
    picker?.throwIfAborted();
    if (!this.#sshTargetRead) {
      const cancel = new AbortController();
      const done = this.#readSshTargets(cancel.signal).finally(() => {
        if (this.#sshTargetRead?.cancel === cancel) this.#sshTargetRead = undefined;
      });
      this.#sshTargetRead = {cancel, done};
    }
    const read = this.#sshTargetRead;
    if (!picker) return read.done;
    read.picker = picker;
    const leave = () => {
      if (this.#sshTargetRead !== read || read.picker !== picker) return;
      read.picker = undefined;
      if (!this.store.getSnapshot().workspaces.some(w => w.location.kind === "ssh" && !w.sshName)) this.#stopSshTargets();
    };
    picker.addEventListener("abort", leave, {once:true});
    try { return await read.done; }
    finally { picker.removeEventListener("abort", leave); }
  }

  async #readSshTargets(signal: AbortSignal) {
    const { targets } = await this.mux.call<{ targets: {
      candidate: { target: string; name: string; endpoint: { host: string; port: number; user: string } };
      connected: boolean;
      permissions: { use_target: boolean };
    }[] }>(`/api/v2/${CONFIG_API}/ssh-targets/catalog/1/read`, {}, signal);
    signal.throwIfAborted();
    const choices = new Map<string, SshTargetChoice>();
    for (const { candidate, connected, permissions } of targets) {
      if (!permissions.use_target) continue;
      const { target, name, endpoint: { user, host, port } } = candidate;
      choices.set(target, { name, endpoint: `${user}@${host}:${port}`, connected });
    }

    function distinguish(detail: (choice: SshTargetChoice, id: string) => string) {
      const first = new Map<string, string>();
      for (const [id, choice] of choices) {
        const { name } = choice;
        const peer = first.get(name);
        if (peer === undefined) first.set(name, id);
        else {
          const other = choices.get(peer)!;
          other.name = `${name} · ${detail(other, peer)}`;
          choice.name = `${name} · ${detail(choice, id)}`;
        }
      }
      return first.size < choices.size;
    }
    if (choices.size > 1 && distinguish(choice => choice.endpoint)) distinguish((_, id) => id);

    const state = this.store.getSnapshot();
    const workspaces = withSshCaptions(state.workspaces, choices);
    if (workspaces !== state.workspaces) this.store.setState({ ...state, workspaces });
    return choices;
  }

  browseWorkspace(location: WorkspaceLocation, path: string | null, signal: AbortSignal): Promise<DirectoryListing> {
    return this.mux.call<DirectoryListing>(
      `${DIRECTORY_PICKER_API}/list/2/read`,
      { location, request: { path } },
      signal,
    );
  }

  createDirectory(location: WorkspaceLocation, parent: string, name: string) {
    return this.mux.call<CreatedDirectory>(
      `${DIRECTORY_PICKER_API}/create/2/mutation`, {location, request:{parent, name}},
    );
  }

  directoryPickerStatus(location: WorkspaceLocation, signal?: AbortSignal) {
    return this.mux.call<{ supported: boolean; allowed: boolean; native_pick?: boolean }>(
      `${DIRECTORY_PICKER_API}/status/2/read`, { location, request: null }, signal,
    );
  }

  pickNativeDirectory(signal?: AbortSignal) {
    return this.mux.call<string | null>(
      `${DIRECTORY_PICKER_API}/pick-native/1/mutation`, null, signal,
    );
  }

  get localSessionWorkspace(): string | undefined {
    const {activeSessionId, activeWorkspace} = this.store.getSnapshot();
    return activeSessionId && activeWorkspace?.location.kind === "local" ? activeWorkspace.path : undefined;
  }

  async registerWorkspace(location: WorkspaceLocation, path: string, sshName?: string, accepted?: string[]): Promise<string> {
    const owner = this.#stopWorkspaceObserve;
    const publication = this.#workspacePublication;
    const initial = this.store.getSnapshot().workspaces;
    let record = await this.mux.call<WorkspaceRecord>(
      `/api/v2/${WORKSPACE_API}/workspace/register/7/mutation`, { location, path, ...(accepted && {accepted_installation_paths:accepted}) },
    );
    const {id} = record;
    if (owner !== this.#stopWorkspaceObserve) throw Error(t("workspace.listChanged"));
    if (publication !== this.#workspacePublication) {
      if (this.store.getSnapshot().workspaces.some(w => w.id === id)) return id;
      if (initial.some(w => w.id === id)) throw Error(t("workspace.listChanged"));
      const checking = this.#workspacePublication;
      // A publication may precede this creation or already omit it after a grant change.
      try {
        record = await this.mux.call<WorkspaceRecord>(`/api/v2/${WORKSPACE_API}/workspace/get/7/read`, {id});
      } catch (error) {
        const code = error instanceof MuxCallError && (error.detail as {code?:string})?.code;
        if (code === "unknown" || code === "unauthorized") throw Error(t("workspace.listChanged"));
        throw error;
      }
      if (owner !== this.#stopWorkspaceObserve || record.id !== id) throw Error(t("workspace.listChanged"));
      if (checking !== this.#workspacePublication) {
        if (this.store.getSnapshot().workspaces.some(w => w.id === id)) return id;
        throw Error(t("workspace.listChanged"));
      }
    }
    const current = this.store.getSnapshot().workspaces;
    const index = current.findIndex(w => w.id === id);
    const workspace = workspaceItem(record, sshName ?? current[index]?.sshName);
    const workspaces = index < 0 ? [workspace, ...current] : current.with(index, workspace);
    this.store.setState(s => ({...s, workspaces}));
    return id;
  }

  async moveWorkspace(id: string, before: string | null): Promise<void> {
    const publication = this.#workspacePublication;
    const order = await this.mux.call<{ids: string[]}>(
      `/api/v2/${WORKSPACE_API}/workspace/insert_before/7/mutation`, {id, before},
    );
    if (publication === this.#workspacePublication) {
      if (this.#workspaceRead) this.#workspaceRead.order = order.ids;
      this.store.setState(s => ({...s, workspaces: orderedWorkspaces(s.workspaces, order.ids)}));
    }
  }

  checkWorkspaceFolders(id: string, folders: string[], signal: AbortSignal): Promise<{statuses: ("ok" | "missing_directory")[]; inside_installation_directory: string[]}> {
    return this.mux.call(`/api/v2/${WORKSPACE_API}/workspace/check-folders/7/read`, {id, folders}, signal);
  }

  async updateWorkspace(workspaceId: string, change: {name?: string; folders?: string[]; accepted_installation_paths?:string[]}): Promise<WorkspaceItem> {
    const publication = this.#workspacePublication;
    const record = await this.mux.call<WorkspaceRecord>(
      `/api/v2/${WORKSPACE_API}/workspace/update/7/mutation`, { id: workspaceId, ...change },
    );
    const current = this.store.getSnapshot().workspaces;
    const index = current.findIndex(w => w.id === workspaceId);
    const row = current[index];
    if (!row || record.id !== workspaceId) throw Error(t("workspace.listChanged"));
    if (publication !== this.#workspacePublication) return row;
    const workspace = workspaceItem(record, row.sshName);
    this.store.setState(s => ({
      ...s,
      workspaces: current.with(index, workspace),
      activeWorkspace: !s.activeSessionId && s.activeWorkspaceId === workspace.id ? workspace : s.activeWorkspace,
    }));
    return workspace;
  }

  async deleteWorkspace(workspaceId: string): Promise<boolean> {
    const deleted = await this.mux.call<boolean>(
      `/api/v2/${WORKSPACE_API}/workspace/delete/7/mutation`, { id: workspaceId },
    );
    this.#inactiveComposers.delete(`workspace:${workspaceId}`);
    const { workspaces } = this.store.getSnapshot();
    if (workspaces.some(item => item.id === workspaceId)) {
      this.#publishWorkspaces(workspaces.filter(item => item.id !== workspaceId));
    }
    return deleted;
  }

  hasUnsentDrafts(): boolean {
    if (this.store.getSnapshot().draft.hasUnsentWork) return true;
    for (const view of this.#sideViews.values()) if (view.store.getSnapshot().draft.hasUnsentWork) return true;
    for (const draft of this.#inactiveSideDrafts.values()) if (draft.hasUnsentWork) return true;
    for (const draft of this.#inactiveComposers.values()) if (draft.hasUnsentWork) return true;
    return false;
  }

  hasRetainedWorkspaceDraft(workspaceId: string): boolean {
    return this.#inactiveComposers.get(`workspace:${workspaceId}`)?.retained ?? false;
  }

  inactiveDraftReview() {
    const drafts = this.#inactiveComposers;
    if (drafts.size < inactiveDraftReminder) return;
    const {workspaces} = this.store.getSnapshot();
    for (const key of drafts.keys()) {
      if (key.startsWith("session:")) {
        return {count:drafts.size, open:() => this.selectSession(key.slice("session:".length))};
      }
      const id = key.slice("workspace:".length) || null;
      if (id && !workspaces.some(ws => ws.id === id)) continue;
      return {count:drafts.size, open:() => this.selectWorkspace(id, "blank")};
    }
  }

  selectWorkspace(workspaceId: string | null, conversation: "recent" | "blank" = "recent"): void {
    const snap = this.store.getSnapshot();
    const ws = snap.workspaces.find(w => w.id === workspaceId);
    if (!ws && workspaceId !== null) return;
    const matching = ws && conversation === "recent" && snap.sessions.find(s =>
      !s.draftKind && !s.archived &&
      (s.workspaceId ? s.workspaceId === ws.id : sameWorkspace(ws, s.workspaceCoordinates)),
    );
    if (matching) {
      void this.selectSession(matching.sessionId);
      return;
    }
    const wsChanged = workspaceId !== snap.activeWorkspaceId;
    this.#selectionSeq += 1;
    this.#disposeSessionStreams();
    this.#clearTerminals();
    const draft = this.#workspaceDraft(workspaceId);
    this.store.setState(s => ({
      ...s,
      activeWorkspaceId: workspaceId,
      activeWorkspace: ws,
      ...(wsChanged ? emptyWorkspacePlugins(ws) : {}),
      activeSessionId: null,
      inbox: emptyInbox,
      lastTerminalTurn: undefined, completedThrough: undefined,
      reviewStatus: "idle", reviewTurn: undefined, reviewPage: undefined, reviewFile: null, reviewFiles: [], reviewHunks: [],
      activeSummary: undefined,
      terminalCatalog: null,
      terminalTabs: [],
      draft,
      lastError: draft.error,
      historyLoaded: false,
      activeSessionRunning: false,
      sessionModelSelection: null,
      sessionModelUnavailableReason: null,
      entries: [], modelRequests: [],
      inheritedEntries: [], earlierHistoryBefore: null,
      loadingEarlierHistory: false,
      liveEntries: [],
      liveSurfaces: [],
      responseApproval:undefined,
      approvals: [],
      questions: [],
    }));
    if (wsChanged) this.#watchWorkspacePlugins();
  }

  get directorySnapshot() { return this.#directory; }

  async searchConversations(query: string, after: object | null, signal: AbortSignal, archived: boolean | null = false) {
    const page = await readConversations(this.mux, query, after, signal, archived);
    if (!signal.aborted && !this.#stopNavigationObserve) this.#directoryChanged(page.metadata_revision);
    return page;
  }

  requestHostOwner(target: string): void {
    if (this.#ownerRead || this.hostOwner.getSnapshot() !== null) return;
    const read = new AbortController();
    this.#ownerRead = read;
    void this.mux.call<{body:boolean}>(`/api/v2/${SESSION_API}/session/is-host-owner/1/read`,
      {target, input:null}, read.signal).then(reply => {
        if (!read.signal.aborted && this.hostOwner.getSnapshot() === null) this.hostOwner.setState(reply.body);
      }).catch(() => {}).finally(() => { if (this.#ownerRead === read) this.#ownerRead = undefined; });
  }

  refreshRecentSessions(page: "first" | "next" = "first", limit?: number): Promise<void> {
    if (page === "first" && limit === undefined && !this.#stopNavigationObserve && this.store.getSnapshot().connected) {
      return this.#observeRecentSessions();
    }
    return this.#readRecentSessions(page, limit);
  }

  #observeRecentSessions() {
    this.#recentRead?.abort();
    return new Promise<void>(ready => {
      let first = true;
      const stop = (fallback = false) => {
        if (this.#stopNavigationObserve !== stop) return;
        this.#stopNavigationObserve = undefined;
        unsubscribe();
        ready(fallback && this.mux.connected ? this.#readRecentSessions("first") : undefined);
      };
      const unsubscribe = observeNavigation(this.mux, page => {
        if (this.#stopNavigationObserve !== stop) return;
        if (!first && this.#directory?.revision && isNewerDirectoryRevision(this.#directory.revision, page.metadata_revision)) return;
        const applied = this.#readRecentSessions("first", undefined, page);
        if (first) ready(applied);
        first = false;
      }, () => stop(true));
      this.#stopNavigationObserve = stop;
    });
  }

  async #readRecentSessions(page: "first" | "next", limit?: number, observed?: NavigationPage): Promise<void> {
    const after = page === "next" ? this.store.getSnapshot().recentNext : null;
    if (page === "next" && (!after || this.#recentRead)) return;
    this.#recentRead?.abort();
    const read = new AbortController();
    this.#recentRead = read;
    this.#pendingDirectoryRevision = undefined;
    try {
      const pageLimit = limit ?? (page === "next" ? 256 : undefined);
      const {entries, next, metadata_revision, can_archive} = observed ?? await readConversations(
        this.mux, "", after, read.signal, false, pageLimit,
      );
      if (read.signal.aborted) return;
      // Another client can archive any open root, removing it from the
      // active page. Omission alone could just mean it is beyond the cursor.
      const {activeSessionId:active, activeWorkspace} = this.store.getSnapshot();
      const selection = this.#selectionSeq;
      let offPage: Map<string, SessionSummaryItem | null> | undefined;
      if (!after && (observed || this.#directory?.revision !== metadata_revision)) {
        let missing: Set<string> | undefined;
        if (active && (activeWorkspace?.location.kind === "ssh" || !this.#localDrafts.has(active))
          && !entries.some(entry => entry.session === active)) {
          missing = new Set([active]);
        }
        for (const buffer of this.documents.dirty) {
          if (!buffer.retired && !entries.some(entry => entry.session === buffer.target)) {
            (missing ??= new Set()).add(buffer.target);
          }
        }
        if (this.#sideViews.size) {
          missing ??= new Set();
          for (const view of this.#sideViews.values()) missing.add(view.archiveRoot);
          for (const entry of entries) missing.delete(entry.session);
        }
        if (missing?.size) {
          offPage = new Map();
          const ids = [...missing];
          for (let i = 0; i < ids.length; i += 64) {
            const exact = await readNavigationEntries(this.mux, ids.slice(i, i+64), read.signal).catch(() => []);
            if (read.signal.aborted) return;
            for (const [index, entry] of exact.entries()) {
              const id = ids[i+index];
              if (!id) break;
              if (entry === null) offPage.set(id, null);
              else if (entry?.session === id) {
                offPage.set(entry.session, navigationRow(entry, this.#observedFactSeq ? active : null));
              }
            }
          }
        }
      }
      if (this.#pendingDirectoryRevision && isNewerDirectoryRevision(this.#pendingDirectoryRevision, metadata_revision)) {
        return this.refreshRecentSessions();
      }
      this.#pendingDirectoryRevision = undefined;
      this.hostOwner.setState(can_archive === true);
      if (offPage) for (const [id,row] of offPage) if (!row && !this.deletingSessionIds.has(id)) this.documents.retire(id);
      const unavailable = active && selection === this.#selectionSeq && offPage?.get(active) === null;
      if (unavailable) {
        this.#localDrafts.delete(active);
        this.selectWorkspace(null, "blank");
      }
      // Access and first-Turn publications do not advance metadata_revision.
      if (!after) this.#directory = {revision:metadata_revision};
      else if (this.#directory?.revision !== metadata_revision) this.#directory = {revision:null};
      const rows = new Map<string, SessionSummaryItem>();
      if (after) {
        for (const item of this.store.getSnapshot().sessions) rows.set(item.sessionId, item);
      } else {
        for (const item of [...this.#localDrafts.values()].reverse()) rows.set(item.sessionId, item);
      }
      const published = this.#observedFactSeq ? this.store.getSnapshot().activeSessionId : null;
      for (const entry of entries) {
        if (this.#localDrafts.delete(entry.session)) rows.delete(entry.session);
        rows.set(entry.session, navigationRow(entry, published));
      }
      this.store.setState(s => ({...s, sessions:[...rows.values()], recentNext:next, recentError:null, canArchive:can_archive === true,
        lastError: unavailable && !this.deletingSessionIds.has(active)
          && !this.documents.dirty.some(b=>b.target===active && b.retired)
          ? t("nav.conversationUnavailable") : s.lastError,
        activeSummary:s.activeSessionId ? rows.get(s.activeSessionId) ??
          offPage?.get(s.activeSessionId) ?? s.activeSummary : undefined}));
      for (const view of this.#sideViews.values()) {
        const id = view.archiveRoot;
        view.updateArchive(rows.get(id) ?? offPage?.get(id));
      }
    } catch (error) {
      if (!read.signal.aborted) {
        if (after && this.#pendingDirectoryRevision) return this.refreshRecentSessions();
        this.#directory = undefined;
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
    if (!reload && row && this.#directory?.revision && !this.#recentRead) return {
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
    if (row.draftKind || !row.title) return false;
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
    if (!this.#stopNavigationObserve && (this.#recentRead || this.store.getSnapshot().recentNext)) {
      void this.refreshRecentSessions();
    }
  }

  async setSessionPin(session: string, pinned: boolean) {
    try {
      await changePin(this.mux, session, pinned);
    } catch (error) {
      if (error instanceof MuxCallError && error.kind === "outcome_unknown") await this.refreshRecentSessions();
      throw error;
    }
    if (!this.#stopNavigationObserve) await this.refreshRecentSessions();
  }

  readonly deletingSessionIds = new Set<string>();

  async deleteSession(session:string) {
    const pending = this.deletingSessionIds;
    if (pending.has(session) || !await this.beforeSessionDelete(session) || pending.has(session)) return;
    const discard = this.documents.dirty.filter(b => b.target === session).map(b => [b,b.revision] as const);
    pending.add(session);
    const redraw = () => this.store.setState(s => ({...s,sessions:s.sessions.slice()}));
    redraw();
    try {
      if (!await deleteConversation(this.mux,session,randomHex(16),() => this.#disposed)) return;
      for (const [buffer,revision] of discard) if (buffer.revision === revision) this.documents.release(buffer);
      this.documents.retire(session);
      const state = this.store.getSnapshot();
      if (state.activeSessionId === session) this.selectWorkspace(state.activeWorkspaceId,"blank");
    } catch (error) {
      if (!this.#disposed) this.store.setState(s => ({...s,lastError:error instanceof Error ? error.message : t("delete.unknown")}));
    } finally {
      if (!this.#disposed) await this.refreshRecentSessions();
      pending.delete(session);
      if (!this.#disposed) redraw();
    }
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
    if (uncertain || !this.#stopNavigationObserve) await this.refreshRecentSessions();
    if (uncertain) throw Error(t("archive.stopUnknown"));
    return null;
  }

  async archiveWorkspace(
    workspaceId: string,
    stopActivity = false,
  ): Promise<{ archivedCount: number } | { conflicts: ArchiveWorkspaceConflict[] }> {
    const result = await archiveWorkspaceSessions(this.mux, workspaceId, stopActivity);
    if ("conflicts" in result) return result;
    const state = this.store.getSnapshot();
    if (state.activeSessionId && state.activeWorkspaceId === workspaceId) {
      this.selectWorkspace(workspaceId, "blank");
    }
    if (!this.#stopNavigationObserve) await this.refreshRecentSessions();
    return result;
  }

  async reorderSessionInWorkspace(
    workspaceId: string,
    sessionId: string,
    beforeSessionId: string | null,
  ): Promise<boolean> {
    const outcome = await reorderWorkspaceSession(this.mux, workspaceId, sessionId, beforeSessionId);
    if (outcome !== "applied") return false;
    if (!this.#stopNavigationObserve) await this.refreshRecentSessions();
    return true;
  }

  #directoryChanged(revision: string) {
    if (!isNewerDirectoryRevision(revision, this.#pendingDirectoryRevision ?? this.#directory?.revision)) return;
    if (this.#recentRead) this.#pendingDirectoryRevision = revision;
    else void this.refreshRecentSessions();
  }

  #rememberSessionPreset(target: string, presetId: string): void {
    const local = this.#localDrafts.get(target);
    if (local && local.agentPresetId !== presetId) {
      this.#localDrafts.set(target, { ...local, agentPresetId: presetId });
    }
    this.store.setState(s => {
      const i = s.sessions.findIndex(row => row.sessionId === target);
      if (i < 0 || s.sessions[i]!.agentPresetId === presetId) return s;
      return { ...s, sessions: s.sessions.with(i, { ...s.sessions[i]!, agentPresetId: presetId }) };
    });
  }

  #isReusableBlank(
    item: SessionSummaryItem,
    workspaceId: string,
    ws: WorkspaceItem | undefined,
    requestedPreset: string | null,
    state: WorkbenchModelState,
  ): boolean {
    if (!item.draftKind || item.archived || item.isFork) return false;
    const inWorkspace = item.workspaceId
      ? item.workspaceId === workspaceId
      : Boolean(ws && sameWorkspace(ws, item.workspaceCoordinates));
    if (!inWorkspace) return false;
    if (item.sessionId === state.activeSessionId) {
      if (
        state.entries.length > 0 ||
        state.inheritedEntries.length > 0 ||
        state.liveEntries.length > 0 ||
        state.activeSessionRunning ||
        hasUnsettled(state.inbox) ||
        state.draft.submitting > 0 ||
        this.#observedFactSeq > 0
      ) {
        return false;
      }
    } else if ((this.#inactiveComposers.get(`session:${item.sessionId}`)?.submitting ?? 0) > 0) {
      return false;
    }
    return requestedPreset === null || item.agentPresetId === requestedPreset ||
      (item.draftKind === "shared" && !item.agentPresetId);
  }

  #findReusableBlank(workspaceId: string, requestedPreset: string | null): SessionSummaryItem | undefined {
    const state = this.store.getSnapshot();
    const ws = state.workspaces.find(w => w.id === workspaceId);
    if (state.activeSessionId) {
      const currentRow = state.sessions.find(row => row.sessionId === state.activeSessionId) ??
        (state.activeSummary?.draftKind ? {
          sessionId: state.activeSessionId,
          title: state.activeSummary.title,
          draftKind: state.activeSummary.draftKind,
          archived: state.activeSummary.archived,
          cwd: state.activeSummary.cwd ?? state.activeWorkspace?.path ?? "",
          workspaceId: state.activeWorkspaceId ?? undefined,
          workspaceCoordinates: state.activeWorkspace,
          agentPresetId: this.#localDrafts.get(state.activeSessionId)?.agentPresetId ?? state.draft.preset?.id,
        } : undefined);
      if (currentRow && this.#isReusableBlank(currentRow, workspaceId, ws, requestedPreset, state)) {
        return currentRow;
      }
    }
    return state.sessions.find(item => this.#isReusableBlank(item, workspaceId, ws, requestedPreset, state));
  }

  #dropExpiredDraft(sessionId: string): void {
    this.#localDrafts.delete(sessionId);
    this.#inactiveComposers.delete(`session:${sessionId}`);
    this.store.setState(s => ({
      ...s,
      sessions: s.sessions.filter(row => row.sessionId !== sessionId),
      ...(s.activeSessionId === sessionId ? { activeSessionId: null, activeSummary: undefined, lastError: null } : {}),
    }));
  }

  /**
   * Ensure a candidate reusable blank is attached and still blank on the Host.
   * Returns `true` when the request is complete (reused, superseded, or hit a non-contention failure),
   * or `false` when the candidate has already started or expired so caller can create a fresh blank.
   */
  async #reopenReusableBlank(reusable: SessionSummaryItem): Promise<boolean> {
    const state = this.store.getSnapshot();
    const alreadyAttached = reusable.sessionId === state.activeSessionId &&
      state.historyLoaded &&
      (!this.mux.connected || Boolean(this.#primary?.observing || this.#pendingStreamAttach));
    if (alreadyAttached) return true;

    const outcome = await this.#attachSession(reusable);
    if (outcome === "superseded") return true;
    if (outcome !== "attached") {
      if (domainErrorCode(outcome.error) === "not_found") {
        this.#dropExpiredDraft(reusable.sessionId);
        return false;
      }
      return true;
    }
    const after = this.store.getSnapshot();
    if (after.activeSessionId !== reusable.sessionId) return true;
    if (
      this.#observedFactSeq > 0 ||
      after.entries.length > 0 ||
      after.inheritedEntries.length > 0 ||
      after.activeSessionRunning ||
      hasUnsettled(after.inbox)
    ) {
      const labels = this.#publishedLabels(after.activeSummary);
      if (labels) this.store.setState(s => ({ ...s, ...labels }));
      if (after.inheritedEntries.length > 0) {
        this.store.setState(s => {
          const i = s.sessions.findIndex(row => row.sessionId === reusable.sessionId);
          return i < 0 ? s : { ...s, sessions: s.sessions.with(i, { ...s.sessions[i]!, isFork: true }) };
        });
      }
      return false;
    }
    return true;
  }

  async startNewSession(workspaceId: string, options?: { agentPreset?: string | null }): Promise<void> {
    const current = this.store.getSnapshot();
    const fromWindowBlank = !current.activeSessionId && current.activeWorkspaceId === workspaceId;
    const requestedPreset = options?.agentPreset !== undefined
      ? options.agentPreset
      : (fromWindowBlank ? current.draft.preset?.id ?? null : null);

    const inflight = this.#startingBlank.get(workspaceId);
    if (inflight) {
      await inflight.attempt;
      if (inflight.presetId === requestedPreset) return;
      return this.startNewSession(workspaceId, options);
    }

    const reusable = this.#findReusableBlank(workspaceId, requestedPreset ?? this.setup.presetRoster.getSnapshot()?.default ?? null);
    // Only the Host knows the effective mode of a shared blank after reload.
    const shared = reusable?.draftKind === "shared" && !reusable.agentPresetId;
    if (reusable && !shared) {
      if (reusable.sessionId !== current.activeSessionId &&
          fromWindowBlank && current.draft.retained && !current.draft.creating && !current.draft.submitting) {
        const targetKey = `session:${reusable.sessionId}`;
        if (!this.#inactiveComposers.get(targetKey)?.retained) {
          this.#inactiveComposers.set(targetKey, current.draft);
          this.#composerKey = targetKey;
        }
      }
      if (await this.#reopenReusableBlank(reusable)) return;
    }

    const latest = this.store.getSnapshot();
    if (latest.activeSessionId || latest.activeWorkspaceId !== workspaceId) {
      this.selectWorkspace(workspaceId, "blank");
    }
    const draft = this.store.getSnapshot().draft;
    if (draft.creating) {
      await draft.creating;
      return;
    }
    const attempt = this.#materializeDraft(workspaceId, draft, {agentPreset:options?.agentPreset, shared}).finally(() => {
      if (this.#startingBlank.get(workspaceId)?.attempt === attempt) {
        this.#startingBlank.delete(workspaceId);
      }
    });
    this.#startingBlank.set(workspaceId, { presetId: requestedPreset, attempt });
    const sessionId = await attempt;
    if (sessionId && this.store.getSnapshot().activeSessionId === sessionId && !draft.submitting) {
      await this.selectSession(sessionId);
    }
  }

  #materializeDraft(
    workspaceId: string | undefined,
    draft: ComposerDraft,
    request?: NewSessionRequest,
  ): Promise<string | null> {
    return draft.creating ??= this.createSession(workspaceId, undefined, draft, request)
      .finally(() => { draft.creating = null; });
  }

  async #openSharedBlank(workspace_id: string, fresh: string, agent_preset_id: string | null) {
    const header = await this.mux.call<CreatedConversation["draft"]["header"]>(
      `/api/v2/${SESSION_API}/session/workspace-conversation/1/mutation`, {workspace_id, fresh, agent_preset_id});
    const cwd = header?.creation_cwd ?? header?.coordinates?.path;
    if (!header?.session_id || !cwd || header.execution_owner != null || header.fork_origin != null || header.protection != null) {
      throw Error("Shared conversation target mismatch");
    }
    return {header, cwd, revision:undefined};
  }

  async #createDraft(wsId: string, sessionId: string, presetId: string | null, fork?: ConversationFork | null) {
    const reply = await this.mux.call<CreatedConversation>(`/api/v2/${SESSION_API}/session/create/12/mutation`, {
      workspace_id: wsId,
      session_id: sessionId,
      agent_preset_id: presetId,
      ...(fork ? { fork } : {}),
    });
    const header = reply?.draft?.header;
    const cwd = header?.creation_cwd ?? header?.coordinates?.path;
    if (reply?.creation?.workspace_id !== wsId || reply.creation.session_id !== sessionId ||
        header?.session_id !== sessionId || typeof cwd !== "string" || !cwd || header.execution_owner != null ||
        (presetId && reply.draft.revision === 0 && header.agent_preset_id !== presetId)) {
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
    return {header, cwd, revision: reply.draft.revision};
  }

  async prepareApplicationCommand(target: string, newWorkspace?: string) {
    const input = newWorkspace ? (await this.#createDraft(newWorkspace, target, null)).revision : null;
    const {body} = await this.mux.call<{body:CommandRevisionWire}>(
      `/api/v2/${SESSION_API}/session/prepare-application-commands/1/mutation`, {target, input});
    return body;
  }

  async createSession(
    workspaceIdOverride?: string,
    fork?: ConversationFork | null,
    inherit?: ComposerDraft,
    request?: NewSessionRequest,
  ): Promise<string | null> {
    const presetIdOverride = request?.agentPreset;
    const selection = this.#selectionSeq;
    const opening = this.store.getSnapshot();
    let wsId = workspaceIdOverride ?? opening.activeWorkspaceId;
    const preset = presetIdOverride === undefined && !fork && !opening.activeSessionId && wsId === opening.activeWorkspaceId
      ? opening.draft.preset : null;
    const presetId = presetIdOverride !== undefined ? presetIdOverride : (preset?.id ?? null);
    if (!wsId && !this.#stopWorkspaceObserve) {
      await this.refreshWorkspaces();
      wsId = this.store.getSnapshot().activeWorkspaceId;
    }
    if (!wsId) {
      this.store.setState(s => ({ ...s, lastError: t("composer.chooseWorkspace") }));
      return null;
    }
    const fresh = `sess_${randomHex(16)}`;
    try {
      const {header, cwd, revision} = request?.shared
        ? await this.#openSharedBlank(wsId, fresh, presetId)
        : await this.#createDraft(wsId, fresh, presetId, fork);
      const sessionId = header.session_id;
      const draftItem: SessionSummaryItem = {
        sessionId, title:null, draftKind:request?.shared ? "shared" : "local",
        ...(header.agent_preset_id ? { agentPresetId: header.agent_preset_id } : {}),
        ...(fork ? { isFork: true } : {}),
        cwd, workspaceId:wsId, workspaceCoordinates:header.coordinates,
      };
      if (!request?.shared) this.#localDrafts.set(sessionId, draftItem);
      const draft = inherit && selection === this.#selectionSeq
        ? this.#selectComposer(`session:${sessionId}`, inherit) : undefined;
      if (draft) {
        ++this.#selectionSeq;
        this.#disposeSessionStreams();
        this.#primary = new SessionViewController(this, sessionId, this.store, this.#turnUsage);
        if (revision !== undefined) this.#primary.observeRevision({kind:"draft", revision});
      }
      if (header.agent_preset_id === "chat") this.preferences.rememberChat();
      if (preset && opening.draft.preset === preset) opening.draft.preset = null;
      this.store.setState(s => ({
        ...s,
        sessions: [draftItem, ...s.sessions.filter(i => i.sessionId !== sessionId)],
        ...(draft && {
          activeSessionId:sessionId, activeWorkspace:header.coordinates,
          lastTerminalTurn:undefined, completedThrough:undefined, activeSummary:draftItem, draft,
        }),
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

  async forkThroughTurn(turnId: string, source?: Pick<SessionSummaryItem,"sessionId" | "workspaceId">,
    end = this.turnResult(turnId)?.end): Promise<string | null> {
    if (!branchable(end)) {
      this.store.setState(s => ({...s,lastError:t(end ? "view.interruptedBranch" : "fork.unavailable")}));
      return null;
    }
    const {activeSessionId, activeWorkspaceId} = this.store.getSnapshot();
    const session = source?.sessionId ?? activeSessionId;
    if (!session || !turnId) return null;
    return this.createSession(source?.workspaceId ?? activeWorkspaceId ?? undefined, {
      source_session_id: session,
      point: {kind: "through_turn", turn_id: turnId},
      turns: "all",
    });
  }

  async forkLatestTurn(source?: Pick<SessionSummaryItem,"sessionId" | "workspaceId">): Promise<string | null> {
    const current = this.store.getSnapshot();
    const session = source?.sessionId ?? current.activeSessionId;
    const attached = session === current.activeSessionId;
    const selection = this.#selectionSeq;
    try {
      if (session && (attached || source?.workspaceId)) {
        let latest = attached ? current.lastTerminalTurn : undefined;
        let end = latest ? this.turnResult(latest)?.end : undefined;
        // Inactive rows start at the tail. A long running turn can fill more than one page.
        let before = !attached ? null : typeof current.earlierHistoryBefore === "number" ? current.earlierHistoryBefore : undefined;
        while (!latest && before !== undefined) {
          const page = await readHistoryPage(this.mux, session, before, false, this.#primary?.signal,
            {limit:128, includeInherited:false});
          if (selection !== this.#selectionSeq) return null;
          latest = attached ? this.store.getSnapshot().lastTerminalTurn : undefined;
          if (latest) end = this.turnResult(latest)?.end;
          else if (page.lastTerminalTurn) {
            latest = page.lastTerminalTurn;
            end = page.turnUsage?.[latest]?.end;
          }
          before = page.before ?? undefined;
        }
        if (latest && end) return this.forkThroughTurn(latest, source, end);
      }
      throw Error(t("fork.unavailable"));
    } catch (error) {
      if (selection === this.#selectionSeq) this.store.setState(s => ({...s, lastError:sessionErrorMessage(error)}));
      return null;
    }
  }

  selectSession(selection: string | ConversationLabel): Promise<void> {
    const state = this.store.getSnapshot();
    const sessionId = typeof selection === "string" ? selection : selection.sessionId;
    if (sessionId === state.activeSessionId
      && this.mux.connected && (this.#primary?.observing || this.#pendingStreamAttach)) {
      if (typeof selection !== "string" && selection !== state.activeSummary) {
        this.store.setState(s => ({...s, activeSummary:selection}));
      }
      return Promise.resolve();
    }
    return this.#attachSession(selection).then(() => undefined);
  }

  #flushPendingStreamAttach(): void {
    const pending = this.#pendingStreamAttach;
    if (!pending) return;
    this.#pendingStreamAttach = undefined;
    pending.cancel();
    pending.run();
  }

  #publishedLabels(active: ConversationLabel | undefined) {
    if (!active?.draftKind) return;
    const {sessionId} = active;
    this.#localDrafts.delete(sessionId);
    const {sessions} = this.store.getSnapshot();
    const index = sessions.findIndex(row => row.sessionId === sessionId);
    return {
      activeSummary: {...active, draftKind:undefined},
      sessions: index < 0 ? sessions : sessions.with(index, {...sessions[index]!, draftKind:undefined}),
    };
  }

  async #attachSession(selection: string | ConversationLabel): Promise<"attached" | "superseded" | { error: unknown }> {
    const sessionId = typeof selection === "string" ? selection : selection.sessionId;
    const seq = ++this.#selectionSeq;
    this.#disposeSessionStreams();
    const view = this.#primary = new SessionViewController(this, sessionId, this.store, this.#turnUsage);

    const snap = this.store.getSnapshot();
    const sameSession = sessionId === snap.activeSessionId;
    if (!sameSession) this.#clearTerminals();
    const {sessions} = snap;
    const item = sessions.find(row => row.sessionId === sessionId);
    const coordinates = (sameSession ? snap.activeWorkspace : undefined) ?? item?.workspaceCoordinates;
    const draft = this.#selectComposer(`session:${sessionId}`);
    const bindingPending = sameSession && !snap.historyLoaded;

    const read = readHistoryPage(this.mux, sessionId, null, !coordinates, view.signal);
    const selectedLabel = typeof selection === "string"
      ? item ?? (sameSession ? snap.activeSummary : undefined)
      : selection;
    const workspace = sessionWorkspace(snap, item, coordinates);
    this.store.setState(s => ({
      ...s,
      ...workspace,
      activeSessionId: sessionId,
      activeSummary: selectedLabel,
      draft,
      lastError: sameSession ? s.lastError : draft.error,
      activeSessionRunning: bindingPending && s.activeSessionRunning,
      lastTerminalTurn: undefined, completedThrough: undefined,
      historyLoaded: false,
      inbox: bindingPending ? s.inbox : emptyInbox,
      entries: [],
      modelRequests: bindingPending ? s.modelRequests : [],
      earlierHistoryBefore: null,
      reviewStatus: "idle", reviewTurn: undefined, reviewPage: undefined, reviewFile: null, reviewFiles: [], reviewHunks: [],
      sessionModelSelection: null,
      sessionModelUnavailableReason: null,
      inheritedEntries: [], loadingEarlierHistory: false,
      liveEntries: [], liveSurfaces: [], responseApproval:undefined, approvals: [], questions: [],
      terminalCatalog: sameSession ? s.terminalCatalog : null,
      terminalTabs: sameSession ? s.terminalTabs : [],
    }));
    if (workspace.activeWorkspaceId !== snap.activeWorkspaceId) this.#watchWorkspacePlugins();

    let page: HistoryPageSnapshot;
    try {
      page = await read;
      if (seq !== this.#selectionSeq) return "superseded";
      const current = this.store.getSnapshot();
      let inbox = page.inbox;
      // The first history read may lag an in-flight local submission.
      if (bindingPending) {
        for (const input of current.inbox.admitting) {
          if (!page.entries.some(row => row.message_id === input.message_id)) {
            inbox = submitting(inbox, input.message_id, input.preview!, "admitting", input.media);
          }
        }
      }
      const running = page.running;
      const liveEntries = view.acceptPage(page, running);
      const resolved = page.coordinates && sessionWorkspace(
        current, current.sessions === sessions ? item : current.sessions.find(row => row.sessionId === sessionId), page.coordinates,
      );
      const labels = page.durableSeq ? this.#publishedLabels(current.activeSummary) : undefined;
      this.store.setState(s => ({
        ...s, ...resolved, ...labels,
        historyLoaded:true, liveEntries, entries:transcript(page.entries.map(historyEntry)), modelRequests:page.modelRequests, inbox,
        earlierHistoryBefore:page.before ?? (page.hasInherited ? {interval:0, before:null} : null),
        activeSessionRunning:running, lastTerminalTurn:page.lastTerminalTurn,
        completedThrough:page.lastTerminalTurn ? page.durableSeq : undefined,
      }));
      if (resolved && resolved.activeWorkspaceId !== current.activeWorkspaceId) this.#watchWorkspacePlugins();
    } catch (error) {
      if (seq !== this.#selectionSeq) return "superseded";
      this.store.setState(s => ({
        ...s, lastError: error instanceof Error ? error.message : String(error),
      }));
      return { error };
    }
    if (page.hasInherited && page.before === null) void view.loadEarlierHistory();

    const startLiveSubscriptions = () => {
      if (view.signal.aborted) return;
      // Publishing history lets a visible meter claim the initial model read.
      if (this.#modelFromMeterSeq !== seq) void this.refreshSessionModelAndRevision(sessionId, seq);
      if (!this.mux.connected) {
        void view.refreshInteractions();
        void this.#refreshSessionSurfaces(sessionId, seq);
        return;
      }
      view.follow(page, {
        published: () => this.#publishedLabels(this.store.getSnapshot().activeSummary),
        workspaceChange: turn => {
          const state = this.store.getSnapshot();
          if (state.reviewStatus === "loading" || this.#reviewRead) this.#recordedReviewTurn = turn;
          if (state.reviewStatus === "pending" && state.reviewPage?.turn === turn) {
            void this.loadDiffReview({kind:"open", turn:state.reviewTurn, path:state.reviewFile ?? undefined});
          }
        },
        surfaces: () => {
          this.#ensureSurfacesSubscription(sessionId, seq);
          if (!this.#stopSurfaces) void this.#refreshSessionSurfaces(sessionId, seq);
        },
        terminal: code => {
          if (code) this.onTurnFailure?.(code);
          if (this.#recentRead || !this.#touchListedSessionActivity(sessionId)) void this.refreshRecentSessions();
        },
      });
      this.#ensureSurfacesSubscription(sessionId, seq);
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
    return "attached";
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
    const ended = () => {
      if (this.#stopSurfaces !== stop) return;
      this.#stopSurfaces = undefined;
      this.#publishSurfaces(sessionId);
    };
    const stop = this.mux.subscribe<SessionSurfacesSnapshotWire>(
      `/api/v2/${SESSION_SURFACES_API}/session-surfaces/observe/1/stream`,
      {session_id:sessionId},
      {
        onItem: snapshot => {
          if (this.#stopSurfaces === stop) this.#publishSurfaces(sessionId, snapshot);
        },
        onError: ended,
        onEnd: ended,
      },
    );
    this.#stopSurfaces = stop;
  }

  async loadEarlierHistory(): Promise<void> {
    await this.#primary?.loadEarlierHistory();
  }

  async refreshInteractions(target:string):Promise<void> {
    if (this.store.getSnapshot().activeSessionId === target) await this.#currentView()?.refreshInteractions();
  }

  async holdInteraction(input: HoldInteraction): Promise<void> {
    await this.#currentView()?.holdInteraction(input);
  }

  async answerAndRemember(source:SessionViewController, target:string,
    answer:{id:string; decision:"allow_once"|"deny"; request_sha256:string}) {
    const owner = source.targetSessionId === target ? source : this.#sideViews.get(target);
    const revision = owner?.commandRevision?.kind === "durable" ? owner.commandRevision
      : (await this.listSessionCommands(target)).revision;
    if (revision?.kind !== "durable") throw new Error(t("approval.noRevision"));
    const request_id = `cmd_${this.#clientMessageTag}_${++this.#nextMessageSeq}`;
    const input = {...answer,request_id,control_seq:revision.control_seq};
    type Result = {status:"unavailable"|"changed"|"failed"|"unknown"} | {status:"saved"; control_seq:number};
    let result:Result | undefined;
    try {
      const reply = await this.mux.call<{target:string;body:Result}>(
        `/api/v2/${SESSION_API}/session/answer-and-remember/1/mutation`, {target,input});
      if (reply.target === target) result = reply.body;
    } catch (error) {
      if (!uncertainCommandOutcome(error)) throw error;
    }
    if (result?.status === "unavailable" || result?.status === "changed" || result?.status === "failed") return result.status;
    const successor = revision.control_seq + 1;
    if (result?.status !== "saved" || result.control_seq !== successor) {
      const receipt = await readCommandReceipt(this.mux,target,request_id,"rsi.permission.remember");
      if (receipt?.outcome?.kind !== "committed" || receipt.outcome.control_seq !== successor) {
        if (result?.status === "unknown") return "unknown";
        throw new Error(t("approval.lost"));
      }
    }
    owner?.observeRevision({kind:"durable",control_seq:successor});
    return "saved";
  }

  answerResponse(item:ResponseApproval, allow:boolean) {
    return this.#currentView()?.answerResponse(item, allow) ?? Promise.resolve(false);
  }

  answerApproval(item: PendingApprovalItem, approved: boolean, remember = false): Promise<boolean> {
    return this.#currentView()?.answerApproval(item, approved, remember) ?? Promise.resolve(false);
  }

  answerQuestion(questionId: string, answer: QuestionAnswer): Promise<boolean> {
    return this.#currentView()?.answerQuestion(questionId, answer) ?? Promise.resolve(false);
  }

  async submitPrompt(text: string, delivery: Delivery = "next_turn", side?: SessionViewController): Promise<{ restoreText?: string }> {
    const snap = (side?.store ?? this.store).getSnapshot();
    if (!side) this.#flushPendingStreamAttach();
    const draft = snap.draft;
    const {quotes} = draft;
    const hasText = quotes.length > 0 || /\S/.test(text);
    const {files: attachments, uploading} = draft.media.getSnapshot();
    const references = draft.references.getSnapshot();
    if (uploading || !attachments.every(isPublished) || !referencesReady(references)) return {restoreText: text};
    if (!hasText && attachments.length === 0 && references.length === 0) return {};

    draft.submitting++;
    if (quotes.length) draft.quotes = [];
    if (attachments.length) draft.media.setState(s => ({...s, files: []}));
    if (references.length) draft.references.setState([]);
    try {
      const prompt = serializePromptWithQuotes(quotes, text);
      if (await this.#submitDraft(snap, prompt, hasText, attachments, references, delivery, side)) return {};
      if (!draft.text) draft.text = text;
      if (quotes.length) draft.quotes = draft.quotes.length ? quotes.concat(draft.quotes) : quotes;
      if (attachments.length) draft.media.setState(s => ({...s, files:[...attachments, ...s.files]}));
      if (references.length) draft.references.setState(current => {
        if (!current.length) return references;
        const previous = references.filter(ref => !current.some(item => item.sourceSessionId === ref.sourceSessionId));
        return previous.concat(current);
      });
      return {restoreText:text};
    } finally {
      draft.submitting--;
      if (side) {
        // The pane can be closed and reopened while the Host processes this reply.
        const current = this.#sideViews.get(side.targetSessionId);
        if (current) current.store.setState(s => ({
          ...s, lastError:draft.error ?? (s.lastError === snap.lastError ? null : s.lastError),
        }));
        else if (!draft.retained) this.#inactiveSideDrafts.delete(side.targetSessionId);
      }
    }
  }

  #userMessage(retry: UncertainSubmission | null, override: ModelSelectionWire | null, delivery: Delivery,
    text: string, hasText: boolean, attachments: PublishedFileRef[], references: DraftReference[]): UncertainSubmission {
    const refStart = Number(hasText) + attachments.length;
    const sameMessage = retry && retry.input.content.length === refStart + references.length &&
      references.every((ref, i) => ref.raw === retry.input.content[refStart + i]!.reference) &&
      retry.text === text && retry.files.length === attachments.length &&
      retry.files.every((file, i) => {
        const current = attachments[i]!;
        return file === current || (file.id === current.id && file.name === current.name && file.bytes === current.bytes);
      });
    if (sameMessage) return retry;
    const content: Array<Record<string, unknown>> = [];
    if (hasText) content.push({kind:"text", text});
    for (const file of attachments) content.push({kind:"file", file});
    for (const ref of references) content.push({kind:"reference", reference: ref.raw});
    const input: UncertainSubmission["input"] = {
      origin: "user", delivery, message_id: `msg_${this.#clientMessageTag}_${++this.#nextMessageSeq}`, content,
      model: override?.model ?? null, reasoning_effort: override?.reasoning_effort ?? null,
      sandbox: null,
    };
    return {text, files:attachments, input};
  }

  async #sendUserMessage(target: string, draft: Pick<ComposerDraft, "retry" | "error">, message: UncertainSubmission) {
    const {input} = message;
    const messageId = input.message_id;
    draft.retry = null;
    draft.error = null;
    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/submit/8/mutation`, {
        target,
        input,
      });
      return "accepted";
    } catch (err) {
      if (err instanceof MuxCallError && (err.kind === "outcome_unknown" ||
        domainErrorCode(err) === "message_outcome_unknown")) {
        const status = await this.mux.call<{body: {session_id: string; message_id: string} | null}>(
          `/api/v2/${SESSION_API}/session/message-status/4/read`, {target, input:messageId},
        ).catch(() => null);
        if (status?.body?.message_id === messageId && status.body.session_id === target) {
          return "reconciled";
        }
        draft.retry = message;
      }

      draft.error = err instanceof Error ? err.message : String(err);
      return "failed";
    }
  }

  async #submitDraft(
    snap: SessionViewState & {activeWorkspaceId?:string | null},
    text: string,
    hasText: boolean,
    attachments: PublishedFileRef[],
    references: DraftReference[],
    delivery: Delivery,
    side?: SessionViewController,
  ): Promise<boolean> {
    const draft = snap.draft;
    let { activeSessionId, historyLoaded } = snap;
    if (!activeSessionId) {
      activeSessionId = await this.#materializeDraft(snap.activeWorkspaceId ?? undefined, draft);
      const current = this.store.getSnapshot();
      if (!activeSessionId || current.draft !== draft || current.activeSessionId !== activeSessionId) {
        return false;
      }
      historyLoaded = current.historyLoaded;
    }
    const signal = (side ?? this.#primary)?.signal;
    const selected = () => !signal?.aborted && (side || this.store.getSnapshot().activeSessionId === activeSessionId);
    const store: SessionViewStore = side?.store ?? this.store;
    const override = draft.messageModel && {model:draft.messageModel, reasoning_effort:null};
    if (attachments.length) this.#prepareSubmittedPreviews(attachments);
    const message = this.#userMessage(draft.retry, override, delivery, text, hasText, attachments, references);
    if (message === draft.retry && hasUnsettled(snap.inbox)) return false;
    const messageId = message.input.message_id;
    if (selected()) {
      let preview = hasText ? text : references.map(r => "@" + r.label).join(" ");
      const media = attachments.length ? {files:attachments, promptText:preview} : undefined;
      for (const file of attachments) preview = appendFileLabel(preview || undefined, file);
      store.setState(s => {
        const place = s.activeSessionRunning || hasUnsettled(s.inbox)
          ? message.input.delivery === "steer" ? "steering" : "queue" : "admitting";
        return {...s, inbox:submitting(s.inbox, messageId, preview, place, media)};
      });
    }

    const firstTurn = !snap.activeSessionId || !!this.store.getSnapshot().activeSummary?.draftKind;
    const result = await this.#sendUserMessage(activeSessionId, draft, message);
    if (result !== "failed") {
      const reload = !historyLoaded || result === "reconciled";
      if (attachments.length) this.#retainSubmittedPreviews(attachments);
      draft.messageModel = null;
      if (side) {
        // The reply is read-only during a send, but an edit can return to its draft.
        if (text) draft.text = draft.text.slice(text.length + editSeparator.length);
        if (reload && selected()) await side.refresh();
        return true;
      }
      if (selected()) {
        if (reload) await this.#attachSession(activeSessionId);
        else this.#ensureSurfacesSubscription(activeSessionId, this.#selectionSeq);
      }
      // The directory stream publishes the first Turn after it actually starts.
      if (firstTurn && this.#stopNavigationObserve && result === "accepted") return true;
      if (reload || this.#recentRead || !this.#touchListedSessionActivity(activeSessionId)) {
        void this.refreshRecentSessions();
      }
      return true;
    }
    if (selected()) {
      store.setState(s => ({
        ...s,
        inbox: removeInput(s.inbox, messageId),
        lastError: draft.error,
      }));
      if (!side && !historyLoaded && this.mux.connected) await this.#attachSession(activeSessionId);
    }
    return false;
  }

  openSessionView(parentSessionId: string | undefined, target: string | Subagent, onUnavailable?: (id:string) => void,
    tree?: SubagentCatalog["byParent"]) {
    const id = typeof target === "string" ? target : target.sessionId;
    const draft = this.#inactiveSideDrafts.get(id) ?? new ComposerDraft();
    this.#inactiveSideDrafts.delete(id);
    const store = createStore<SessionViewState>({
      activeSessionId:id, draft, inbox:emptyInbox, historyLoaded:false,
      lineage:parentSessionId && tree && typeof target !== "string" ? {root:parentSessionId,agent:target,tree} : undefined,
      entries:[], modelRequests:[], inheritedEntries:[], earlierHistoryBefore:null, loadingEarlierHistory:false,
      liveEntries:[], responseApproval:undefined, approvals:[], questions:[], activeSessionRunning:false, lastError:null,
    });
    const view = new SessionViewController(this, id, store, new TurnUsageWindow(), parentSessionId);
    view.onUnavailable = onUnavailable;
    this.#sideViews.set(id,view);
    const state = this.store.getSnapshot();
    if (state.activeSummary?.sessionId === view.archiveRoot) view.updateArchive(state.activeSummary);
    view.onDispose = () => {
      this.#sideViews.delete(id);
      if (draft.retained || draft.messageModel) this.#inactiveSideDrafts.set(id,draft);
    };
    void view.refresh(typeof target === "string" ? undefined : target);
    return view;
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

  attachFiles(sources: FileList | readonly File[], view: SessionViewState = this.store.getSnapshot()) {
    if (!sources.length) return;
    const {media} = view.draft;
    const state = media.getSnapshot();
    const files = state.files.slice();
    let uploading = state.uploading;
    let identity;
    for (const file of sources) {
      const pending = this.#pendingFile(file);
      files.push(pending);
      if (!pending.abort) continue;
      identity ??= this.#uploadIdentity();
      void this.#publishFile(file, pending, view, identity);
      uploading++;
    }
    media.setState({files, uploading});
  }

  attachFile(file: UploadSource, retry?: DraftFile, view: SessionViewState = this.store.getSnapshot()) {
    const {media} = view.draft;
    const {files, uploading} = media.getSnapshot();
    const index = retry ? files.indexOf(retry) : files.length;
    if (index < 0) return Promise.resolve(null);
    const pending = this.#pendingFile(file);
    const task = pending.abort ? this.#publishFile(file, pending, view) : Promise.resolve(null);
    media.setState({files:files.toSpliced(index, retry ? 1 : 0, pending), uploading:uploading + Number(!!pending.abort)});
    return task;
  }

  #pendingFile(file: UploadSource): DraftUpload {
    const name = file.name || "attachment.bin";
    if (file.size > MAXIMUM_STREAMING_FILE_BYTES) return {name, bytes:file.size, error:t("composer.uploadLimit")};
    const pending = {name, bytes:file.size, abort:new AbortController()};
    if (file.type.startsWith("image/") || /\.(png|jpe?g|gif|webp|svg|bmp|avif)$/i.test(name)) {
      (this.#draftImages ??= new WeakMap()).set(pending, file);
    }
    return pending;
  }

  #uploadIdentity() {
    return this.mux.peekBootstrapIdentity?.() ?? this.mux.bootstrapIdentity();
  }

  async #publishFile(file: UploadSource, pending: DraftUpload, {draft, activeSessionId}: SessionViewState,
      identity = this.#uploadIdentity()): Promise<PublishedFileRef | null> {
    const {signal} = pending.abort!;
    let result: DraftFile;
    try {
      const target = identity instanceof Promise ? await identity : identity;
      if (signal.aborted || this.#disposed) return null;
      if (this.#activeUploads < DEVICE_STREAMING_UPLOAD_SLOTS) this.#activeUploads++;
      else {
        const waiting = this.#waitingUploads ??= new Map();
        const admitted = await new Promise<boolean>(resolve => waiting.set(pending, resolve));
        if (!admitted || this.#disposed) return null;
      }
      try {
        result = await publishFileAttachment(file, target, activeSessionId, signal, bytes => {
          pending.loaded = bytes;
          pending.report?.(bytes);
        });
      } finally {
        if (this.#waitingUploads?.size) {
          const [next, resume] = this.#waitingUploads.entries().next().value!;
          this.#waitingUploads.delete(next);
          resume(true);
        } else this.#activeUploads--;
      }
    } catch (err) {
      result = {
        name:pending.name, bytes:file.size, error:err instanceof Error ? err.message : String(err),
        source:err instanceof AttachmentRefused ? undefined : file,
      };
    }
    if (signal.aborted) return null;
    const receipt = isPublished(result) ? result : undefined;
    this.#settleUploadPreview(pending, receipt);
    const {files, uploading} = draft.media.getSnapshot();
    draft.media.setState({files:files.with(files.indexOf(pending), result), uploading:uploading - 1});
    return receipt ?? null;
  }

  #settleUploadPreview(pending: DraftUpload, receipt?: PublishedFileRef) {
    const images = this.#draftImages;
    if (!images) return;
    const source = images.get(pending);
    if (!source) return;
    images.delete(pending);
    const previews = this.#attachmentPreviews;
    const local = previews?.get(pending);
    if (local) previews!.delete(pending);
    if (receipt) {
      images.set(receipt, source);
      const shared = previews?.get(receipt.id);
      if (shared) {
        shared.drafts?.add(receipt);
      } else if (local) {
        local.drafts = new Set([receipt]);
        previews!.set(receipt.id, local);
        return;
      }
    }
    if (local) URL.revokeObjectURL(local.url);
  }

  removePendingAttachment(file: DraftFile, draft = this.store.getSnapshot().draft): void {
    const {media} = draft;
    const state = media.getSnapshot();
    const index = state.files.indexOf(file);
    if (index < 0) return;
    if (!isPublished(file)) {
      file.abort?.abort();
      this.#waitingUploads?.get(file)?.(false);
      this.#waitingUploads?.delete(file);
      this.#settleUploadPreview(file);
      media.setState({files:state.files.toSpliced(index, 1), uploading:state.uploading - Number(!!file.abort)});
      return;
    }
    this.#draftImages?.delete(file);
    const preview = this.#attachmentPreviews?.get(file.id);
    if (preview?.drafts?.delete(file) && !preview.drafts.size) {
      this.#dropAttachmentPreview(file.id, preview);
    }
    media.setState({...state,files:state.files.toSpliced(index, 1)});
  }

  #prepareSubmittedPreviews(files: readonly PublishedFileRef[]) {
    if (!this.#draftImages) return;
    for (const file of files) {
      if (this.#draftImages.has(file)) this.draftImageUrl(file, "if-room");
    }
  }

  #retainSubmittedPreviews(files: readonly PublishedFileRef[]) {
    for (const file of files) {
      this.#draftImages?.delete(file);
      const preview = this.#attachmentPreviews?.get(file.id);
      if (preview?.drafts?.has(file)) preview.drafts = undefined;
    }
  }

  getAttachmentPreviewUrl(fileId: string): string | null {
    return this.#attachmentPreviews?.get(fileId)?.url ?? null;
  }

  discardFailedPreview(url: string) {
    if (!this.#attachmentPreviews) return;
    for (const [key, preview] of this.#attachmentPreviews) {
      if (preview.url !== url) continue;
      if (typeof key !== "string") this.#draftImages?.delete(key);
      if (preview.drafts) for (const file of preview.drafts) this.#draftImages?.delete(file);
      this.#dropAttachmentPreview(key, preview);
      return;
    }
  }

  onAttachmentPreviewRelease(refresh: (expired: ReadonlySet<string>) => void) {
    const readers = this.#previewReaders ??= new Set();
    readers.add(refresh);
    return () => readers.delete(refresh);
  }

  #dropAttachmentPreview(key: string | DraftUpload, preview: AttachmentPreview) {
    this.#attachmentPreviews!.delete(key);
    URL.revokeObjectURL(preview.url);
    const readers = this.#previewReaders;
    if (typeof key !== "string" || !readers?.size) return;
    // A disconnect or one scroll can retire many images from the same gallery.
    if (!this.#expiredPreviews) {
      const expired = this.#expiredPreviews = new Set<string>();
      queueMicrotask(() => {
        this.#expiredPreviews = undefined;
        for (const refresh of readers) refresh(expired);
      });
    }
    this.#expiredPreviews.add(preview.url);
  }

  /** null for no local image, undefined for a thumbnail waiting for visibility. */
  draftImageUrl(file: DraftFile, mode: PreviewMode = "visible"): string | null | undefined {
    const published = isPublished(file);
    const key = published ? file.id : file;
    const preview = this.#attachmentPreviews?.get(key);
    if (mode === "defer") return preview || this.#draftImages?.has(file) ? undefined : null;
    if (preview) {
      if (published) preview.drafts?.add(file);
      return preview.url;
    }
    const source = this.#draftImages?.get(file);
    if (!source) return null;
    const previews = this.#attachmentPreviews ??= new Map();
    if (previews.size >= 64) {
      if (mode === "if-room") return undefined;
      const [id, oldest] = previews.entries().next().value!;
      this.#dropAttachmentPreview(id, oldest);
    }
    const url = URL.createObjectURL(source);
    previews.set(key, {url, drafts:published ? new Set([file]) : undefined});
    return url;
  }

  #clearAttachmentPreviews(keep?: ComposerDraft): void {
    if (!keep) this.#draftImages = undefined;
    const previews = this.#attachmentPreviews;
    if (!previews) return;
    const files = keep?.media.getSnapshot().files;
    for (const [id, preview] of previews) {
      if (files?.some(file => (isPublished(file) ? file.id : file) === id)) continue;
      this.#dropAttachmentPreview(id, preview);
    }
    if (!previews.size) this.#attachmentPreviews = undefined;
  }

  async captureSessionReference(sourceSessionId: string, label: string): Promise<void> {
    const {draft, activeSessionId, activeWorkspaceId} = this.store.getSnapshot();
    const sources = draft.references.getSnapshot();
    if (activeSessionId === sourceSessionId || !canReference(sources,sourceSessionId)) return;
    const pending = new AbortController();
    const choice = {sourceSessionId, label, pending};
    draft.references.setState([...sources, choice]);
    let captured: DraftReference | undefined;
    try {
      const target = activeSessionId ?? await this.#materializeDraft(activeWorkspaceId ?? undefined, draft);
      if (!target || pending.signal.aborted) return;
      // A workspace draft is bound to the new Session only while it remains selected.
      if (!activeSessionId && this.store.getSnapshot().activeSessionId !== target) return;
      const {target: returned, body} = await this.mux.call<{target: string; body: CapturedReference}>(
        `/api/v2/${SESSION_API}/session/reference-capture/1/read`,
        {target, input: {session_id: sourceSessionId}}, pending.signal,
      );
      const metadata = body?.metadata;
      if (returned !== target || metadata?.target?.session_id !== target ||
          metadata.source?.kind !== "native" || metadata.source.binding?.session_id !== sourceSessionId ||
          metadata.capture?.kind !== "suffix" || typeof body.preview !== "string") {
        throw Error(t("composer.referenceMismatch"));
      }
      captured = {sourceSessionId, label, raw: body};
    } catch (error) {
      if (pending.signal.aborted) return;
      draft.error = sessionErrorMessage(error);
      if (this.store.getSnapshot().draft === draft) this.store.setState(s => ({...s, lastError: draft.error}));
    } finally {
      if (!pending.signal.aborted) {
        draft.references.setState(items => {
          const index = items.indexOf(choice);
          return captured ? items.with(index, captured) : items.toSpliced(index, 1);
        });
      }
    }
  }

  removeStagedReference(ref: DraftReference): void {
    ref.pending?.abort();
    this.store.getSnapshot().draft.references.setState(list => list.filter(item => item !== ref));
  }

  async readSessionMetrics(sessionId: string, signal?: AbortSignal, continueScan?: () => boolean): Promise<SessionMetrics> {
    const state = this.store.getSnapshot();
    const seq = this.#selectionSeq;
    const edit = this.#modelEdit;
    const catalog = state.activeSessionId === sessionId && !state.sessionModelSelection
      && this.#commandRevision?.kind === "durable"
      ? this.setup.store.getSnapshot().configuredModels : null;
    if (catalog) this.#modelFromMeterSeq = seq;
    let metrics: SessionMetricsPage | undefined;
    let through = 0;
    for (;;) {
      metrics = await readMetricsPage(this.mux, sessionId, signal);
      if (catalog && through === 0 && !signal?.aborted && seq === this.#selectionSeq && edit === this.#modelEdit) {
        if (metrics?.current_model) this.#applySessionModel(metrics.current_model, catalog);
        else void this.refreshSessionModelAndRevision(sessionId, seq);
      }
      if (metrics?.complete !== false || signal?.aborted || !continueScan?.()) break;
      const next = metrics.summary?.through_seq;
      if (!isCount(next) || next <= through) break;
      through = next;
    }
    return summarizeMetrics(sessionId,metrics);
  }

  async #readAgentSubtree(sessionId: string, signal?: AbortSignal, target?:string) {
    const reply = await this.mux.call<{
      target:string;
      body: {
        session: {has_open_turn: boolean};
        descendants: Array<{task_name: string; parent_session_id: string; execution_owner?: {kind:string}; status: {
          session_id: string;
          has_open_turn: boolean; has_active_activation: boolean;
          has_waking_message: boolean;
        }}>;
      };
    }>(`/api/v2/${SESSION_API}/session/agent-subtree/1/read`, {target: sessionId, input: null}, signal);
    if (reply.target !== sessionId) throw Error(t("childChat.outsideTree"));
    const {session, descendants} = reply.body;
    const details:SessionPanelDetails & {lineage?:AgentLocation} = {runningTurns:session.has_open_turn ? 1 : 0};
    if (descendants.length === 0) return details;
    const catalog: SubagentCatalog = {byParent: new Map(), activeCount: 0};
    for (const {status, parent_session_id, task_name, execution_owner} of descendants) {
      const running = status.has_open_turn || status.has_active_activation;
      const activity = running ? "running" : status.has_waking_message ? "waiting" : "idle";
      if (activity !== "idle") catalog.activeCount++;
      let siblings = catalog.byParent.get(parent_session_id);
      if (!siblings) {
        siblings = [];
        catalog.byParent.set(parent_session_id, siblings);
      }
      const agent:Subagent = {sessionId:status.session_id, taskName:task_name, status:activity,
        parentId:parent_session_id, continuable:execution_owner?.kind === "turn_activation"};
      siblings.push(agent);
      if (agent.sessionId === target) details.lineage = {root:sessionId,agent,tree:catalog.byParent};
    }
    details.subagents = catalog;
    return details;
  }

  async readAgentLocation(root:string, target:string, signal:AbortSignal):Promise<AgentLocation> {
    const {lineage} = await this.#readAgentSubtree(root,signal,target);
    if (!lineage) throw new Error(t("childChat.outsideTree"));
    return lineage;
  }

  readSessionPanelDetails(sessionId: string, signal?: AbortSignal): Promise<SessionPanelDetails> {
    return this.#readAgentSubtree(sessionId, signal).catch(() => ({}));
  }

  async readTeamTasks(target: string, tasks: readonly TeamTask[], signal: AbortSignal) {
    const descriptions: (string | null)[] = [];
    while (descriptions.length < tasks.length) {
      const start = descriptions.length;
      const input = tasks.slice(start, start + 16).map(({id, revision}) => ({id, revision}));
      const {target:reply, body} = await this.mux.call<{target:string; body:(string | null)[]}>(
        `/api/v2/${SESSION_API}/session/team-tasks/2/read`, {target, input}, signal,
      );
      if (target !== reply || !Array.isArray(body) || !body.length || body.length > input.length ||
          body.some(value => value !== null && typeof value !== "string")) throw new Error("Invalid Team task page");
      descriptions.push(...body);
    }
    return descriptions;
  }

  async readMcpSummary(signal: AbortSignal): Promise<McpSummary | null> {
    const status = await this.mux.call<{
      servers: Array<{ ready: boolean; tools: Array<{selected: boolean}> }>;
    }>(`/api/v2/${CONFIG_API}/mcp-configuration/status/1/read`, {}, signal).catch(() => null);
    if (!status || !Array.isArray(status.servers)) return null;
    const summary = { total: status.servers.length, ready: 0, tools: 0 };
    for (const server of status.servers) {
      if (!server.ready) continue;
      summary.ready++;
      for (const tool of server.tools) if (tool.selected) summary.tools++;
    }
    return summary;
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
      if (body?.revision) this.observeCommandRevision(sessionId, body.revision);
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

  async dispatchSessionCommand(target: string, input: CommandInput) {
    try {
      const {body} = await this.mux.call<{body:CommandReceipt}>(
        `/api/v2/${SESSION_API}/session/execute-command/3/mutation`, {target, input});
      this.observeCommandRevision(target, outcomeToRevision(body?.outcome));
      return body;
    } catch (error) {
      if (uncertainCommandOutcome(error)) {
        const receipt = await readCommandReceipt(this.mux, target, input.request_id, input.command);
        if (receipt) {
          this.observeCommandRevision(target, outcomeToRevision(receipt.outcome));
          return receipt;
        }
      } else {
        this.observeCommandRevision(target, commandRevisionConflictActual(error));
      }
      throw error;
    }
  }

  async executeSessionCommand(
    command: string,
    argument: CommandArgument,
    expectedRevision: CommandRevisionWire | null,
    files: readonly PublishedFileRef[] = [],
    onReceipt?: (target: string, outcome: CommandOutcome) => void,
  ): Promise<boolean> {
    const {activeSessionId, activeWorkspaceId, draft} = this.store.getSnapshot();
    const target = activeSessionId ?? await this.#materializeDraft(activeWorkspaceId ?? undefined, draft);
    if (!target || this.store.getSnapshot().activeSessionId !== target) return false;
    const revision = this.#latestRevision(expectedRevision);
    const retry = draft.uncertainCommand;
    const requestId = retry?.target === target && retry.command === command && retry.argument === argument
      && sameCommandRevision(retry.revision, revision)
      && retry.files.length === files.length && files.every((file, i) => file === retry.files[i])
      ? retry.requestId : `cmd_${this.#clientMessageTag}_${++this.#nextMessageSeq}`;
    let receipt: CommandReceipt;
    try {
      if (files.length) this.#prepareSubmittedPreviews(files);
      receipt = await this.dispatchSessionCommand(target, {
        command, request_id:requestId, expected_revision:revision,
        arguments:files.length ? {text:argument, attachments:files.map(file => ({type:"file", file}))} : argument,
      });
    } catch (error) {
      if (uncertainCommandOutcome(error)) {
        draft.uncertainCommand = {target, command, argument, files, revision, requestId};
      } else if (draft.uncertainCommand?.requestId === requestId) {
        delete draft.uncertainCommand;
      }
      if (this.store.getSnapshot().activeSessionId === target) {
        this.store.setState(s => ({...s, lastError:error instanceof Error ? error.message : String(error)}));
      }
      return false;
    }
    if (draft.uncertainCommand?.requestId === requestId) delete draft.uncertainCommand;
    if (receipt?.outcome) this.observeCommandRevision(target, outcomeToRevision(receipt.outcome));
    if (files.length) {
      this.#retainSubmittedPreviews(files);
      draft.media.setState(state => {
        if (state.files === files) return {...state, files:[]};
        const submitted = new Set(files);
        const remaining = state.files.filter(file => !isPublished(file) || !submitted.has(file));
        return remaining.length === state.files.length ? state : {...state, files:remaining};
      });
    }
    onReceipt?.(target, receipt.outcome);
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

  async listSessionSkills(sessionId:string | null, signal?:AbortSignal):Promise<SessionSkillDescriptor[]> {
    if (!sessionId) return [];
    const source = "rsi.workspace-skills";
    try {
      const {target,body} = await this.mux.call<{
        target:string;
        body:{session_id:string;request:{source:string};value:{kind:"list";entries:SessionSkillDescriptor[]}};
      }>(`/api/v2/${SESSION_API}/session/resource/1/read`,{target:sessionId,input:{kind:"list",source}},signal);
      if (target === sessionId && body.session_id === sessionId && body.request.source === source && body.value.kind === "list") {
        return body.value.entries;
      }
    } catch { /* A missing optional skills provider leaves commands available. */ }
    return [];
  }

  async requestEvidence(intentSeq:number, section:RequestSection, signal:AbortSignal, offset=0, toolSummary=false) {
    const target = this.store.getSnapshot().activeSessionId;
    if (!target) throw new Error(t("history.unavailable"));
    const attachment = this.#primary?.signal;
    const reply = await this.mux.call<{
      target:string; body:{intent_seq:number; section:RequestSection; content:RequestEvidencePage};
    }>(`/api/v2/${SESSION_API}/session/evidence/1/read`, {target,input:{
      intent_seq:intentSeq,section,offset,maximum_bytes:262144,tool_summary:toolSummary,
    }},attachment ? AbortSignal.any([signal, attachment]) : signal);
    if (reply.target !== target || reply.body.intent_seq !== intentSeq || reply.body.section !== section) {
      throw new Error(t("history.unavailable"));
    }
    return reply.body.content;
  }

  async recordedFact(seq: number, signal: AbortSignal) {
    const view = this.#currentView();
    if (!view) throw new Error(t("history.unavailable"));
    return view.recordedFact(seq, signal);
  }

  prepareSessionFeedback(target:string, category:AnswerFeedback["category"], text:string) {
    const input = {
      producer:"rsi.feedback", request_id:randomHex(),
      records:[{kind:"feedback/record",fact_anchor:this.#observedFactSeq,payload:{category,text:text.trim() || undefined}}],
    };
    return async () => {
      const result = await this.mux.call<{target:string;body:{status:"committed"|"conflict"}}>(
        `/api/v2/${SESSION_API}/session/append-plugin-records/1/mutation`, {target,input});
      if (result.target !== target || result.body.status !== "committed") throw Error(t("feedback.unconfirmed"));
    };
  }

  async completeFileReferenceItems(query: string, signal?: AbortSignal) {
    const { activeSessionId, draft } = this.store.getSnapshot();
    if (!activeSessionId) return [];
    try {
      const { body } = await completeWorkspacePaths(this.mux, activeSessionId, query, signal);
      return this.store.getSnapshot().draft === draft ? body.items : [];
    } catch {
      return [];
    }
  }

  async previewWorkspaceChange(turn:string, path:string, signal:AbortSignal) {
    const state = this.store.getSnapshot();
    const {activeSessionId:id,activeWorkspace:workspace,reviewPage:page} = state;
    if (!id || !workspace) return;
    if (page?.turn === turn && state.reviewStatus === "ready" && state.reviewFile === path) {
      return {files:state.reviewFiles,hunks:state.reviewHunks};
    }
    const scope = page?.scope ?? {workspace:await computeWorkspaceKey(workspace),conversation:{kind:"native",id}};
    if (signal.aborted) return;
    const result = await this.mux.call<{kind:"preview";turn:string;path:string;files:ReviewChangedFile[];text:string|null}>(
      `/api/v2/${REVIEW_API}/workspace_review/preview/1/read`,{operation:"preview",scope,turn,path},signal);
    if (signal.aborted || id !== this.store.getSnapshot().activeSessionId ||
        result.turn !== turn || result.path !== path || !result.files.length) return;
    const parser = new StreamingDiffParser();
    if (result.text) parser.pushChunk(result.text);
    return {files:result.files,hunks:parser.finish()};
  }

  #abortReviewRead() {
    this.#reviewRead?.abort();
    this.#reviewRead = undefined;
    this.#recordedReviewTurn = undefined;
  }

  cancelPendingReview() {
    this.#abortReviewRead();
    const state = this.store.getSnapshot();
    if (state.reviewStatus === "loading" && state.reviewPage) {
      // Moving within a capture keeps the previous page available on cancellation.
      this.store.setState({...state, reviewStatus:"ready"});
    } else if (state.reviewStatus === "pending" || state.reviewStatus === "loading") {
      this.store.setState({...state, reviewStatus:"idle", reviewPage:undefined, reviewTurn:undefined, reviewFile:null});
    }
  }

  async loadDiffReview(action: ReviewAction = {kind: "open"}): Promise<void> {
    this.#abortReviewRead();
    const snap = this.store.getSnapshot();
    const {activeSessionId, reviewPage: current} = snap;
    const reviewTurn = action.kind === "open" ? action.turn : snap.reviewTurn;
    const empty = {reviewTurn, reviewPage:undefined, reviewFile:null, reviewFiles:[], reviewHunks:[]};
    if (!activeSessionId) {
      this.store.setState(s => ({...s, ...empty, reviewStatus:"ready"}));
      return;
    }
    const workspace = snap.activeWorkspace;
    if (!workspace) return;
    const read = new AbortController();
    this.#reviewRead = read;
    const call = <T>(operation: string, args: object) => this.mux.call<T>(
      `/api/v2/${REVIEW_API}/workspace_review/${operation}/1/read`, {operation, ...args}, read.signal);
    const status = (reviewStatus: WorkbenchModelState["reviewStatus"]) => {
      if (!read.signal.aborted) this.store.setState(s => ({...s, ...empty, reviewStatus}));
    };
    try {
      let page = current;
      let files = snap.reviewFiles;
      if (!page || action.kind === "open" || action.kind === "refresh") {
        status("loading");
        const scope: ReviewScope = current?.scope ?? {
          workspace: await computeWorkspaceKey(workspace),
          conversation:{kind:"native", id:activeSessionId},
        };
        const {items} = await call<{items: ReviewSummary[]}>("latest", {scope, ...(reviewTurn && {turn:reviewTurn})});
        const latest = items[0];
        if (read.signal.aborted) return;
        if (!latest) { status("ready"); return; }
        page = action.kind === "open" && snap.reviewStatus === "ready" &&
          current?.id === latest.id && current.offset === 0
          ? current : {...latest, scope, offset:0, previous:[], next:null};
        if (latest.phase === "pending") {
          const reviewFile = action.kind === "open" ? action.path ?? null : snap.reviewFile;
          this.store.setState(s => ({...s, ...empty, reviewStatus:"pending", reviewPage:page, reviewFile}));
          // Session publication can overtake the pending summary.
          if (latest.turn === this.#recordedReviewTurn && latest.turn && !read.signal.aborted) {
            return this.loadDiffReview(action);
          }
          return;
        }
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
      if (current && (action.kind === "page" || (action.kind === "select" && action.path !== snap.reviewFile))) {
        this.store.setState(s => ({...s, reviewStatus:"loading"}));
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
      let hunks = snap.reviewHunks;
      if (target && (page !== current || target !== snap.reviewFile)) {
        const parser = new StreamingDiffParser();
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
        hunks = parser.finish();
      }
      if (!read.signal.aborted) this.store.setState(s => ({...s, reviewStatus:"ready", reviewTurn, reviewPage:page,
        reviewFiles:files, reviewFile:target, reviewHunks:target ? hunks : []}));
    } catch {
      status("failed");
    } finally {
      if (this.#reviewRead === read) this.#reviewRead = undefined;
    }
  }

  readonly #leaveDocument = (event: PageTransitionEvent) => {
    if (event.persisted) return;
    this.attention.disconnect();
    if (this.#terminals.length) this.#clearTerminals();
  };

  #clearTerminals(): void {
    for (const tab of this.#terminals) {
      tab.stopObserving?.();
      this.#detachTerminal(tab);
    }
    this.#terminals = [];
    this.#terminalAttachments = Promise.resolve();
    this.#selectedTerminal = undefined;
    this.#terminalCatalogRead = null;
    this.#firstTerminal = null;
  }

  #detachTerminal(tab: ActiveTerminalBinding): void {
    void this.mux.call(`/api/v2/${SESSION_API}/session/terminal/5/mutation`, {
      target: tab.sessionId,
      input: { type: "operate", operation: {
        type: "detach", terminal: tab.terminalId, attachment: tab.attachmentId, epoch: tab.epoch,
      } },
    }).catch(() => { /* A retired attachment cannot be reused. */ });
  }

  get activeTerminalKey(): string | null {
    return this.#selectedTerminal?.key ?? null;
  }

  #activeTerminal(key?: string): ActiveTerminalBinding | null {
    return (key ? this.#terminals.find(tab => tab.key === key) : this.#selectedTerminal) ?? null;
  }

  #snapshotTerminalTabs(): TerminalTabView[] {
    return this.#terminals.map(tab => ({
      key: tab.key,
      shell: tab.shell,
      title: terminalTabTitle(tab),
      phase: tab.phase,
      sandbox: tab.sandbox,
      hasControl: tab.hasControl,
      agentControlled: tab.agentControlled,
      handBackEpoch: tab.canHandBack && tab.hasControl && !tab.interrupted && tab.phase.state === "running" ? tab.epoch : null,
      interrupted: tab.interrupted,
      notice: tab.notice,
    }));
  }

  #syncTerminalState(catalog = this.store.getSnapshot().terminalCatalog): void {
    const tabs = this.#snapshotTerminalTabs();
    this.store.setState(s => ({
      ...s,
      terminalCatalog: catalog,
      terminalTabs: tabs,
    }));
  }

  getActiveTerminalScreen(key?: string): Vt100Screen | null {
    return this.#activeTerminal(key)?.screen ?? null;
  }

  onTerminalScreenPaint(key: string, listener: () => void): () => void {
    this.#terminalScreenListeners.set(key, listener);
    return () => { this.#terminalScreenListeners.delete(key); };
  }

  async #loadTerminalPane() {
    const tabs = this.#terminals;
    try {
      terminalPane = await import("../features/terminal/terminal-pane.ts");
    } catch {
      if (tabs === this.#terminals) this.store.setState(s => ({
        ...s, lastError:t("nav.panelLoadFailed", {name:t("dock.terminal")}),
      }));
    }
  }

  async workspaceShells(workspace: string, signal: AbortSignal) {
    try {
      const choices = await this.mux.call<Array<{id:string;label:string}>>(
        `/api/v2/${SESSION_API}/session/workspace-shells/1/read`, workspace, signal);
      if (!Array.isArray(choices)) throw new Error("Invalid terminal choices");
      return choices;
    } catch (err) {
      if (!signal.aborted && this.store.getSnapshot().activeWorkspaceId === workspace) {
        this.store.setState(s => ({...s, lastError:sessionErrorMessage(err)}));
      }
      return [];
    }
  }

  loadTerminalTabs(): Promise<TerminalCatalogView | null> {
    const { activeSessionId, terminalCatalog } = this.store.getSnapshot();
    if (!activeSessionId || terminalCatalog) return Promise.resolve(terminalCatalog);
    return this.#terminalCatalogRead ??= this.#loadTerminalTabs(activeSessionId);
  }

  async #loadTerminalTabs(target: string): Promise<TerminalCatalogView | null> {
    const tabs = this.#terminals;
    try {
      const reply = await this.mux.call<{
        target: string;
        body: TerminalCatalogView & { bindings: Array<TerminalBindingInfo & { terminal: { id: string } }> };
      }>(`/api/v2/${SESSION_API}/session/terminal-shells/1/read`, { target, input: null });
      if (tabs !== this.#terminals) return null;
      const body = reply.body;
      if (reply.target !== target || !Array.isArray(body?.shells) || !Array.isArray(body.bindings)) {
        throw new Error("Invalid terminal catalog");
      }
      const catalog = { location: body.location, sandbox: body.sandbox, shells: body.shells };
      if (body.bindings.length) {
        await this.#attachMissing(target, body.bindings);
        if (tabs !== this.#terminals || !tabs.length) return null;
      }
      this.#syncTerminalState(catalog);
      return catalog;
    } catch (err) {
      if (tabs === this.#terminals) this.store.setState(s => ({ ...s, lastError: sessionErrorMessage(err) }));
      return null;
    } finally {
      if (tabs === this.#terminals) this.#terminalCatalogRead = null;
    }
  }

  async observeAgentTerminals(target: string, rows: {key:string; shell:string; title:string; id:string}[]) {
    if (!rows.length || target !== this.store.getSnapshot().activeSessionId) return;
    const tabs = this.#terminals;
    const count = tabs.length;
    await this.#attachMissing(target, rows.map(row => ({...row,terminal:{id:row.id}})));
    if (tabs !== this.#terminals || tabs.length === count) return;
    this.#selectedTerminal = tabs.at(-1);
    this.#syncTerminalState();
  }

  // The catalog and Agent notices can identify the same shell. Attach once in
  // catalog order, parallelizing only independent keys in that batch.
  #attachMissing(target: string, rows: Array<TerminalBindingInfo & {terminal:{id:string}}>) {
    const tabs = this.#terminals;
    return this.#terminalAttachments = this.#terminalAttachments.then(async () => {
      if (!terminalPane) await this.#loadTerminalPane();
      if (!terminalPane || tabs !== this.#terminals) return;
      const missing = rows.filter(row => !tabs.some(tab => tab.key === row.key));
      const results = await Promise.allSettled(missing.slice(0, MAX_TERMINAL_TABS - tabs.length).map(row =>
        this.#bindTerminal(target, row, {type:"operate", operation:{type:"attach", terminal:row.terminal.id}})
      ));
      for (const result of results) {
        if (result.status === "rejected") {
          if (tabs === this.#terminals) this.store.setState(s => ({ ...s, lastError: sessionErrorMessage(result.reason) }));
        } else if (tabs !== this.#terminals) {
          this.#detachTerminal(result.value);
        } else {
          tabs.push(result.value);
          this.#selectedTerminal ??= result.value;
          this.#observeTerminal(result.value);
        }
      }
    });
  }

  async #bindTerminal(target: string, info: TerminalBindingInfo, input: object): Promise<ActiveTerminalBinding> {
    const reply = await this.mux.call<{
      target: string;
      body: { type: "attached"; value: {
        id: string;
        stream_epoch: number;
        terminal: {
          id: string;
          controller: string | null;
          controller_epoch: number;
          sandbox: SandboxMode;
          size: { rows: number; columns: number };
          phase: TerminalPhase;
        };
      }};
    }>(`/api/v2/${SESSION_API}/session/terminal/5/mutation`, { target, input });
    const attached = reply.body?.value;
    const terminal = attached?.terminal;
    if (reply.target !== target || reply.body?.type !== "attached" ||
        !/^[\w.:-]{1,256}$/.test(target) || !/^[\w-]{1,64}$/.test(attached?.id ?? "") ||
        !/^[\w-]{1,64}$/.test(terminal?.id ?? "") || !terminal ||
        (info.terminal && terminal.id !== info.terminal.id) ||
        !Number.isSafeInteger(attached.stream_epoch) || attached.stream_epoch < 1 ||
        !Number.isSafeInteger(terminal.controller_epoch) || terminal.controller_epoch < 1) {
      throw new Error("Invalid terminal attachment coordinates");
    }
    const { columns, rows } = terminal.size;
    const inputHeader = new Uint8Array(20 + target.length + terminal.id.length + attached.id.length);
    new DataView(inputHeader.buffer).setUint16(0, target.length);
    inputHeader[2] = terminal.id.length;
    inputHeader[3] = attached.id.length;
    utf8Encoder.encodeInto(target + terminal.id + attached.id, inputHeader.subarray(20));
    return {
      sessionId: target,
      inputHeader,
      interrupted: false,
      key: info.key,
      terminalId: terminal.id,
      attachmentId: attached.id,
      shell: info.shell,
      title: info.title ?? null,
      phase: terminal.phase,
      sandbox: terminal.sandbox,
      hasControl: terminal.phase.state === "running" && terminal.controller === attached.id,
      agentControlled: terminal.phase.state === "running" && terminal.controller === "agent",
      canHandBack: false,
      epoch: terminal.controller_epoch,
      streamEpoch: attached.stream_epoch,
      cursor: 0,
      sequence: 1,
      notice: null,
      screen: new terminalPane.Vt100Screen(columns, rows),
      serverCols: columns,
      serverRows: rows,
      pendingResize: null,
      controlChain: Promise.resolve(),
    };
  }

  async openTerminal(
    cols = 80,
    rows = 24,
    options?: { shell?: string; title?: string; createNew?: boolean },
  ): Promise<boolean> {
    let target = this.store.getSnapshot().activeSessionId;
    if (!target) {
      const selection = this.#selectionSeq;
      if (!terminalPane) await this.#loadTerminalPane();
      if (!terminalPane || selection !== this.#selectionSeq) return false;
      const {activeWorkspaceId, draft} = this.store.getSnapshot();
      target = await this.#materializeDraft(activeWorkspaceId ?? undefined, draft);
      if (!target || target !== this.store.getSnapshot().activeSessionId) return false;
    }
    const tabs = this.#terminals;
    const read = this.loadTerminalTabs();
    if (!terminalPane) await this.#loadTerminalPane();
    const catalog = await read;
    if (!terminalPane || !catalog || tabs !== this.#terminals) return false;
    if (!options?.createNew && tabs.length) return true;
    if (tabs.length >= MAX_TERMINAL_TABS) {
      this.store.setState(s => ({ ...s, lastError: t("terminal.limitReached") }));
      return false;
    }
    if (!options?.createNew && this.#firstTerminal) return this.#firstTerminal;
    const create = this.#createTerminal(target, catalog, cols, rows, options);
    if (options?.createNew) return create;
    this.#firstTerminal = create;
    try {
      return await create;
    } finally {
      if (tabs === this.#terminals) this.#firstTerminal = null;
    }
  }

  async #createTerminal(
    target: string, catalog: TerminalCatalogView, cols: number, rows: number,
    options?: { shell?: string; title?: string },
  ): Promise<boolean> {
    const tabs = this.#terminals;
    const key = `term_${randomHex(8)}`;
    const shell = options?.shell ?? catalog.shells.find(option => option.is_default)?.id;
    const title = options?.title?.trim() || undefined;
    try {
      const binding = await this.#bindTerminal(target, { key, shell: shell ?? "shell", title }, {
        type: "create", key, size: { columns: cols, rows }, shell: options?.shell, title,
      });
      if (tabs !== this.#terminals) {
        await this.#closeTerminalKey(target, key);
        return false;
      }
      tabs.push(binding);
      this.#selectedTerminal = binding;
      this.#syncTerminalState();
      this.#observeTerminal(binding);
      return true;
    } catch (err) {
      if (tabs === this.#terminals) this.store.setState(s => ({ ...s, lastError: sessionErrorMessage(err) }));
      return false;
    }
  }

  selectTerminalTab(key: string): void {
    if (this.#selectedTerminal?.key === key) return;
    this.#selectedTerminal = this.#activeTerminal(key) ?? this.#selectedTerminal;
  }

  async renameTerminalTab(key: string, title: string): Promise<boolean> {
    const tab = this.#terminals.find(item => item.key === key);
    const trimmed = title.trim();
    if (!tab || !trimmed || trimmed.length > 120) return false;
    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/terminal/5/mutation`, {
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
    // A queued write or transfer seals any resize that came before it.
    binding.pendingResize = null;
    const run = binding.controlChain.then(task, task);
    binding.controlChain = run;
    return run;
  }

  takeoverTerminal(key?: string): Promise<boolean> {
    return this.#transferTerminal(key);
  }

  handBackTerminal(key: string, epoch: number): Promise<boolean> {
    return this.#transferTerminal(key, epoch);
  }

  async #transferTerminal(key?: string, handBackEpoch?: number): Promise<boolean> {
    const tab = this.#activeTerminal(key);
    if (!tab) return false;
    return this.#enqueueTerminalControl(tab, async () => {
      if (!this.#terminals.includes(tab)) return false;
      const returning = handBackEpoch !== undefined;
      if (returning && (tab !== this.#activeTerminal() || !tab.canHandBack || !tab.hasControl ||
          tab.interrupted || tab.epoch !== handBackEpoch || tab.phase.state !== "running")) return false;
      try {
        const { body } = await this.mux.call<{
          body: {
            type: "terminal";
            value: {
              id: string;
              controller?: string | null;
              controller_epoch: number;
              size: { columns: number; rows: number };
              can_hand_back?: boolean;
              phase?: TerminalPhase;
              sandbox?: SandboxMode;
            };
          };
        }>(`/api/v2/${SESSION_API}/session/terminal/5/mutation`, {
          target: tab.sessionId,
          input: {
            type: "operate",
            operation: {
              ...(returning ? { type: "hand_back", epoch: handBackEpoch } : { type: "takeover" }),
              terminal: tab.terminalId,
              attachment: tab.attachmentId,
            },
          },
        });
        const updated = body?.value;
        if (body?.type !== "terminal" || !updated || updated.id !== tab.terminalId ||
            !Number.isSafeInteger(updated.controller_epoch) || updated.controller_epoch <= tab.epoch ||
            updated.controller !== (returning ? "agent" : tab.attachmentId) ||
            (returning && updated.controller_epoch !== handBackEpoch + 1)) {
          throw new Error("Invalid terminal transfer reply");
        }
        tab.serverCols = updated.size.columns;
        tab.serverRows = updated.size.rows;
        tab.epoch = updated.controller_epoch;
        tab.sequence = 1;
        tab.hasControl = !returning;
        tab.agentControlled = returning;
        tab.canHandBack = updated.can_hand_back === true;
        tab.notice = null;
        if (updated.phase) tab.phase = updated.phase;
        if (updated.sandbox) tab.sandbox = updated.sandbox;
        this.#syncTerminalState();
        return true;
      } catch (err) {
        if (!this.#terminals.includes(tab)) return false;
        if (returning) {
          const denied = err instanceof MuxCallError && err.kind === "domain";
          const reason = denied ? (err.detail as { error?: { type?: string } } | null)?.error?.type : null;
          if (!denied || reason === "stale_controller" || reason === "outcome_unknown") tab.hasControl = false;
          if (reason !== "capacity") tab.canHandBack = false;
          this.#syncTerminalState();
        }
        this.store.setState(s => ({ ...s, lastError: sessionErrorMessage(err) }));
        return false;
      }
    });
  }

  async resizeTerminal(cols: number, rows: number, key?: string): Promise<void> {
    const tab = this.#activeTerminal(key);
    if (!tab || !tab.hasControl) return;
    if (cols < 1 || cols > 500 || rows < 1 || rows > 200) return;
    tab.screen.resize(cols, rows);
    if (tab.pendingResize) {
      tab.pendingResize.cols = cols;
      tab.pendingResize.rows = rows;
      await tab.controlChain;
      return;
    }
    const next = { cols, rows };
    const sent = this.#enqueueTerminalControl(tab, async () => {
      if (tab.pendingResize === next) tab.pendingResize = null;
      if (!this.#terminals.includes(tab) || !tab.hasControl) return;
      if (next.cols === tab.serverCols && next.rows === tab.serverRows) return;
      try {
        const { body } = await this.mux.call<{
          body: { type: "terminal"; value: { size: { columns: number; rows: number } } };
        }>(`/api/v2/${SESSION_API}/session/terminal/5/mutation`, {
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
        tab.serverCols = body.value.size.columns;
        tab.serverRows = body.value.size.rows;
      } catch (err) {
        if (err instanceof MuxCallError && err.kind === "domain") {
          const detail = err.detail as { code?: string; error?: { type?: string } } | null;
          if (detail?.code === "terminal" && detail.error?.type === "stale_controller") {
            tab.hasControl = false;
            this.#syncTerminalState();
          }
        }
      }
      if (!tab.pendingResize && (tab.screen.cols !== tab.serverCols || tab.screen.rows !== tab.serverRows)) {
        tab.screen.resize(tab.serverCols, tab.serverRows);
        this.#terminalScreenListeners.get(tab.key)?.();
      }
    });
    tab.pendingResize = next;
    await sent;
  }

  reconnectTerminal(key?: string): void {
    const tab = this.#activeTerminal(key);
    if (tab?.interrupted) this.#observeTerminal(tab);
  }

  #observeTerminal(binding: ActiveTerminalBinding): void {
    binding.stopObserving?.();
    if (binding.interrupted) {
      binding.interrupted = false;
      this.#syncTerminalState();
    }
    const target = binding.sessionId;
    type Page = {
      target: typeof target;
      body: {
        terminal: {
          id: string;
          controller?: string | null;
          controller_epoch?: number;
          phase?: TerminalPhase;
          sandbox?: SandboxMode;
          size?: { rows: number; columns: number };
        };
        attachment: string;
        appearance?: TerminalAppearance;
        cursor: number;
        next_cursor: number;
        stream_epoch: number;
        reset: boolean;
      };
    };
    binding.stopObserving = this.mux.subscribe<Page>(
      `/api/v2/${SESSION_API}/session/terminal-output/6/stream`,
      {
        target,
        input: {
          format: "binary",
          terminal: binding.terminalId,
          attachment: binding.attachmentId,
          stream_epoch: binding.streamEpoch,
          cursor: binding.cursor,
          wait_for_output: true,
        },
      },
      {
        onItem: (page, bytes) => {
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
          const previousTitle = binding.screen.shellTitle;
          if (output.appearance || output.reset) binding.screen.setAppearance(output.appearance ?? {});
          if (output.reset) binding.screen.reset();
          if (output.terminal.size) {
            // A queued page can predate the latest controller receipt.
            binding.screen.resize(output.terminal.size.columns, output.terminal.size.rows);
          }
          const reports = bytes.length ? binding.screen.writeBytes(bytes) : "";
          binding.cursor = output.next_cursor;
          binding.streamEpoch = output.stream_epoch;

          let metaChanged = binding.title === null && previousTitle !== binding.screen.shellTitle;
          if (output.terminal.phase && output.terminal.phase.state !== binding.phase.state) {
            binding.phase = output.terminal.phase;
            metaChanged = true;
          }
          // Only an attachment or takeover reply grants control. An older
          // output page cannot undo takeover or resume an uncertain write.
          if (binding.hasControl && (binding.phase.state !== "running" ||
              (output.terminal.controller !== undefined &&
                (output.terminal.controller_epoch ?? binding.epoch) >= binding.epoch &&
                output.terminal.controller !== binding.attachmentId))) {
            binding.hasControl = false;
            metaChanged = true;
          }
          if (output.terminal.sandbox && output.terminal.sandbox !== binding.sandbox) {
            binding.sandbox = output.terminal.sandbox;
            metaChanged = true;
          }

          if (output.terminal.controller !== undefined &&
              (output.terminal.controller_epoch ?? binding.epoch) >= binding.epoch) {
            const agent = binding.phase.state === "running" && output.terminal.controller === "agent";
            if (binding.agentControlled !== agent) {
              binding.agentControlled = agent;
              metaChanged = true;
            }
          }
          this.#terminalScreenListeners.get(binding.key)?.();
          if (metaChanged) this.#syncTerminalState();
          if (reports && !output.reset && binding.hasControl &&
              output.terminal.controller_epoch === binding.epoch &&
              output.terminal.controller === binding.attachmentId) {
            return this.#writeTerminalBytes(binding, utf8Encoder.encode(reports)).then(() => {});
          }
        },
        onError: error => {
          if (!this.#terminals.includes(binding)) return;
          binding.interrupted = true;
          this.store.setState(s => ({ ...s, terminalTabs: this.#snapshotTerminalTabs(), lastError: sessionErrorMessage(error) }));
        },
      },
    );
  }

  sendTerminalBytes(rawBytes: Uint8Array, key?: string): Promise<boolean> {
    return this.#writeTerminalBytes(this.#activeTerminal(key), rawBytes);
  }

  async #writeTerminalBytes(tab: ActiveTerminalBinding | null, rawBytes: Uint8Array): Promise<boolean> {
    if (!rawBytes.length) return true;
    if (!tab?.hasControl || tab.interrupted) return false;
    const epoch = tab.epoch;
    return this.#enqueueTerminalControl(tab, async () => {
      const target = tab.sessionId;
      let offset = 0;
      let capacityRetried = false;
      while (offset < rawBytes.length) {
        if (!tab.hasControl || tab.interrupted || tab.epoch !== epoch || !this.#terminals.includes(tab)) return false;
        const sequence = tab.sequence;
        const bytes = rawBytes.subarray(offset, offset + 64 * 1024);
        const frame = new Uint8Array(tab.inputHeader.length + bytes.length);
        frame.set(tab.inputHeader);
        const header = new DataView(frame.buffer);
        header.setBigUint64(4, BigInt(epoch));
        header.setBigUint64(12, BigInt(sequence));
        frame.set(bytes, tab.inputHeader.length);
        try {
          const reply = await this.mux.call<{
            target: string;
            body: { type: "input"; value: {
              epoch: number;
              sequence: number;
              result: { state: "accepted"; bytes: number } | { state: "pending" | "unknown" };
            } };
          }>(`/api/v2/${SESSION_API}/session/terminal-input/2/mutation`, frame);
          const receipt = reply?.target === target && reply.body?.type === "input" ? reply.body.value : undefined;
          if (receipt?.epoch !== epoch || receipt.sequence !== sequence || receipt.result?.state !== "accepted") break;
          const accepted = receipt.result.bytes;
          if (!Number.isInteger(accepted) || accepted <= 0 || accepted > bytes.length) break;
          tab.sequence++;
          offset += accepted;
          capacityRetried = false;
        } catch (err) {
          if (err instanceof MuxCallError) {
            const detail = err.detail as { code?: string; error?: { type?: string } } | null;
            const reason = detail?.code === "terminal" ? detail.error?.type : undefined;
            if (reason === "capacity" && !capacityRetried) {
              capacityRetried = true;
              await new Promise(resolve => setTimeout(resolve, 15));
              continue;
            }
            if (reason === "stale_controller") {
              tab.hasControl = false;
              this.#syncTerminalState();
              return false;
            }
            if (err.kind === "outcome_unknown" || err.kind === "disconnected" || reason === "outcome_unknown") break;
          }
          this.store.setState(s => ({ ...s, lastError: sessionErrorMessage(err) }));
          return false;
        }
      }
      if (offset === rawBytes.length) return true;
      tab.hasControl = false;
      tab.notice = t("terminal.inputUnknown");
      this.#syncTerminalState();
      return false;
    });
  }

  async closeTerminalTab(key: string): Promise<void> {
    const tab = this.#activeTerminal(key);
    if (!tab) return;
    try {
      await this.#closeTerminalKey(tab.sessionId, key);
    } catch (err) {
      if (this.#terminals.includes(tab)) this.store.setState(s => ({ ...s, lastError: sessionErrorMessage(err) }));
      return;
    }
    const index = this.#terminals.indexOf(tab);
    if (index < 0) return;
    this.#terminals.splice(index, 1);
    tab.stopObserving?.();
    if (this.#selectedTerminal === tab) this.#selectedTerminal = this.#terminals[index] ?? this.#terminals[index - 1];
    this.#syncTerminalState();
  }

  async #closeTerminalKey(target: string, key: string): Promise<void> {
    const reply = await this.mux.call<{ target: string; body: { type: string } }>(
      `/api/v2/${SESSION_API}/session/terminal/5/mutation`, {
        target, input: { type: "close_key", key },
      });
    if (reply.target !== target || reply.body?.type !== "done") throw new Error(t("terminal.closeUnknown"));
  }

  observeCommandRevision(target: string, revision: CommandRevisionWire | null | undefined, preset: string | null | undefined = undefined, imported = false): void {
    const state = this.store.getSnapshot();
    if (!revision || target !== state.activeSessionId) return;
    if (preset === "chat" || (preset === null && imported)) this.preferences.rememberChat();
    this.#observeRevision(revision);
  }

  #latestRevision(expected: CommandRevisionWire | null): CommandRevisionWire | null {
    return laterRevision(this.#commandRevision, expected);
  }

  #observeRevision(revision: CommandRevisionWire) {
    this.#currentView()?.observeRevision(revision);
  }

  async sessionPreset(target: string, signal?: AbortSignal) {
    const reply = await this.mux.call<{target: string; body: SessionPreset}>(
      `/api/v2/${SESSION_API}/session/preset-view/1/read`, {target, input:null}, signal);
    const {preset_id, revision} = reply.body;
    const seq = revision?.kind === "draft" ? revision.revision : revision?.kind === "durable" ? revision.control_seq : -1;
    if (reply.target !== target || typeof preset_id !== "string" || !preset_id ||
        (revision !== null && (!Number.isSafeInteger(seq) || seq < 0))) {
      throw new Error(t("preset.unknown"));
    }
    this.observeCommandRevision(target, revision);
    this.#rememberSessionPreset(target, preset_id);
    return reply.body;
  }

  async selectSessionPreset(target: string, preset_id: string, expected: CommandRevisionWire) {
    const scope = this.#selectionSeq;
    const isActive = () => scope === this.#selectionSeq && target === this.store.getSnapshot().activeSessionId;
    const apply = async (base: CommandRevisionWire): Promise<CommandRevisionWire> => {
      if (base.kind === "draft") {
        const reply = await this.mux.call<{target:string; body:CreatedConversation["draft"]}>(
          `/api/v2/${SESSION_API}/session/select-preset/10/mutation`,
          {target, input:{preset_id, expected_revision:base.revision}});
        const {header, revision} = reply.body;
        if (reply.target !== target || header.session_id !== target || header.agent_preset_id !== preset_id ||
            !Number.isSafeInteger(revision) || revision !== base.revision + 1) throw new Error(t("preset.unknown"));
        return {kind:"draft", revision};
      }
      const reply = await this.mux.call<{target:string; body:number}>(
        `/api/v2/${SESSION_API}/session/select-published-preset/1/mutation`,
        {target, input:{preset_id, control_seq:base.control_seq}});
      if (reply.target !== target || !Number.isSafeInteger(reply.body) ||
          (reply.body !== base.control_seq && reply.body !== base.control_seq + 1)) throw new Error(t("preset.unknown"));
      return {kind:"durable", control_seq:reply.body};
    };
    const view = this.#primary?.targetSessionId === target ? this.#primary : undefined;
    const observed = view?.commandRevision;
    const initial = expected.kind === "draft" && observed?.kind === "draft" && observed.revision > expected.revision
      ? observed : expected;
    let next: CommandRevisionWire;
    try {
      next = await apply(initial);
    } catch (error) {
      const actual = commandRevisionConflictActual(error);
      if (actual) this.observeCommandRevision(target, actual);
      if (initial.kind !== "draft" || !isActive() || !isCommandRevisionConflict(error)) throw error;
      let retryBase = actual;
      if (!retryBase) {
        retryBase = (await this.sessionPreset(target, view?.signal).catch(() => null))?.revision ?? null;
        if (!isActive()) throw error;
      }
      if (retryBase?.kind !== "draft" || retryBase.revision === initial.revision) throw error;
      next = await apply(retryBase);
    }
    if (isActive()) this.#observeRevision(next);
    this.#rememberSessionPreset(target, preset_id);
    return next;
  }

  #applySessionModel({selection, availability}: SessionModelRead, catalog: ModelRefWire[]): void {
    if (this.setup.store.getSnapshot().configuredModels === catalog && availability.status === "available") {
      this.setup.rememberDescription(availability.description);
    }
    this.store.setState(s => ({
      ...s,
      sessionModelSelection: selection,
      sessionModelUnavailableReason: availability.status === "unavailable" ? availability.reason : null,
    }));
  }

  async refreshSessionModelAndRevision(
    sessionId: string,
    expectedSeq = this.#selectionSeq,
  ): Promise<boolean> {
    const catalog = this.setup.store.getSnapshot().configuredModels;
    const edit = this.#modelEdit;
    const target = sessionId;
    try {
      const {body} = await this.mux.call<{body:{revision:CommandRevisionWire; current_model:SessionModelRead}}>(
        `/api/v2/${SESSION_API}/session/model-selection/1/read`, {target, input:null});
      if (expectedSeq !== this.#selectionSeq) return false;
      this.#observeRevision(body.revision);
      if (edit !== this.#modelEdit) return false;
      this.#applySessionModel(body.current_model, catalog);
      return true;
    } catch {
      return false;
    }
  }

  async selectSessionModel(selection: ModelSelectionWire): Promise<boolean> {
    const { activeSessionId } = this.store.getSnapshot();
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
    let reusedPending = true;
    if (
      !request ||
      request.selection.model.deployment !== selection.model.deployment ||
      request.selection.model.model !== selection.model.model ||
      request.selection.reasoning_effort !== selection.reasoning_effort
    ) {
      reusedPending = false;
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

    const sendWithReceipt = async (attempt: NonNullable<typeof request>): Promise<{ ok: true } | { ok: false; err: unknown }> => {
      try {
        const reply = await this.mux.call<{body?: CommandReceipt}>(`/api/v2/${SESSION_API}/session/select-model/1/mutation`, {
          target, input: attempt,
        });
        if (scope === this.#selectionSeq) {
          this.observeCommandRevision(activeSessionId, outcomeToRevision(reply?.body?.outcome));
        }
        return { ok: true };
      } catch (err) {
        if (uncertainCommandOutcome(err)) {
          const receipt = await readCommandReceipt(this.mux, target, attempt.request_id, "rsi.model-selection.command");
          if (receipt) {
            if (scope === this.#selectionSeq) this.observeCommandRevision(activeSessionId, outcomeToRevision(receipt.outcome));
            return { ok: true };
          }
          return { ok: false, err };
        }
        if (this.#modelRequests.get(activeSessionId) === attempt) this.#modelRequests.delete(activeSessionId);
        return { ok: false, err };
      }
    };

    let attemptResult = await sendWithReceipt(request);
    if (!attemptResult.ok && !reusedPending && isCommandRevisionConflict(attemptResult.err)) {
      const actual = commandRevisionConflictActual(attemptResult.err);
      if (actual && scope === this.#selectionSeq) {
        this.observeCommandRevision(activeSessionId, actual);
      } else if (scope === this.#selectionSeq) {
        await this.refreshSessionModelAndRevision(activeSessionId, scope);
      }
      const reconciled = this.#commandRevision;
      if (current() && reconciled && !sameCommandRevision(reconciled, request.expected_revision)) {
        request = { request_id: `model_sel_${randomHex(16)}`, expected_revision: reconciled, selection };
        this.#modelRequests.set(activeSessionId, request);
        attemptResult = await sendWithReceipt(request);
      }
    }
    if (!attemptResult.ok) {
      if (current() && attemptResult.err instanceof MuxCallError && attemptResult.err.kind === "domain") {
        await this.refreshSessionModelAndRevision(activeSessionId, scope);
      }
      if (current()) {
        this.store.setState(s => ({
          ...s,
          lastError: attemptResult.err instanceof Error ? attemptResult.err.message : String(attemptResult.err),
        }));
      }
      return false;
    }

    if (this.#modelRequests.get(activeSessionId) === request) this.#modelRequests.delete(activeSessionId);
    if (current()) {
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

  #disposeSessionStreams(): void {
    this.#primary?.dispose();
    this.#primary = undefined;
    this.#pendingStreamAttach?.cancel();
    this.#pendingStreamAttach = undefined;
    this.#abortReviewRead();
    this.#stopSurfaces?.();
    this.#stopSurfaces = undefined;
  }

  dispose(): void {
    this.documents.dispose();
    this.#disposed = true;
    if (this.#waitingUploads) {
      for (const resume of this.#waitingUploads.values()) resume(false);
      this.#waitingUploads = undefined;
    }
    this.onTurnFailure = undefined;
    ++this.#selectionSeq;
    if (typeof window !== "undefined") window.removeEventListener("pagehide", this.#leaveDocument);
    this.#workspaceRead?.cancel.abort();
    this.#stopSshTargets();
    this.#recentRead?.abort();
    this.#ownerRead?.abort();
    this.setup.disconnect();
    this.preferences.disconnect();
    this.attention.disconnect();
    this.#stopWorkspaceObserve?.();
    this.#stopNavigationObserve?.();
    this.#clearTerminals();
    this.#terminalScreenListeners.clear();
    const token = this.#activeDesktopExportToken;
    this.#activeDesktopExportToken = null;
    if (token && this.#bridge) {
      void this.#bridge.exportCancel(token);
    }
    this.#unsubBridgeClose?.();
    this.#unsubBridgeClose = null;
    this.#clearAttachmentPreviews();
    this.#stopWorkspacePlugins();
    this.#disposeSessionStreams();
    for (const side of this.#sideViews.values()) side.dispose();
    this.#inactiveSideDrafts.clear();
    this.mux.close();
  }
}
