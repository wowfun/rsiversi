import type { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import {
  MuxCallError,
  MuxClient,
  StreamingSha256,
  randomHex,
  sha256Hex,
} from "../kernel/mux-client.ts";
import { createStore } from "../kernel/store.ts";
import { publishFileAttachment, type PublishedFileRef } from "../kernel/streaming-upload.ts";
import {
  LiveTurnReconciler,
  ModelLiveDecoder,
  ModelPrefixDecoder,
  type ModelLivePage,
} from "./model-live.ts";
import { StreamingDiffParser, type ParsedDiffHunk } from "./review-diff.ts";
import {
  CONFIG_API,
  SetupController,
  modelRouteKey,
  type LanguageModelDescriptionWire,
  type ModelSelectionWire,
} from "./setup-store.ts";

export type WorkspaceLocation = { kind: "local" } | { kind: "ssh"; target: string };
type WorkspaceCoordinates = { path: string; location: WorkspaceLocation };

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
    path, locationKind: location.kind, sshTarget: location.kind === "ssh" ? location.target : undefined,
  };
}

export interface WorkspaceItem {
  id: string;
  name: string;
  path: string;
  locationKind: "local" | "ssh";
  sshTarget?: string;
}

export interface SessionSummaryItem {
  sessionId: string;
  headerKey?: string;
  title: string;
  cwd: string;
  workspaceCoordinates?: WorkspaceCoordinates;
  workspaceId?: string;
  attention: boolean;
  updatedAtMs: number;
}

function sameWorkspace(ws: WorkspaceItem, coordinates: WorkspaceCoordinates | undefined): boolean {
  return !!coordinates && ws.path === coordinates.path && ws.locationKind === coordinates.location.kind &&
    (coordinates.location.kind === "local" || ws.sshTarget === coordinates.location.target);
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

export interface ConversationEntry {
  id: string;
  role: "user" | "assistant" | "tool" | "system";
  turnId?: string;
  effectId?: string;
  factSeq?: number;
  feedbackVersion?: number;
  text: string;
  reasoning?: string;
  toolName?: string;
  toolResult?: Record<string, unknown>;
  historicalSurface?: HistoricalSurfaceSummary;
  isError?: boolean;
  streaming?: boolean;
  rating?: "positive" | "negative" | null;
}

export interface PendingApprovalItem {
  id: string;
  ownerSessionId?: string;
  toolName: string;
  summary: string;
  requestSha256?: string;
}

export interface PendingQuestionPrompt {
  id: string;
  header?: string;
  prompt: string;
  options: string[];
}

export interface PendingQuestionItem {
  id: string;
  questions: PendingQuestionPrompt[];
}

export interface ReviewChangedFile {
  path: string;
  previousPath?: string;
  added: number;
  removed: number;
}

export interface ProfileLeafItem {
  leaf: string;
  plugin: string;
  enabled: boolean;
  effectiveEnabled: boolean;
  canEnable: boolean;
  canDisable: boolean;
}

export interface TaskSummaryItem {
  id: string;
  kind: "reminder" | "workflow";
  label: string;
  status: string;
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
  activeSessionId: string | null;
  activeHeaderKey: string | null;
  activeSessionRunning: boolean;
  viewMode: "chat" | "trajectory";
  sandboxMode: SandboxMode;
  sessionModelSelection: ModelSelectionWire | null;
  sessionModelUnavailableReason: string | null;
  sessionCommandRevision: CommandRevisionWire | null;
  turnModelOverride: ModelSelectionWire | null;
  earlierHistoryBefore: number | null;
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
  autocompleteSuggestions: string[];
  reviewStatus: "idle" | "ready" | "expired";
  reviewFiles: ReviewChangedFile[];
  reviewFile: string | null;
  reviewHunks: ParsedDiffHunk[];
  terminalOpen: boolean;
  terminalOutput: string;
  tasks: TaskSummaryItem[];
  writableRoot: string | null;
  writableProfiles: string[];
  selectedProfile: string | null;
  profileLeaves: ProfileLeafItem[];
  lastExport: ExportResultSnapshot | null;
  lastError: string | null;
}

const SESSION_API = "rsi-session-api/44";
export const SESSION_SURFACES_API = "rsi-session-surfaces-api/1";
export const WORKSPACE_PLUGINS_API = "rsi-workspace-plugins-api/1";
export const FILES_API = "rsi-session-files/7";
const WORKSPACE_API = "rsi-workspace-api/6";
const WORKSPACE_DEFAULT_API = "rsi-workspace-default-api/3";
const REVIEW_API = "rsi-workspace-review-api/6";

const utf8Encoder = new TextEncoder();
const utf8Decoder = new TextDecoder("utf-8", { fatal: false });

function decodeHexPath(hexStr: string): string {
  if (!hexStr || hexStr.length % 2 !== 0 || /[^0-9a-f]/i.test(hexStr)) {
    return hexStr;
  }
  const bytes = new Uint8Array(hexStr.length / 2);
  for (let i = 0; i < bytes.length; i += 1) {
    bytes[i] = Number.parseInt(hexStr.slice(i * 2, i * 2 + 2), 16);
  }
  return utf8Decoder.decode(bytes);
}

export async function computeWorkspaceKey(ws: Pick<WorkspaceItem, "path" | "locationKind" | "sshTarget">): Promise<string> {
  const coordinates = ws.locationKind === "ssh" && ws.sshTarget
    ? `ssh\0${ws.sshTarget}\0${ws.path}` : ws.path;
  return sha256Hex(utf8Encoder.encode(coordinates));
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

function parseFactIntoEntries(
  factWrapper: Record<string, unknown>,
  entries: ConversationEntry[],
  seenTurnsWithUserText: Set<string>,
  reconciler: LiveTurnReconciler | null,
  durableHorizon: number,
  toolIntentsByEffect?: Map<string, { name: string; arguments: unknown }>,
): { sawTurnAccepted: boolean; sawTurnTerminal: boolean; sawInteractionHint: boolean } {
  const seq = Number(factWrapper.seq ?? 0);
  const factBody = (factWrapper.body ?? factWrapper) as Record<string, unknown>;
  const kind = String(factBody.type ?? "");
  const turnId = typeof factBody.turn_id === "string" ? factBody.turn_id : undefined;

  let sawTurnAccepted = false;
  let sawTurnTerminal = false;
  let sawInteractionHint = false;

  if (kind === "turn_accepted") {
    sawTurnAccepted = true;
    if (typeof factBody.text === "string" && factBody.text.length > 0) {
      if (turnId) seenTurnsWithUserText.add(turnId);
      entries.push({
        id: `user-${seq}`,
        role: "user",
        turnId,
        factSeq: seq,
        text: factBody.text,
      });
    }
  } else if (kind === "input_message_claimed" && Array.isArray(factBody.content)) {
    sawTurnAccepted = true;
    if (!turnId || !seenTurnsWithUserText.has(turnId)) {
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
      const joined = textParts.join("\n").trim();
      if (joined) {
        if (turnId) seenTurnsWithUserText.add(turnId);
        entries.push({
          id: `user-${seq}`,
          role: "user",
          turnId,
          factSeq: seq,
          text: joined,
        });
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
      entries.push({
        id: `assistant-${effectId}`,
        role: "assistant",
        turnId: tId,
        effectId,
        factSeq: seq,
        text: decoded.text,
        reasoning: decoded.reasoning || undefined,
      });
    }
  } else if (kind === "tool_intent" || kind === "tool_started") {
    sawInteractionHint = true;
    if (kind === "tool_intent" && toolIntentsByEffect && typeof factBody.effect_id === "string") {
      toolIntentsByEffect.set(factBody.effect_id, {
        name: String(factBody.name ?? "tool"),
        arguments: factBody.arguments,
      });
    }
  } else if (kind === "tool_result" || kind === "tool_rejected") {
    sawInteractionHint = true;
    if (kind === "tool_result") {
      const effectId = typeof factBody.effect_id === "string" ? factBody.effect_id : undefined;
      const intent = effectId ? toolIntentsByEffect?.get(effectId) : undefined;
      const toolName = String(factBody.name ?? intent?.name ?? "tool");
      const rawResult = (factBody.result ?? {}) as Record<string, unknown>;
      const isError = Boolean(rawResult.is_error ?? false);
      const historicalSurface =
        !isError && toolName === "ui_mount"
          ? extractHistoricalSurfaceSummary(intent?.arguments ?? factBody.arguments)
          : undefined;
      entries.push({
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
      });
    }
  } else if (kind === "turn_terminal") {
    sawTurnTerminal = true;
    sawInteractionHint = true;
  }

  return { sawTurnAccepted, sawTurnTerminal, sawInteractionHint };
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
  key: string;
  terminalId: string;
  attachmentId: string;
  epoch: number;
  streamEpoch: number;
  cursor: number;
  sequence: number;
  ansiPending: string;
}

interface UncertainSubmission {
  messageId: string;
  text: string;
  files: PublishedFileRef[];
}

class ComposerDraft {
  text = "";
  readonly media = createStore<{files: PublishedFileRef[]; uploading: number}>({files: [], uploading: 0});
  submitting = 0;
  creating: Promise<string | null> | null = null;
  retry: UncertainSubmission | null = null;
  error: string | null = null;

  get retained() {
    const { files, uploading } = this.media.getSnapshot();
    return Boolean(this.text || files.length || uploading || this.submitting || this.retry || this.error);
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
    earlierHistoryBefore: null,
    loadingEarlierHistory: false,
    liveEntries: [],
    liveSurfaces: [],
    workspacePluginsSupported: true,
    workspacePlugins: [],
    mountedWorkspacePlugins: [],
    composerPrefill: null,
    draft: new ComposerDraft(),
    approvals: [],
    questions: [],
    autocompleteSuggestions: [],
    reviewStatus: "idle",
    reviewFiles: [],
    reviewFile: null,
    reviewHunks: [],
    terminalOpen: false,
    terminalOutput: "",
    tasks: [],
    writableRoot: null,
    writableProfiles: [],
    selectedProfile: null,
    profileLeaves: [],
    lastExport: null,
    lastError: null,
  });

  #selectionSeq = 0;
  #workspacePluginSeqByWs = new Map<string, number>();
  #unsubWorkspacePlugins: (() => void) | null = null;
  #observedWorkspaceId: string | null = null;
  #prefillSeq = 0;
  #localDrafts = new Map<string, SessionSummaryItem>();
  #reconciler = new LiveTurnReconciler();
  #seenUserTurns = new Set<string>();
  #toolIntentsByEffect = new Map<string, { name: string; arguments: unknown }>();
  #sessionUnsubs: Array<() => void> = [];
  #surfacesStreamOpen = false;
  #durableTurnRunning = false;
  #terminal: ActiveTerminalBinding | null = null;
  #composerKey: string | null = null;
  #inactiveComposers = new Map<string, ComposerDraft>();
  #uncertainModelCommand: { sessionId: string; requestId: string; selection: ModelSelectionWire } | null = null;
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
        this.#disposeWorkspacePluginsStream();
      } else if (this.#wasDisconnected && !prevConnected) {
        this.#wasDisconnected = false;
        const { activeSessionId, activeHeaderKey, activeWorkspaceId } = this.store.getSnapshot();
        if (activeWorkspaceId) {
          void this.refreshWorkspacePlugins(activeWorkspaceId);
        }
        if (activeSessionId) {
          void this.selectSession(activeSessionId, activeHeaderKey);
        }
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

  #disposeWorkspacePluginsStream(): void {
    this.#observedWorkspaceId = null;
    if (this.#unsubWorkspacePlugins) {
      const unsub = this.#unsubWorkspacePlugins;
      this.#unsubWorkspacePlugins = null;
      unsub();
    }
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
    const discovered = Array.isArray(unwrapped.plugins) ? [...unwrapped.plugins] : [];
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
    this.store.setState(s =>
      s.activeWorkspaceId !== wsId
        ? s
        : {
            ...s,
            workspacePluginsSupported: supported,
            workspacePlugins: discovered,
            mountedWorkspacePlugins: loaded,
          },
    );
  }

  #ensureWorkspacePluginsSubscription(wsId: string): void {
    if (!wsId || !/^[0-9a-f]{64}$/.test(wsId) || !this.mux.connected) {
      return;
    }
    if (this.#observedWorkspaceId === wsId && this.#unsubWorkspacePlugins) {
      return;
    }
    this.#disposeWorkspacePluginsStream();
    this.#observedWorkspaceId = wsId;
    this.#unsubWorkspacePlugins = this.mux.subscribe<unknown>(
      `/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/observe/1/stream`,
      { workspace_id: wsId },
      {
        onItem: item => {
          if (this.#observedWorkspaceId !== wsId) return;
          this.#applyWorkspacePluginsSnapshot(wsId, item);
        },
        onError: () => {
          if (this.#observedWorkspaceId === wsId) {
            this.#observedWorkspaceId = null;
            this.#unsubWorkspacePlugins = null;
          }
        },
        onEnd: () => {
          if (this.#observedWorkspaceId === wsId) {
            this.#observedWorkspaceId = null;
            this.#unsubWorkspacePlugins = null;
          }
        },
      },
    );
  }

  async refreshWorkspacePlugins(workspaceIdOverride?: string): Promise<void> {
    const wsId = workspaceIdOverride ?? this.store.getSnapshot().activeWorkspaceId;
    if (!wsId || !/^[0-9a-f]{64}$/.test(wsId)) {
      this.#disposeWorkspacePluginsStream();
      this.store.setState(s => ({
        ...s,
        workspacePluginsSupported: true,
        workspacePlugins: [],
        mountedWorkspacePlugins: [],
      }));
      return;
    }
    const seq = (this.#workspacePluginSeqByWs.get(wsId) ?? 0) + 1;
    this.#workspacePluginSeqByWs.set(wsId, seq);
    if (this.store.getSnapshot().activeWorkspaceId === wsId) {
      this.#ensureWorkspacePluginsSubscription(wsId);
    }
    try {
      const rawRes = await this.mux.call<{
        workspace_id?: string;
        supported_location?: boolean;
        plugins?: DiscoveredWorkspacePluginWire[];
      }>(`/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/list/1/read`, {
        workspace_id: wsId,
      });
      if (
        this.#workspacePluginSeqByWs.get(wsId) !== seq ||
        this.store.getSnapshot().activeWorkspaceId !== wsId
      ) {
        return;
      }
      this.#applyWorkspacePluginsSnapshot(wsId, rawRes);
    } catch {
      // Non-fatal on isolated mock transports without workspace-plugins registered.
    }
  }

  async setWorkspacePluginApproval(
    pluginId: string,
    expectedContentSha256: string,
    enabled: boolean,
  ): Promise<boolean> {
    const wsId = this.store.getSnapshot().activeWorkspaceId;
    if (!wsId) return false;
    try {
      await this.mux.call(
        `/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/set-approval/1/mutation`,
        {
          workspace_id: wsId,
          plugin_id: pluginId,
          expected_content_sha256: expectedContentSha256,
          enabled,
        },
      );
      await this.refreshWorkspacePlugins(wsId);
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

  async forgetWorkspacePlugin(pluginId: string): Promise<boolean> {
    const wsId = this.store.getSnapshot().activeWorkspaceId;
    if (!wsId) return false;
    try {
      await this.mux.call(
        `/api/v2/${WORKSPACE_PLUGINS_API}/workspace-plugins/set-approval/1/mutation`,
        {
          workspace_id: wsId,
          plugin_id: pluginId,
          enabled: false,
          remove: true,
        },
      );
      await this.refreshWorkspacePlugins(wsId);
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
      if (targetWs) {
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

  async refreshWorkspaces(): Promise<void> {
    try {
      const records: WorkspaceRecord[] = [];
      let after: { after_order: number } | null = null;
      do {
        const page: { records: WorkspaceRecord[]; next: typeof after } = await this.mux.call(
          `/api/v2/${WORKSPACE_API}/workspace/list/6/read`, { after, limit: 256 },
        );
        records.push(...page.records);
        after = page.next;
      } while (after);
      if (!records.length) {
        const initial = await this.mux.call<WorkspaceRecord | null>(
          `/api/v2/${WORKSPACE_DEFAULT_API}/workspace-default/initialize/3/mutation`, {},
        );
        if (initial) records.push(initial);
      }
      if (records.length > 0) {
        const parsed = records.map(workspaceItem);
        let chosenId = "";
        this.store.setState(s => {
          const selected = parsed.find(w => w.id === s.activeWorkspaceId) ?? parsed[0]!;
          chosenId = selected.id;
          const wsChanged = selected.id !== s.activeWorkspaceId;
          return {
            ...s,
            workspaces: parsed,
            activeWorkspaceId: selected.id,
            activeWorkspace: selected.path,
            draft: s.activeSessionId ? s.draft : this.#selectComposer(`workspace:${selected.id}`),
            ...(wsChanged
              ? {
                  workspacePlugins: [],
                  mountedWorkspacePlugins: [],
                }
              : {}),
          };
        });
        if (chosenId) {
          void this.refreshWorkspacePlugins(chosenId);
        }
      }
    } catch (error) {
      this.store.setState(s => ({ ...s, lastError: error instanceof Error ? error.message : String(error) }));
    }
  }

  async browseWorkspace(location: WorkspaceLocation, path: string | null): Promise<DirectoryListing> {
    const result = await this.mux.call<{ Ok: DirectoryListing } | { Err: string }>(
      "/api/v2/rsi-directory-picker-api/5/directory-picker/list/2/read",
      { location, request: { path } },
    );
    if ("Err" in result) throw new Error(result.Err);
    return result.Ok;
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

  selectWorkspace(workspaceId: string): void {
    const snap = this.store.getSnapshot();
    const ws = snap.workspaces.find(w => w.id === workspaceId);
    if (!ws) return;
    const wsChanged = ws.id !== snap.activeWorkspaceId;
    this.store.setState(s => ({
      ...s,
      activeWorkspaceId: ws.id,
      activeWorkspace: ws.path,
      ...(wsChanged
        ? {
            workspacePlugins: [],
            mountedWorkspacePlugins: [],
          }
        : {}),
    }));
    if (wsChanged) {
      void this.refreshWorkspacePlugins(ws.id);
    }
    const matching = snap.sessions.find(s =>
      s.workspaceId ? s.workspaceId === ws.id : sameWorkspace(ws, s.workspaceCoordinates),
    );
    if (matching) {
      void this.selectSession(matching.sessionId, matching.headerKey ?? null);
    } else {
      this.#selectionSeq += 1;
      this.#disposeSessionStreams();
      const draft = this.#selectComposer(`workspace:${ws.id}`);
      this.store.setState(s => ({
        ...s,
        activeSessionId: null,
        draft,
        lastError: draft.error,
        autocompleteSuggestions: [],
        activeHeaderKey: null,
        activeSessionRunning: false,
        sessionModelSelection: null,
        sessionModelUnavailableReason: null,
        sessionCommandRevision: null,
        turnModelOverride: null,
        entries: [],
        earlierHistoryBefore: null,
        loadingEarlierHistory: false,
        liveEntries: [],
        liveSurfaces: [],
        approvals: [],
        questions: [],
      }));
    }
  }

  async refreshRecentSessions(): Promise<void> {
    try {
      const res = await this.mux.call<{
        sessions?: Array<Record<string, unknown>>;
        items?: Array<Record<string, unknown>>;
      }>(`/api/v2/${SESSION_API}/session/recent/11/read`, { after: null, limit: 50 });
      const rawList = res?.sessions ?? res?.items ?? [];
      const items = rawList.map((raw): SessionSummaryItem => {
        const header = (raw.header ?? raw) as Record<string, unknown>;
        const coords = header.coordinates as WorkspaceCoordinates | undefined;
        const change = raw.working_directory as { coordinates?: { path: string } } | undefined;
        const sid = String(raw.session_id ?? header.session_id ?? header.id ?? "");
        const cwd = String(
          change?.coordinates?.path ??
            header.working_directory ??
            header.canonical_cwd ??
            coords?.path ??
            "/",
        );
        return {
          sessionId: sid,
          headerKey: typeof raw.header_key === "string" ? raw.header_key : undefined,
          title: String(raw.title ?? header.title ?? (sid.slice(0, 14) || "Session")),
          cwd,
          workspaceCoordinates: coords,
          workspaceId:
            typeof raw.workspace_id === "string"
              ? raw.workspace_id
              : typeof header.workspace_id === "string"
                ? header.workspace_id
                : undefined,
          attention: Boolean(raw.attention ?? false),
          updatedAtMs: Number(raw.last_activity_ms ?? header.created_at_ms ?? Date.now()),
        };
      });
      const seenIds = new Set(items.map(i => i.sessionId));
      for (const id of seenIds) {
        this.#localDrafts.delete(id);
      }
      const pendingDrafts = [...this.#localDrafts.values()].sort(
        (a, b) => b.updatedAtMs - a.updatedAtMs,
      );
      const merged = [...pendingDrafts, ...items];
      this.store.setState(s => ({
        ...s,
        sessions: merged,
      }));
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
    }
  }

  async createSession(
    workspaceIdOverride?: string,
    fork?: Record<string, unknown> | null,
    inherit?: ComposerDraft,
  ): Promise<string | null> {
    const selection = this.#selectionSeq;
    let wsId = workspaceIdOverride ?? this.store.getSnapshot().activeWorkspaceId;
    if (!wsId) {
      await this.refreshWorkspaces();
      wsId = this.store.getSnapshot().activeWorkspaceId;
    }
    if (!wsId) {
      this.store.setState(s => ({ ...s, lastError: "No registered workspace available" }));
      return null;
    }
    const freshSessionId = `sess_${randomHex(16)}`;
    try {
      const payload: Record<string, unknown> = {
        workspace_id: wsId,
        session_id: freshSessionId,
        agent_preset_id: null,
        ...(fork ? { fork } : {}),
      };
      const res = await this.mux.call<Record<string, unknown>>(
        `/api/v2/${SESSION_API}/session/create/12/mutation`,
        payload,
      );
      const draft = (res?.draft ?? {}) as Record<string, unknown>;
      const draftHeader = (draft.header ?? res?.header ?? {}) as Record<string, unknown>;
      const sessionId = String(
        res?.session_id ??
          draftHeader.session_id ??
          (res?.creation as Record<string, unknown>)?.session_id ??
          freshSessionId,
      );
      const headerKey: string | null =
        typeof (res?.target as Record<string, unknown>)?.header_key === "string"
          ? String((res.target as Record<string, unknown>).header_key)
          : null;
      if (sessionId) {
        const snap = this.store.getSnapshot();
        const draftItem: SessionSummaryItem = {
          sessionId,
          headerKey: headerKey ?? undefined,
          title: sessionId.slice(0, 14) || "Session",
          cwd: snap.activeWorkspace || "/",
          workspaceId: wsId,
          attention: false,
          updatedAtMs: Date.now(),
        };
        this.#localDrafts.set(sessionId, draftItem);
        this.store.setState(s => ({
          ...s,
          sessions: [draftItem, ...s.sessions.filter(i => i.sessionId !== sessionId)],
        }));
        if (selection === this.#selectionSeq) await this.selectSession(sessionId, headerKey, inherit);
        await this.refreshRecentSessions();
      }
      return sessionId || null;
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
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

  async #resolveSessionAttachment(
    sessionId: string,
  ): Promise<{ headerKey: string | null; workspaceCoordinates?: WorkspaceCoordinates }> {
    try {
      const { jsonBytes } = await this.mux.callRaw(
        `/api/v2/${SESSION_API}/session/attach/9/read`,
        { session_id: sessionId },
      );
      if (jsonBytes.byteLength > 0) {
        const headerKey = await sha256Hex(jsonBytes);
        let workspaceCoordinates: WorkspaceCoordinates | undefined;
        try {
          const parsed = JSON.parse(utf8Decoder.decode(jsonBytes)) as Record<string, unknown>;
          const header = (parsed.header ?? parsed) as Record<string, unknown>;
          workspaceCoordinates = header.coordinates as WorkspaceCoordinates | undefined;
        } catch {
          // Minimal mock tests may return non-JSON attach bytes.
        }
        return { headerKey, workspaceCoordinates };
      }
    } catch {
      // Fallback when running against minimal mock tests.
    }
    return { headerKey: null };
  }

  async resolveHeaderKey(sessionId: string): Promise<string | null> {
    const attached = await this.#resolveSessionAttachment(sessionId);
    return attached.headerKey;
  }

  #syncWorkspaceForSession(
    sessionId: string,
    attachedCoordinates?: WorkspaceCoordinates,
  ): void {
    const snap = this.store.getSnapshot();
    const item = snap.sessions.find(i => i.sessionId === sessionId);
    const coords = attachedCoordinates ?? item?.workspaceCoordinates;
    const matchedWs = item?.workspaceId
      ? snap.workspaces.find(w => w.id === item.workspaceId)
      : snap.workspaces.find(w => sameWorkspace(w, coords));
    if (!matchedWs && !coords) return;
    const targetWsId = matchedWs?.id ?? null;
    const targetWsPath = matchedWs?.path ?? coords!.path;
    if (targetWsId === snap.activeWorkspaceId && targetWsPath === snap.activeWorkspace) {
      return;
    }
    this.#disposeWorkspacePluginsStream();
    this.store.setState(s => ({
      ...s,
      activeWorkspaceId: targetWsId,
      activeWorkspace: targetWsPath,
      workspacePlugins: [],
      mountedWorkspacePlugins: [],
    }));
    if (targetWsId) void this.refreshWorkspacePlugins(targetWsId);
  }

  async selectSession(sessionId: string, headerKey: string | null = null, inherit?: ComposerDraft): Promise<void> {
    const seq = ++this.#selectionSeq;
    this.#durableTurnRunning = false;
    this.#disposeSessionStreams();
    const liveDecoder = new ModelLiveDecoder();
    const reconciler = new LiveTurnReconciler();
    const seenUserTurns = new Set<string>();
    const toolIntentsByEffect = new Map<string, { name: string; arguments: unknown }>();
    this.#reconciler = reconciler;
    this.#seenUserTurns = seenUserTurns;
    this.#toolIntentsByEffect = toolIntentsByEffect;

    if (this.#terminal && this.#terminal.sessionId !== sessionId) {
      this.#terminal = null;
    }

    this.#syncWorkspaceForSession(sessionId);
    const draft = this.#selectComposer(`session:${sessionId}`, inherit);

    this.store.setState(s => ({
      ...s,
      activeSessionId: sessionId,
      draft,
      lastError: draft.error,
      autocompleteSuggestions: [],
      activeSessionRunning: false,
      activeHeaderKey: headerKey,
      sessionModelSelection: null,
      sessionModelUnavailableReason: null,
      sessionCommandRevision: null,
      turnModelOverride: null,
      entries: [],
      earlierHistoryBefore: null,
      loadingEarlierHistory: false,
      liveEntries: [],
      liveSurfaces: [],
      approvals: [],
      questions: [],
      terminalOpen: Boolean(this.#terminal && this.#terminal.sessionId === sessionId),
      terminalOutput: this.#terminal?.sessionId === sessionId ? s.terminalOutput : "",
    }));

    let resolvedHeaderKey = headerKey;
    if (!resolvedHeaderKey) {
      const attached = await this.#resolveSessionAttachment(sessionId);
      if (seq !== this.#selectionSeq) return;
      resolvedHeaderKey = attached.headerKey;
      this.#syncWorkspaceForSession(sessionId, attached.workspaceCoordinates);
    } else if (seq !== this.#selectionSeq) {
      return;
    }

    this.store.setState(s => ({
      ...s,
      activeHeaderKey: resolvedHeaderKey,
    }));

    const durableSeq = await this.loadSessionHistory(
      sessionId,
      resolvedHeaderKey,
      seq,
      seenUserTurns,
      reconciler,
      toolIntentsByEffect,
    );
    if (seq !== this.#selectionSeq) return;

    void this.refreshInteractions(sessionId, resolvedHeaderKey, seq);
    void this.refreshSessionModelAndRevision(sessionId, resolvedHeaderKey, seq);

    if (this.mux.connected && resolvedHeaderKey) {
      const target = { session_id: sessionId, header_key: resolvedHeaderKey };
      const unsubModel = this.mux.subscribe<{ target: unknown; body: ModelLivePage }>(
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
      const unsubObserve = this.mux.subscribe<{ target: unknown; body: Record<string, unknown> }>(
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
              const horizon = Number(obs.durable_fact_seq ?? 0);
              const added: ConversationEntry[] = [];
              const signals = parseFactIntoEntries(
                obs.fact as Record<string, unknown>,
                added,
                seenUserTurns,
                reconciler,
                horizon,
                toolIntentsByEffect,
              );
              if (signals.sawInteractionHint) {
                void this.refreshInteractions(sessionId, resolvedHeaderKey, seq);
              }
              if (added.length > 0 || signals.sawTurnTerminal || signals.sawTurnAccepted) {
                if (signals.sawTurnTerminal) {
                  this.#durableTurnRunning = false;
                } else if (signals.sawTurnAccepted) {
                  this.#durableTurnRunning = true;
                }
                const liveEntries = this.#liveEntries(reconciler);
                this.store.setState(s => {
                  const hasUser = added.some(entry => entry.role === "user");
                  const durable = hasUser ? s.entries.filter(e => !e.id.startsWith("optimistic-")) : s.entries;
                  const existingIds = added.length > 1 ? new Set(durable.map(entry => entry.id)) : null;
                  const fresh = added.filter(entry => existingIds
                    ? !existingIds.has(entry.id)
                    : !durable.some(existing => existing.id === entry.id));
                  return {
                    ...s, liveEntries,
                    activeSessionRunning: this.#durableTurnRunning || liveEntries.length > 0,
                    entries: fresh.length ? [...durable, ...fresh] : durable,
                  };
                });
                if (added.some(e => e.historicalSurface) || signals.sawTurnTerminal) {
                  this.#ensureSurfacesSubscription(sessionId, resolvedHeaderKey, seq);
                  if (!this.#surfacesStreamOpen) {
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
            if (seq !== this.#selectionSeq || err.kind === "disconnected") return;
            this.store.setState(s => ({ ...s, lastError: err.message }));
          },
        },
      );
      this.#sessionUnsubs.push(unsubModel, unsubObserve);
      this.#ensureSurfacesSubscription(sessionId, resolvedHeaderKey, seq);
    } else if (resolvedHeaderKey) {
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
      this.#surfacesStreamOpen
    ) {
      return;
    }
    this.#surfacesStreamOpen = true;
    const unsubSurfaces = this.mux.subscribe<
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
          this.#surfacesStreamOpen = false;
          this.store.setState(s =>
            s.liveSurfaces.length === 0 ? s : { ...s, liveSurfaces: [] },
          );
        },
        onEnd: () => {
          if (seq !== this.#selectionSeq) return;
          this.#surfacesStreamOpen = false;
        },
      },
    );
    this.#sessionUnsubs.push(unsubSurfaces);
  }

  async #readHistoryPage(sessionId: string, headerKey: string | null, before: number | null) {
    const target = headerKey ? { session_id: sessionId, header_key: headerKey } : { session_id: sessionId };
    type Page = { facts?: Record<string, unknown>[]; durable_seq?: number; has_more?: boolean };
    const reply = await this.mux.call<Page & { body?: Page }>(
      `/api/v2/${SESSION_API}/session/history/7/read`, { target, input: { before, limit: 128 } },
    );
    const page = reply.body ?? reply;
    const facts = page.facts ?? [];
    return { facts, durableSeq: page.durable_seq ?? 0, before: page.has_more ? Number(facts[0]!.seq) : null };
  }

  async loadEarlierHistory(): Promise<void> {
    const { activeSessionId, activeHeaderKey, earlierHistoryBefore, loadingEarlierHistory } = this.store.getSnapshot();
    if (!activeSessionId || earlierHistoryBefore === null || loadingEarlierHistory) return;
    const selection = this.#selectionSeq;
    this.store.setState(s => ({ ...s, loadingEarlierHistory: true }));
    try {
      const page = await this.#readHistoryPage(activeSessionId, activeHeaderKey, earlierHistoryBefore);
      if (selection !== this.#selectionSeq) return;
      const older: ConversationEntry[] = [];
      const userTurns = new Set<string>();
      const intents = new Map<string, { name: string; arguments: unknown }>();
      for (const fact of page.facts) parseFactIntoEntries(fact, older, userTurns, null, page.durableSeq, intents);
      for (const turn of userTurns) this.#seenUserTurns.add(turn);
      for (const [id, intent] of intents) this.#toolIntentsByEffect.set(id, intent);
      this.store.setState(s => {
        for (const entry of s.entries) {
          if (entry.role === "user" && entry.turnId && userTurns.has(entry.turnId)) continue;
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
        return { ...s, entries: older, earlierHistoryBefore: page.before, loadingEarlierHistory: false };
      });
    } catch (err) {
      if (selection === this.#selectionSeq) this.store.setState(s => ({
        ...s, loadingEarlierHistory: false, lastError: err instanceof Error ? err.message : String(err),
      }));
    }
  }

  async loadSessionHistory(
    sessionId: string,
    headerKey: string | null,
    expectedSeq = this.#selectionSeq,
    seenUserTurns = this.#seenUserTurns,
    reconciler = this.#reconciler,
    toolIntentsByEffect = this.#toolIntentsByEffect,
  ): Promise<number> {
    try {
      const {facts, durableSeq, before} = await this.#readHistoryPage(sessionId, headerKey, null);
      if (expectedSeq !== this.#selectionSeq) return 0;
      const entries: ConversationEntry[] = [];

      let running = false;
      for (const f of facts) {
        const sig = parseFactIntoEntries(
          f,
          entries,
          seenUserTurns,
          reconciler,
          durableSeq,
          toolIntentsByEffect,
        );
        if (sig.sawTurnAccepted) running = true;
        if (sig.sawTurnTerminal) running = false;
      }

      this.store.setState(s => ({ ...s, entries, earlierHistoryBefore: before, activeSessionRunning: running }));
      return durableSeq;
    } catch {
      return 0;
    }
  }

  async refreshInteractions(
    sessionId: string,
    headerKey: string | null,
    expectedSeq = this.#selectionSeq,
  ): Promise<void> {
    if (!headerKey) return;
    const target = { session_id: sessionId, header_key: headerKey };
    try {
      const [appRes, qRes] = await Promise.all([
        this.mux
          .call<{ body?: Array<Record<string, unknown>> }>(
            `/api/v2/${SESSION_API}/session/approvals/1/read`,
            { target, input: null },
          )
          .catch(() => null),
        this.mux
          .call<{ body?: Array<Record<string, unknown>> }>(
            `/api/v2/${SESSION_API}/session/questions/2/read`,
            { target, input: null },
          )
          .catch(() => null),
      ]);
      if (expectedSeq !== this.#selectionSeq) return;
      const approvals: PendingApprovalItem[] = (appRes?.body ?? []).map(a => {
        const review = (a.review ?? {}) as Record<string, unknown>;
        return {
          id: String(a.id ?? ""),
          ownerSessionId: typeof a.session_id === "string" ? a.session_id : sessionId,
          toolName: String(a.tool_name ?? review.tool ?? a.tool ?? "tool"),
          summary: String(a.reason ?? a.summary ?? JSON.stringify(a)),
        };
      });
      const questions: PendingQuestionItem[] = (qRes?.body ?? []).map(q => {
        const rawQuestions = Array.isArray(q.questions)
          ? (q.questions as Array<Record<string, unknown>>)
          : [{ id: "q1", prompt: String(q.question ?? q.prompt ?? ""), options: [] }];
        return {
          id: String(q.id ?? ""),
          questions: rawQuestions.map((item, idx) => ({
            id: String(item.id ?? `q${idx + 1}`),
            header: typeof item.header === "string" ? item.header : undefined,
            prompt: String(item.prompt ?? item.question ?? ""),
            options: Array.isArray(item.options) ? item.options.map(String) : [],
          })),
        };
      });
      this.store.setState(s => ({ ...s, approvals, questions }));
    } catch {
      // Optional interaction poll.
    }
  }

  async answerApproval(approvalId: string, approved: boolean): Promise<boolean> {
    const { activeSessionId, activeHeaderKey, approvals } = this.store.getSnapshot();
    if (!activeSessionId || !activeHeaderKey) return false;
    const item = approvals.find(a => a.id === approvalId);
    const target = { session_id: activeSessionId, header_key: activeHeaderKey };
    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/answer-approval/1/mutation`, {
        target,
        input: {
          owner: item?.ownerSessionId ?? activeSessionId,
          id: approvalId,
          decision: approved ? "allow_once" : "deny",
        },
      });
      this.store.setState(s => ({
        ...s,
        approvals: s.approvals.filter(a => a.id !== approvalId),
      }));
      return true;
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
      return false;
    }
  }

  async answerQuestion(questionId: string, answers: string[]): Promise<boolean> {
    const { activeSessionId, activeHeaderKey } = this.store.getSnapshot();
    if (!activeSessionId || !activeHeaderKey) return false;
    const cleaned = answers.map(a => a.trim());
    if (cleaned.length === 0 || cleaned.some(a => a.length === 0)) {
      this.store.setState(s => ({ ...s, lastError: "Please answer every question before submitting." }));
      return false;
    }
    const target = { session_id: activeSessionId, header_key: activeHeaderKey };
    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/answer-question/2/mutation`, {
        target,
        input: {
          id: questionId,
          answer: { answers: cleaned },
        },
      });
      this.store.setState(s => ({
        ...s,
        questions: s.questions.filter(q => q.id !== questionId),
      }));
      return true;
    } catch (err) {
      this.store.setState(s => ({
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
      const updatedHeaderKey = await this.resolveHeaderKey(activeSessionId);
      if (!selected()) return {};
      if (updatedHeaderKey && updatedHeaderKey !== activeHeaderKey) {
        await this.selectSession(activeSessionId, updatedHeaderKey);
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
              await this.selectSession(activeSessionId, updatedHeaderKey);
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

  removePendingAttachment(fileId: string): void {
    this.store.getSnapshot().draft.media.setState(s => ({
      ...s,
      files: s.files.filter(a => a.id !== fileId),
    }));
  }

  async setMessageFeedback(
    effectOrMessageId: string,
    rating: "positive" | "negative" | null,
    note?: string,
  ): Promise<void> {
    const { activeSessionId, activeHeaderKey, entries } = this.store.getSnapshot();
    if (!activeSessionId) return;
    const entry = entries.find(
      e => e.id === effectOrMessageId || e.effectId === effectOrMessageId,
    );
    const messageSeq = entry?.factSeq ?? 1;
    const ifVersion = entry?.feedbackVersion ?? null;
    const target = activeHeaderKey
      ? { session_id: activeSessionId, header_key: activeHeaderKey }
      : { session_id: activeSessionId };

    const prevRating = entry?.rating ?? null;
    this.store.setState(s => ({
      ...s,
      entries: s.entries.map(e =>
        e.id === effectOrMessageId || e.effectId === effectOrMessageId ? { ...e, rating } : e,
      ),
    }));

    try {
      const res = await this.mux.call<Record<string, unknown>>(
        `/api/v2/${SESSION_API}/session/change-message-feedback/1/mutation`,
        {
          target,
          input: {
            message_seq: messageSeq,
            if_version: ifVersion,
            value:
              rating === null
                ? null
                : {
                    rating,
                    ...(note && note.trim() ? { note: note.trim() } : {}),
                  },
          },
        },
      );
      const outcome = (res?.body ?? res ?? {}) as Record<string, unknown>;
      const current = (outcome.current ?? null) as {
        version?: number;
        value?: { rating?: "positive" | "negative" };
      } | null;
      const reconciledRating =
        outcome.status === "saved" || outcome.status === "conflict"
          ? (current?.value?.rating ?? null)
          : rating;
      const reconciledVersion =
        typeof current?.version === "number" ? current.version : entry?.feedbackVersion;

      this.store.setState(s => ({
        ...s,
        entries: s.entries.map(e =>
          e.id === effectOrMessageId || e.effectId === effectOrMessageId
            ? {
                ...e,
                rating: reconciledRating,
                feedbackVersion: reconciledVersion,
              }
            : e,
        ),
      }));
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        entries: s.entries.map(e =>
          e.id === effectOrMessageId || e.effectId === effectOrMessageId
            ? { ...e, rating: prevRating }
            : e,
        ),
        lastError: String(err instanceof Error ? err.message : err),
      }));
    }
  }

  async completeFileReference(prefix: string): Promise<string[]> {
    const { activeSessionId, activeHeaderKey, draft } = this.store.getSnapshot();
    const input = draft.text;
    if (!activeSessionId || !activeHeaderKey) return [];
    const target = { session_id: activeSessionId, header_key: activeHeaderKey };
    try {
      const res = await this.mux.call<{
        body?: { items?: Array<{ path?: string; display?: string }> };
        matches?: Array<{ path?: string; display?: string }>;
      }>(`/api/v2/${FILES_API}/files/complete-reference/1/read`, {
        target,
        input: { query: prefix },
      });
      if (this.store.getSnapshot().draft !== draft || draft.text !== input) return [];
      const rawItems: Array<{ path?: string; display?: string }> =
        res?.body?.items ?? res?.matches ?? [];
      const matches = rawItems.map(m => m.display ?? decodeHexPath(m.path ?? ""));
      this.store.setState(s => ({ ...s, autocompleteSuggestions: matches }));
      return matches;
    } catch {
      return [];
    }
  }

  async loadDiffReview(filePath?: string): Promise<void> {
    const snap = this.store.getSnapshot();
    const { activeSessionId, activeWorkspaceId, workspaces, activeWorkspace } = snap;
    if (!activeSessionId) {
      this.store.setState(s => ({
        ...s,
        reviewStatus: "ready",
        reviewFiles: [],
        reviewFile: filePath ?? null,
        reviewHunks: [],
      }));
      return;
    }
    try {
      const wsItem = workspaces.find(w => w.id === activeWorkspaceId) ?? {
        path: activeWorkspace,
        locationKind: "local" as const,
      };
      const workspaceKey = await computeWorkspaceKey(wsItem);
      const scope = {
        workspace: workspaceKey,
        conversation: { kind: "native", id: activeSessionId },
      };

      let latest: { id: string; phase?: string } | undefined;
      for (let attempt = 0; attempt < 8; attempt += 1) {
        const listRaw = await this.mux.call<unknown>(
          `/api/v2/${REVIEW_API}/workspace_review/list/1/read`,
          {
            operation: "list",
            scope,
            after: null,
          },
        );
        const listRes = (((listRaw as { Ok?: unknown })?.Ok ?? listRaw) ?? {}) as {
          kind?: string;
          items?: Array<{ id: string; phase?: string }>;
        };
        const items = listRes?.items ?? [];
        const candidate = items.at(-1);
        if (!candidate) {
          latest = undefined;
          break;
        }
        latest = candidate;
        if (candidate.phase !== "pending") {
          break;
        }
        await new Promise(r => setTimeout(r, 75));
      }
      if (!latest?.id) {
        this.store.setState(s => ({
          ...s,
          reviewStatus: "ready",
          reviewFiles: [],
          reviewFile: filePath ?? null,
          reviewHunks: [],
        }));
        return;
      }

      const filesRaw = await this.mux.call<unknown>(
        `/api/v2/${REVIEW_API}/workspace_review/files/1/read`,
        {
          operation: "files",
          scope,
          id: latest.id,
          offset: 0,
        },
      );
      const filesRes = (((filesRaw as { Ok?: unknown })?.Ok ?? filesRaw) ?? {}) as {
        kind?: string;
        files?: Array<{ path: string; previous_path?: string | null; added?: number; removed?: number }>;
      };
      if (filesRes?.kind === "expired") {
        this.store.setState(s => ({
          ...s,
          reviewStatus: "expired",
          reviewFiles: [],
          reviewFile: filePath ?? null,
          reviewHunks: [],
        }));
        return;
      }
      const reviewFiles: ReviewChangedFile[] = (filesRes?.files ?? []).map(f => ({
        path: f.path,
        previousPath: f.previous_path ?? undefined,
        added: Number(f.added ?? 0),
        removed: Number(f.removed ?? 0),
      }));
      const targetPath = filePath ?? snap.reviewFile ?? reviewFiles[0]?.path ?? null;
      if (!targetPath) {
        this.store.setState(s => ({
          ...s,
          reviewStatus: "ready",
          reviewFiles,
          reviewFile: null,
          reviewHunks: [],
        }));
        return;
      }

      const parser = new StreamingDiffParser();
      let offset = 0;
      const maxPages = 64;
      for (let pageIdx = 0; pageIdx < maxPages; pageIdx += 1) {
        const diffRaw = await this.mux.call<unknown>(
          `/api/v2/${REVIEW_API}/workspace_review/diff/1/read`,
          {
            operation: "diff",
            scope,
            id: latest.id,
            path: targetPath,
            offset,
          },
        );
        const diffRes = (((diffRaw as { Ok?: unknown })?.Ok ?? diffRaw) ?? {}) as {
          kind?: string;
          expired?: boolean;
          text?: string;
          has_more?: boolean;
          next_offset?: number;
        };
        if (diffRes?.kind === "expired" || diffRes?.expired) {
          this.store.setState(s => ({
            ...s,
            reviewStatus: "expired",
            reviewFiles,
            reviewFile: targetPath,
            reviewHunks: [],
          }));
          return;
        }
        if (typeof diffRes?.text === "string" && diffRes.text.length > 0) {
          parser.pushChunk(diffRes.text);
        }
        if (!diffRes?.has_more || typeof diffRes.next_offset !== "number" || diffRes.next_offset <= offset) {
          break;
        }
        offset = diffRes.next_offset;
      }

      this.store.setState(s => ({
        ...s,
        reviewStatus: "ready",
        reviewFiles,
        reviewFile: targetPath,
        reviewHunks: parser.finish(),
      }));
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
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
      const res = await this.mux.call<Record<string, unknown>>(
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
      const unwrapped = ((res as { Ok?: unknown })?.Ok ?? res ?? {}) as Record<string, unknown>;
      const body = (unwrapped?.body ?? unwrapped) as Record<string, unknown>;
      const attached = (
        body.type === "attached" && body.value && typeof body.value === "object"
          ? body.value
          : body.attached ?? body
      ) as Record<string, unknown>;
      const terminalObj = (attached.terminal ?? {}) as Record<string, unknown>;
      const terminalId = String(terminalObj.id ?? "");
      const attachmentId = String(attached.id ?? "");
      if (!terminalId || !attachmentId) {
        throw new Error("PTY terminal attachment missing live coordinates");
      }
      this.#terminal = {
        sessionId: activeSessionId,
        key,
        terminalId,
        attachmentId,
        epoch: Number(attached.epoch ?? terminalObj.controller_epoch ?? 1),
        streamEpoch: Number(attached.stream_epoch ?? terminalObj.stream_epoch ?? 1),
        cursor: 0,
        sequence: 1,
        ansiPending: "",
      };
      this.store.setState(s => ({ ...s, terminalOpen: true }));
      await this.readTerminalOutputOnce();
      return true;
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
      return false;
    }
  }

  async readTerminalOutputOnce(): Promise<string> {
    const binding = this.#terminal;
    const { activeHeaderKey } = this.store.getSnapshot();
    if (!binding || !activeHeaderKey || !this.mux.connected) return "";
    const target = { session_id: binding.sessionId, header_key: activeHeaderKey };
    const page = await new Promise<Record<string, unknown> | null>(resolve => {
      let settled = false;
      let captured: Record<string, unknown> | null = null;
      this.mux.subscribe<Record<string, unknown>>(
        `/api/v2/${SESSION_API}/session/terminal-output/3/stream`,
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
            },
          },
        },
        {
          onItem: item => {
            if (!captured) {
              const unwrapped = ((item as { Ok?: unknown })?.Ok ?? item) as Record<string, unknown>;
              captured = (unwrapped?.body ?? unwrapped) as Record<string, unknown>;
            }
          },
          onError: () => {
            if (!settled) {
              settled = true;
              resolve(captured);
            }
          },
          onEnd: () => {
            if (!settled) {
              settled = true;
              resolve(captured);
            }
          },
        },
      );
    });
    if (!page) return "";
    const output = (
      page.type === "output" && page.value && typeof page.value === "object"
        ? page.value
        : page.output ?? page
    ) as Record<string, unknown>;
    if (typeof output.stream_epoch === "number" && output.stream_epoch > 0) {
      binding.streamEpoch = output.stream_epoch;
    }
    const chunkText =
      typeof output.text === "string"
        ? output.text
        : typeof output.data === "string"
          ? output.data
          : Array.isArray(output.bytes)
            ? utf8Decoder.decode(new Uint8Array((output.bytes as number[]).map(n => Number(n) & 0xff)))
            : "";
    if (typeof output.next_cursor === "number") {
      binding.cursor = output.next_cursor;
    } else if (chunkText) {
      binding.cursor += utf8Encoder.encode(chunkText).byteLength;
    }
    if (output.reset === true) {
      binding.ansiPending = "";
      const stripped = stripTerminalAnsiChunk("", chunkText);
      binding.ansiPending = stripped.pending;
      this.store.setState(s => ({
        ...s,
        terminalOutput: stripped.visible.slice(-65_536),
      }));
      return stripped.visible;
    }
    if (chunkText) {
      const stripped = stripTerminalAnsiChunk(binding.ansiPending, chunkText);
      binding.ansiPending = stripped.pending;
      if (stripped.visible) {
        this.store.setState(s => ({
          ...s,
          terminalOutput: (s.terminalOutput + stripped.visible).slice(-65_536),
        }));
      }
      return stripped.visible;
    }
    return "";
  }

  async sendTerminalCommand(commandLine: string): Promise<void> {
    if (!this.#terminal) {
      const opened = await this.openTerminal();
      if (!opened) return;
    }
    const binding = this.#terminal;
    const { activeHeaderKey } = this.store.getSnapshot();
    if (!binding || !activeHeaderKey) return;
    const target = { session_id: binding.sessionId, header_key: activeHeaderKey };
    const normalized = commandLine.endsWith("\n") ? commandLine : `${commandLine}\n`;
    const bytes = Array.from(utf8Encoder.encode(normalized));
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
      for (let attempt = 0; attempt < 15; attempt += 1) {
        const read = await this.readTerminalOutputOnce();
        if (read.length > 0 && attempt >= 1) break;
        await new Promise(r => setTimeout(r, 40));
      }
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
    }
  }

  async closeTerminal(): Promise<void> {
    const binding = this.#terminal;
    const { activeHeaderKey } = this.store.getSnapshot();
    this.#terminal = null;
    this.store.setState(s => ({ ...s, terminalOpen: false }));
    if (!binding || !activeHeaderKey) return;
    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/terminal/3/mutation`, {
        target: { session_id: binding.sessionId, header_key: activeHeaderKey },
        input: { type: "close_key", key: binding.key },
      });
    } catch {
      // Best-effort close on session/dock teardown.
    }
  }

  async refreshTasks(): Promise<void> {
    const { activeSessionId, activeHeaderKey } = this.store.getSnapshot();
    const tasks: TaskSummaryItem[] = [];
    try {
      const sched = await this.mux
        .call<{
          sessions?: Array<{
            position?: { session_id?: string };
            reminders?: Array<{
              executing?: boolean;
              rule?: { id?: string; prompt?: string; enabled?: boolean };
            }>;
          }>;
        }>(`/api/v2/${SESSION_API}/session/scheduled-tasks/3/read`, { after: null })
        .catch(() => null);
      for (const group of sched?.sessions ?? []) {
        for (const rem of group.reminders ?? []) {
          tasks.push({
            id: String(rem.rule?.id ?? randomHex(6)),
            kind: "reminder",
            label: String(rem.rule?.prompt ?? "Scheduled task"),
            status: rem.executing ? "running" : rem.rule?.enabled === false ? "paused" : "scheduled",
          });
        }
      }
      if (activeSessionId && activeHeaderKey) {
        const wf = await this.mux
          .call<{
            body?: { items?: Array<{ run_id?: string; status?: string; description?: string }> };
          }>(`/api/v2/${SESSION_API}/session/list-workflows/2/read`, {
            target: { session_id: activeSessionId, header_key: activeHeaderKey },
            input: { before: null, limit: 20 },
          })
          .catch(() => null);
        for (const item of wf?.body?.items ?? []) {
          tasks.push({
            id: String(item.run_id ?? randomHex(6)),
            kind: "workflow",
            label: String(item.description ?? item.run_id ?? "Workflow"),
            status: String(item.status ?? "active"),
          });
        }
      }
    } catch {
      // Optional tasks surface.
    }
    this.store.setState(s => ({ ...s, tasks }));
  }

  async refreshSessionModelAndRevision(
    sessionId: string,
    headerKey: string | null,
    expectedSeq = this.#selectionSeq,
  ): Promise<void> {
    if (!headerKey) return;
    const target = { session_id: sessionId, header_key: headerKey };
    try {
      const [metricsRes, commandsRes] = await Promise.all([
        this.mux
          .call<{ body?: Record<string, unknown> }>(
            `/api/v2/${SESSION_API}/session/metrics/1/read`,
            { target, input: null },
          )
          .catch(() => null),
        this.mux
          .call<{ body?: { revision?: CommandRevisionWire } }>(
            `/api/v2/${SESSION_API}/session/commands/2/read`,
            { target, input: null },
          )
          .catch(() => null),
      ]);
      if (expectedSeq !== this.#selectionSeq) return;

      const metricsBody = (metricsRes?.body ?? metricsRes ?? {}) as Record<string, unknown>;
      const currentModel = (metricsBody.current_model ?? null) as {
        selection?: ModelSelectionWire;
        availability?:
          | { status: "available"; description?: LanguageModelDescriptionWire }
          | { status: "unavailable"; reason?: string };
      } | null;

      if (
        currentModel?.availability?.status === "available" &&
        currentModel.availability.description?.model
      ) {
        const desc = currentModel.availability.description;
        this.setup.store.setState(s => ({
          ...s,
          descriptionsByRoute: {
            ...s.descriptionsByRoute,
            [modelRouteKey(desc.model)]: desc,
          },
        }));
      }

      const cmdBody = (commandsRes?.body ?? commandsRes ?? {}) as {
        revision?: CommandRevisionWire;
      };
      this.store.setState(s => ({
        ...s,
        sessionModelSelection: currentModel?.selection ?? s.sessionModelSelection,
        sessionModelUnavailableReason:
          currentModel?.availability?.status === "unavailable"
            ? String(currentModel.availability.reason ?? "Selected route is unavailable")
            : null,
        sessionCommandRevision: cmdBody.revision ?? s.sessionCommandRevision,
      }));
    } catch {
      // Optional read surface when running against minimal mock harnesses.
    }
  }

  setTurnModelOverride(override: ModelSelectionWire | null): void {
    this.store.setState(s => ({ ...s, turnModelOverride: override }));
    if (override) {
      void this.setup.describeModel(override.model);
    }
  }

  async selectSessionModel(selection: ModelSelectionWire): Promise<boolean> {
    const snap = this.store.getSnapshot();
    const { activeSessionId } = snap;
    if (!activeSessionId) {
      const ok = await this.setup.setDefaultConversationModel(
        selection.model,
        selection.reasoning_effort,
      );
      if (!ok && this.setup.store.getSnapshot().lastDiagnostic) {
        this.store.setState(s => ({
          ...s,
          lastError: this.setup.store.getSnapshot().lastDiagnostic,
        }));
      }
      return ok;
    }

    const headerKey = snap.activeHeaderKey ?? (await this.resolveHeaderKey(activeSessionId));
    if (!headerKey) {
      this.store.setState(s => ({
        ...s,
        lastError: "Unable to resolve active Session header key before selecting model.",
      }));
      return false;
    }

    let expectedRevision = this.store.getSnapshot().sessionCommandRevision;
    if (!expectedRevision) {
      await this.refreshSessionModelAndRevision(activeSessionId, headerKey);
      expectedRevision = this.store.getSnapshot().sessionCommandRevision;
    }
    if (!expectedRevision) {
      this.store.setState(s => ({
        ...s,
        lastError: "Session command revision is unavailable; refresh Session before selecting model.",
      }));
      return false;
    }

    const target = { session_id: activeSessionId, header_key: headerKey };
    const reused =
      this.#uncertainModelCommand &&
      this.#uncertainModelCommand.sessionId === activeSessionId &&
      this.#uncertainModelCommand.selection.model.deployment === selection.model.deployment &&
      this.#uncertainModelCommand.selection.model.model === selection.model.model &&
      this.#uncertainModelCommand.selection.reasoning_effort === selection.reasoning_effort
        ? this.#uncertainModelCommand.requestId
        : `model_sel_${randomHex(16)}`;

    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/select-model/1/mutation`, {
        target,
        input: {
          request_id: reused,
          expected_revision: expectedRevision,
          selection,
        },
      });
      this.#uncertainModelCommand = null;
      this.store.setState(s => ({
        ...s,
        sessionModelSelection: selection,
        sessionModelUnavailableReason: null,
        turnModelOverride: null,
      }));
      void this.setup.describeModel(selection.model);
      await this.refreshSessionModelAndRevision(activeSessionId, headerKey);
      return true;
    } catch (err) {
      if (err instanceof MuxCallError && err.kind === "outcome_unknown") {
        try {
          const statusRes = await this.mux.call<{ body?: unknown } | null>(
            `/api/v2/${SESSION_API}/session/command-status/1/read`,
            { target, input: reused },
          );
          const found = unwrapNullableSessionReply(statusRes);
          if (
            found &&
            (typeof found.request_id !== "string" || found.request_id === reused)
          ) {
            this.#uncertainModelCommand = null;
            this.store.setState(s => ({
              ...s,
              sessionModelSelection: selection,
              sessionModelUnavailableReason: null,
              turnModelOverride: null,
            }));
            await this.refreshSessionModelAndRevision(activeSessionId, headerKey);
            return true;
          }
          this.#uncertainModelCommand = null;
        } catch {
          this.#uncertainModelCommand = {
            sessionId: activeSessionId,
            requestId: reused,
            selection,
          };
        }
      } else {
        this.#uncertainModelCommand = null;
        if (err instanceof MuxCallError && err.kind === "domain") {
          await this.refreshSessionModelAndRevision(activeSessionId, headerKey);
        }
      }
      this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
      return false;
    }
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

  async loadProfileCatalog(profileOverride?: string | null): Promise<void> {
    try {
      const rootRes = await this.mux.call<Record<string, unknown>>(
        `/api/v2/${CONFIG_API}/profile-leaves/catalog/3/read`,
        { profile: null, after: null },
      );
      const page = ((rootRes as { Ok?: unknown })?.Ok ?? rootRes ?? {}) as Record<string, unknown>;
      const root = typeof page.root === "string" ? page.root : null;
      const profiles = Array.isArray(page.profiles) ? page.profiles.map(String) : [];
      const chosenProfile =
        profileOverride && profiles.includes(profileOverride)
          ? profileOverride
          : (this.store.getSnapshot().selectedProfile &&
              profiles.includes(this.store.getSnapshot().selectedProfile!))
            ? this.store.getSnapshot().selectedProfile
            : (profiles[0] ?? null);

      if (!root || !chosenProfile) {
        this.store.setState(s => ({
          ...s,
          writableRoot: null,
          writableProfiles: [],
          selectedProfile: null,
          profileLeaves: [],
        }));
        return;
      }

      const leavesRes = await this.mux.call<Record<string, unknown>>(
        `/api/v2/${CONFIG_API}/profile-leaves/catalog/3/read`,
        { profile: chosenProfile, after: null },
      );
      const leavesPage = ((leavesRes as { Ok?: unknown })?.Ok ?? leavesRes ?? {}) as Record<
        string,
        unknown
      >;
      const rawLeaves = Array.isArray(leavesPage.leaves)
        ? (leavesPage.leaves as Array<Record<string, unknown>>)
        : [];
      const profileLeaves: ProfileLeafItem[] = rawLeaves.map(l => {
        const target = (l.target ?? {}) as Record<string, unknown>;
        const allowed = Array.isArray(l.allowed) ? l.allowed.map(String) : [];
        return {
          leaf: String(target.leaf ?? ""),
          plugin: String(l.plugin ?? ""),
          enabled: Boolean(l.enabled),
          effectiveEnabled: Boolean(l.effective_enabled),
          canEnable: allowed.includes("enable"),
          canDisable: allowed.includes("disable"),
        };
      });

      this.store.setState(s => ({
        ...s,
        writableRoot: root,
        writableProfiles: profiles,
        selectedProfile: chosenProfile,
        profileLeaves,
      }));
    } catch {
      this.store.setState(s => ({
        ...s,
        writableRoot: null,
        writableProfiles: [],
        selectedProfile: null,
        profileLeaves: [],
      }));
    }
  }

  async applyProfileLeafToggles(desiredEnabledByLeaf: Record<string, boolean>): Promise<boolean> {
    const { writableRoot, selectedProfile, profileLeaves } = this.store.getSnapshot();
    if (!writableRoot || !selectedProfile) {
      this.store.setState(s => ({
        ...s,
        lastError: "No writable Host Profile selected.",
      }));
      return false;
    }
    try {
      const hostEpoch = this.mux.hostEpoch ?? (await this.mux.ensureHostEpoch());
      for (const item of profileLeaves) {
        const nextEnabled = desiredEnabledByLeaf[item.leaf];
        if (typeof nextEnabled !== "boolean" || nextEnabled === item.enabled) continue;
        if ((nextEnabled && !item.canEnable) || (!nextEnabled && !item.canDisable)) {
          throw new Error(`Missing configuration grant for ${selectedProfile}/${item.leaf}`);
        }
        const target = { root: writableRoot, profile: selectedProfile, leaf: item.leaf };
        const change = { kind: "enabled", enabled: nextEnabled };
        const prevRes = await this.mux.call<Record<string, unknown>>(
          `/api/v2/${CONFIG_API}/profile-leaves/preview/3/read`,
          { target, change },
        );
        const preview = ((prevRes as { Ok?: unknown })?.Ok ?? prevRes ?? {}) as Record<
          string,
          unknown
        >;
        const digest = typeof preview.digest === "string" ? preview.digest : "";
        if (!digest) {
          throw new Error(`Preview rejected for ${selectedProfile}/${item.leaf}`);
        }
        await this.mux.call(`/api/v2/${CONFIG_API}/profile-leaves/commit/3/mutation`, {
          host_epoch: hostEpoch,
          target,
          change,
          digest,
        });
      }
      await this.loadProfileCatalog(selectedProfile);
      return true;
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
      return false;
    }
  }

  #disposeSessionStreams(): void {
    this.#surfacesStreamOpen = false;
    for (const unsub of this.#sessionUnsubs) {
      unsub();
    }
    this.#sessionUnsubs = [];
  }

  dispose(): void {
    const token = this.#activeDesktopExportToken;
    this.#activeDesktopExportToken = null;
    if (token && this.#bridge) {
      void this.#bridge.exportCancel(token);
    }
    this.#unsubBridgeClose?.();
    this.#unsubBridgeClose = null;
    this.#disposeWorkspacePluginsStream();
    this.#disposeSessionStreams();
    this.mux.close();
  }
}
