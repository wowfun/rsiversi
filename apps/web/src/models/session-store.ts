import { MuxClient, randomHex, sha256Hex } from "../kernel/mux-client.ts";
import { createStore } from "../kernel/store.ts";
import { publishFileAttachment, type PublishedMediaAttachment } from "../kernel/streaming-upload.ts";
import {
  LiveTurnReconciler,
  ModelLiveDecoder,
  ModelPrefixDecoder,
  type ModelLivePage,
} from "./model-live.ts";
import { StreamingDiffParser, type ParsedDiffHunk } from "./review-diff.ts";

export interface WorkspaceItem {
  id: string;
  name: string;
  path: string;
}

export interface SessionSummaryItem {
  sessionId: string;
  headerKey?: string;
  title: string;
  cwd: string;
  workspaceId?: string;
  running: boolean;
  attention: boolean;
  parentSessionId?: string;
  updatedAtMs: number;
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

export interface PendingQuestionItem {
  id: string;
  prompt: string;
}

export interface WorkspaceTreeEntry {
  name: string;
  path: string;
  hexPath: string;
  kind: "file" | "directory";
}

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
  sandboxMode: "read_only" | "workspace_write" | "danger_full_access";
  selectedModel: string;
  entries: ConversationEntry[];
  pendingAttachments: PublishedMediaAttachment[];
  uploadingCount: number;
  approvals: PendingApprovalItem[];
  questions: PendingQuestionItem[];
  workspaceFiles: WorkspaceTreeEntry[];
  autocompleteSuggestions: string[];
  reviewStatus: "idle" | "ready" | "expired";
  reviewFile: string | null;
  reviewHunks: ParsedDiffHunk[];
  terminalOutput: string;
  nodeExecutablePath: string;
  enabledPluginBundles: string[];
  lastError: string | null;
}

const SESSION_API = "rsi-session-api/43";
const FILES_API = "rsi-session-files/7";
const WORKSPACE_API = "rsi-workspace-api/6";
const WORKSPACE_DEFAULT_API = "rsi-workspace-default-api/3";
const REVIEW_API = "rsi-workspace-review-api/6";
const CONFIG_API = "rsi-configuration-api/6";
const NAV_API = "rsi-navigation-api/10";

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

function parseFactIntoEntries(
  factWrapper: Record<string, unknown>,
  entries: ConversationEntry[],
  seenTurnsWithUserText: Set<string>,
  reconciler: LiveTurnReconciler,
  durableHorizon: number,
): void {
  const seq = Number(factWrapper.seq ?? 0);
  const factBody = (factWrapper.body ?? factWrapper) as Record<string, unknown>;
  const kind = String(factBody.type ?? "");
  const turnId = typeof factBody.turn_id === "string" ? factBody.turn_id : undefined;

  if (kind === "turn_accepted" && typeof factBody.text === "string") {
    if (turnId) seenTurnsWithUserText.add(turnId);
    entries.push({
      id: `user-${seq}`,
      role: "user",
      turnId,
      factSeq: seq,
      text: factBody.text,
    });
  } else if (kind === "input_message_claimed" && Array.isArray(factBody.content)) {
    if (turnId && seenTurnsWithUserText.has(turnId)) return;
    const textParts: string[] = [];
    for (const block of factBody.content as Array<Record<string, unknown>>) {
      if (block?.kind === "text" && typeof block.text === "string") {
        textParts.push(block.text);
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
  } else if (kind === "model_attempt_settled") {
    const effectId = String(factBody.effect_id ?? `eff-${seq}`);
    const tId = String(factBody.turn_id ?? "");
    const decoded =
      typeof factBody.summary_text === "string"
        ? { text: factBody.summary_text, reasoning: "" }
        : decodeSettledAttempt(factBody.attempt);
    reconciler.applyDurableTurn(
      { turnId: tId, effectId, settledFactSeq: seq, text: decoded.text },
      Math.max(durableHorizon, seq),
    );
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
  } else if (kind === "tool_result" || kind === "tool_contexts_claimed") {
    if (kind === "tool_result") {
      entries.push({
        id: `tool-${seq}`,
        role: "tool",
        turnId,
        factSeq: seq,
        toolName: String(factBody.name ?? "tool"),
        text: JSON.stringify(factBody.result ?? {}),
      });
    }
  }
}

export class WorkbenchController {
  readonly mux: MuxClient;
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
    sandboxMode: "workspace_write",
    selectedModel: "deepseek/deepseek-chat",
    entries: [],
    pendingAttachments: [],
    uploadingCount: 0,
    approvals: [],
    questions: [],
    workspaceFiles: [],
    autocompleteSuggestions: [],
    reviewStatus: "idle",
    reviewFile: null,
    reviewHunks: [],
    terminalOutput: "",
    nodeExecutablePath: "",
    enabledPluginBundles: [],
    lastError: null,
  });

  #liveDecoder = new ModelLiveDecoder();
  #reconciler = new LiveTurnReconciler();
  #seenUserTurns = new Set<string>();
  #sessionUnsubs: Array<() => void> = [];

  constructor(mux: MuxClient = new MuxClient()) {
    this.mux = mux;
    this.mux.onStatusChange(connected => {
      this.store.setState(s => ({ ...s, connected }));
    });
  }

  clearError(): void {
    this.store.setState(s => (s.lastError === null ? s : { ...s, lastError: null }));
  }

  async initialize(): Promise<void> {
    try {
      await this.mux.connect();
    } catch {
      // HTTP fallback remains operational while WebSocket reconnects.
    }
    await this.refreshWorkspaces();
    await this.refreshRecentSessions();
  }

  async refreshWorkspaces(): Promise<void> {
    try {
      let records: Array<Record<string, unknown>> = [];
      try {
        const listRes = await this.mux.call<unknown>(
          `/api/v2/${WORKSPACE_API}/workspace/list/6/read`,
          { after: null, limit: 64 },
        );
        if (Array.isArray(listRes)) {
          records = listRes as Array<Record<string, unknown>>;
        } else if (Array.isArray((listRes as { items?: unknown })?.items)) {
          records = (listRes as { items: Array<Record<string, unknown>> }).items;
        } else if (Array.isArray((listRes as { workspaces?: unknown })?.workspaces)) {
          records = (listRes as { workspaces: Array<Record<string, unknown>> }).workspaces;
        }
      } catch {
        // Proceed to default workspace initialization if empty or unavailable.
      }
      if (records.length === 0) {
        try {
          const defWs = await this.mux.call<Record<string, unknown> | null>(
            `/api/v2/${WORKSPACE_DEFAULT_API}/workspace-default/initialize/3/mutation`,
            {},
          );
          if (defWs && typeof defWs.id === "string") {
            records = [defWs];
          }
        } catch {
          // Non-fatal in mock test harnesses without workspace-default.
        }
      }
      if (records.length > 0) {
        const parsed: WorkspaceItem[] = records.map(r => {
          const coords = (r.coordinates ?? {}) as Record<string, unknown>;
          const path = String(coords.path ?? r.path ?? "/");
          return {
            id: String(r.id ?? path),
            name: String(r.name ?? (path.split(/[\\/]/).filter(Boolean).pop() || path)),
            path,
          };
        });
        this.store.setState(s => ({
          ...s,
          workspaces: parsed,
          activeWorkspaceId: s.activeWorkspaceId ?? parsed[0]!.id,
          activeWorkspace:
            parsed.find(w => w.id === s.activeWorkspaceId)?.path ?? parsed[0]!.path,
        }));
      }
    } catch {
      // Keep default workspace state on mock transports.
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
        const coords = (header.coordinates ?? {}) as Record<string, unknown>;
        const sid = String(raw.session_id ?? header.session_id ?? header.id ?? "");
        const cwd = String(
          raw.working_directory ??
            header.working_directory ??
            header.canonical_cwd ??
            coords.path ??
            "/",
        );
        const activity = (raw.activity ?? {}) as Record<string, unknown>;
        const running = Boolean(
          raw.running ?? raw.active ?? (activity.state && activity.state !== "idle"),
        );
        return {
          sessionId: sid,
          headerKey: typeof raw.header_key === "string" ? raw.header_key : undefined,
          title: String(raw.title ?? header.title ?? (sid.slice(0, 14) || "Session")),
          cwd,
          workspaceId: typeof header.workspace_id === "string" ? header.workspace_id : undefined,
          running,
          attention: Boolean(raw.attention ?? false),
          parentSessionId:
            typeof raw.parent_session_id === "string" ? raw.parent_session_id : undefined,
          updatedAtMs: Number(raw.last_activity_ms ?? header.created_at_ms ?? Date.now()),
        };
      });
      this.store.setState(s => ({
        ...s,
        sessions: items,
        activeSessionRunning:
          items.find(i => i.sessionId === s.activeSessionId)?.running ?? s.activeSessionRunning,
      }));
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
    }
  }

  async createSession(workspaceIdOverride?: string): Promise<string | null> {
    let wsId = workspaceIdOverride ?? this.store.getSnapshot().activeWorkspaceId;
    if (!wsId) {
      await this.refreshWorkspaces();
      wsId = this.store.getSnapshot().activeWorkspaceId;
    }
    const freshSessionId = `sess_${randomHex(16)}`;
    try {
      const payload = wsId
        ? { workspace_id: wsId, session_id: freshSessionId, agent_preset_id: null }
        : { workspace_id: "default", session_id: freshSessionId, agent_preset_id: null };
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
      let headerKey: string | null =
        typeof (res?.target as Record<string, unknown>)?.header_key === "string"
          ? String((res.target as Record<string, unknown>).header_key)
          : null;
      if (sessionId) {
        await this.selectSession(sessionId, headerKey);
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

  async resolveHeaderKey(sessionId: string): Promise<string | null> {
    try {
      const { jsonBytes } = await this.mux.callRaw(
        `/api/v2/${SESSION_API}/session/attach/9/read`,
        { session_id: sessionId },
      );
      if (jsonBytes.byteLength > 0) {
        return await sha256Hex(jsonBytes);
      }
    } catch {
      // Fallback when running against minimal mock tests.
    }
    return null;
  }

  async selectSession(sessionId: string, headerKey: string | null = null): Promise<void> {
    this.#disposeSessionStreams();
    this.#liveDecoder = new ModelLiveDecoder();
    this.#reconciler = new LiveTurnReconciler();
    this.#seenUserTurns.clear();

    const resolvedHeaderKey = headerKey ?? (await this.resolveHeaderKey(sessionId));

    this.store.setState(s => ({
      ...s,
      activeSessionId: sessionId,
      activeHeaderKey: resolvedHeaderKey,
      entries: [],
      approvals: [],
      questions: [],
    }));

    const durableSeq = await this.loadSessionHistory(sessionId, resolvedHeaderKey);
    void this.refreshInteractions(sessionId, resolvedHeaderKey);

    if (this.mux.connected && resolvedHeaderKey) {
      const target = { session_id: sessionId, header_key: resolvedHeaderKey };
      const unsubModel = this.mux.subscribe<{ target: unknown; body: ModelLivePage }>(
        `/api/v2/${SESSION_API}/session/model-observe/2/stream`,
        { target, input: null },
        {
          onItem: wrapper => {
            const page = (wrapper?.body ?? wrapper) as ModelLivePage;
            const snapshot = this.#liveDecoder.push(page);
            if (snapshot) {
              this.#reconciler.applyLiveSnapshot(snapshot);
              this.#syncReconciledLiveEntries(snapshot.status.state === "streaming");
            }
          },
          onError: () => {
            this.#liveDecoder.resetForReconnect();
          },
        },
      );
      const unsubObserve = this.mux.subscribe<{ target: unknown; body: Record<string, unknown> }>(
        `/api/v2/${SESSION_API}/session/observe/10/stream`,
        { target, input: { after_control_seq: 0, after_fact_seq: durableSeq } },
        {
          onItem: wrapper => {
            const obs = (wrapper?.body ?? wrapper) as Record<string, unknown>;
            if (obs?.kind === "fact" && obs.fact && typeof obs.fact === "object") {
              const horizon = Number(obs.durable_fact_seq ?? 0);
              const added: ConversationEntry[] = [];
              parseFactIntoEntries(
                obs.fact as Record<string, unknown>,
                added,
                this.#seenUserTurns,
                this.#reconciler,
                horizon,
              );
              if (added.length > 0) {
                this.store.setState(s => {
                  const existingIds = new Set(s.entries.map(e => e.id));
                  const filtered = s.entries.filter(
                    e => !e.streaming && !(e.id.startsWith("optimistic-") && added.some(a => a.role === "user")),
                  );
                  const fresh = added.filter(a => !existingIds.has(a.id));
                  return {
                    ...s,
                    activeSessionRunning: false,
                    entries: [...filtered, ...fresh],
                  };
                });
                this.#syncReconciledLiveEntries(false);
              }
            }
          },
        },
      );
      this.#sessionUnsubs.push(unsubModel, unsubObserve);
    }
  }

  async loadSessionHistory(sessionId: string, headerKey: string | null): Promise<number> {
    try {
      const target = headerKey
        ? { session_id: sessionId, header_key: headerKey }
        : { session_id: sessionId };
      const page = await this.mux.call<Record<string, unknown>>(
        `/api/v2/${SESSION_API}/session/history/7/read`,
        { target, input: { before: null, limit: 128 } },
      );
      const body = (page?.body ?? page) as Record<string, unknown>;
      const facts = (body?.facts ?? []) as Array<Record<string, unknown>>;
      const durableSeq = Number(body?.durable_seq ?? 0);
      const entries: ConversationEntry[] = [];

      for (const f of facts) {
        parseFactIntoEntries(f, entries, this.#seenUserTurns, this.#reconciler, durableSeq);
      }

      this.store.setState(s => ({ ...s, entries }));
      return durableSeq;
    } catch {
      return 0;
    }
  }

  async refreshInteractions(sessionId: string, headerKey: string | null): Promise<void> {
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
      const approvals: PendingApprovalItem[] = (appRes?.body ?? []).map(a => ({
        id: String(a.id ?? ""),
        ownerSessionId: typeof a.session_id === "string" ? a.session_id : sessionId,
        toolName: String(a.tool_name ?? a.tool ?? "tool"),
        summary: String(a.reason ?? a.summary ?? JSON.stringify(a)),
      }));
      const questions: PendingQuestionItem[] = (qRes?.body ?? []).map(q => ({
        id: String(q.id ?? ""),
        prompt: String(q.question ?? q.prompt ?? ""),
      }));
      this.store.setState(s => ({ ...s, approvals, questions }));
    } catch {
      // Optional interaction poll.
    }
  }

  async answerApproval(approvalId: string, approved: boolean): Promise<void> {
    const { activeSessionId, activeHeaderKey, approvals } = this.store.getSnapshot();
    if (!activeSessionId || !activeHeaderKey) return;
    const item = approvals.find(a => a.id === approvalId);
    const target = { session_id: activeSessionId, header_key: activeHeaderKey };
    this.store.setState(s => ({
      ...s,
      approvals: s.approvals.filter(a => a.id !== approvalId),
    }));
    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/answer-approval/1/mutation`, {
        target,
        input: {
          owner: item?.ownerSessionId ?? activeSessionId,
          id: approvalId,
          decision: approved ? "allow_once" : "deny",
        },
      });
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
    }
  }

  async answerQuestion(questionId: string, answerText: string): Promise<void> {
    const { activeSessionId, activeHeaderKey } = this.store.getSnapshot();
    if (!activeSessionId || !activeHeaderKey) return;
    const target = { session_id: activeSessionId, header_key: activeHeaderKey };
    this.store.setState(s => ({
      ...s,
      questions: s.questions.filter(q => q.id !== questionId),
    }));
    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/answer-question/2/mutation`, {
        target,
        input: {
          id: questionId,
          answer: { kind: "text", text: answerText },
        },
      });
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
    }
  }

  #syncReconciledLiveEntries(isStreaming: boolean): void {
    const liveMsgs = this.#reconciler.visibleMessages().filter(m => m.source === "live");
    this.store.setState(s => {
      const durableOnly = s.entries.filter(e => !e.streaming);
      const liveEntries: ConversationEntry[] = liveMsgs.map(m => ({
        id: `live-${m.effectId}`,
        role: "assistant",
        turnId: m.turnId,
        effectId: m.effectId,
        text: m.text,
        reasoning: m.reasoning,
        streaming: true,
      }));
      return {
        ...s,
        activeSessionRunning: isStreaming || liveEntries.length > 0,
        entries: [...durableOnly, ...liveEntries],
      };
    });
  }

  async submitPrompt(text: string): Promise<void> {
    const trimmed = text.trim();
    const snap = this.store.getSnapshot();
    if (!trimmed && snap.pendingAttachments.length === 0) return;

    let { activeSessionId, activeHeaderKey } = snap;
    if (!activeSessionId) {
      activeSessionId = await this.createSession();
      activeHeaderKey = this.store.getSnapshot().activeHeaderKey;
    }
    if (!activeSessionId) return;
    if (!activeHeaderKey) {
      activeHeaderKey = await this.resolveHeaderKey(activeSessionId);
      if (activeHeaderKey) {
        this.store.setState(s => ({ ...s, activeHeaderKey }));
      }
    }

    const attachments = this.store.getSnapshot().pendingAttachments;
    const contentBlocks: Array<Record<string, unknown>> = [];
    if (trimmed) {
      contentBlocks.push({ kind: "text", text: trimmed });
    }
    for (const att of attachments) {
      contentBlocks.push({
        kind: "file",
        file: {
          sha256: att.sha256,
          bytes: att.bytes,
          mime_type: att.mime_type,
          filename: att.filename,
        },
      });
    }

    this.store.setState(s => ({
      ...s,
      activeSessionRunning: true,
      pendingAttachments: [],
      entries: [
        ...s.entries,
        {
          id: `optimistic-${Date.now()}`,
          role: "user",
          text: trimmed || attachments.map(a => a.filename).join(", "),
        },
      ],
    }));

    const target = activeHeaderKey
      ? { session_id: activeSessionId, header_key: activeHeaderKey }
      : { session_id: activeSessionId };

    try {
      await this.mux.call(`/api/v2/${SESSION_API}/session/submit/7/mutation`, {
        target,
        input: {
          origin: "user",
          delivery: "steer",
          message_id: `msg_${randomHex(16)}`,
          content: contentBlocks,
          model: null,
          reasoning_effort: null,
          sandbox: this.store.getSnapshot().sandboxMode,
        },
      });
      // Refresh header_key if session transitioned from unpublished draft to published header.
      const updatedHeaderKey = await this.resolveHeaderKey(activeSessionId);
      if (updatedHeaderKey && updatedHeaderKey !== activeHeaderKey) {
        await this.selectSession(activeSessionId, updatedHeaderKey);
      }
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        activeSessionRunning: false,
        lastError: String(err instanceof Error ? err.message : err),
      }));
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
      this.store.setState(s => ({ ...s, activeSessionRunning: false }));
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
    }
  }

  async attachFile(file: Blob & { name?: string }): Promise<PublishedMediaAttachment> {
    this.store.setState(s => ({ ...s, uploadingCount: s.uploadingCount + 1 }));
    try {
      const uploaded = await publishFileAttachment(file);
      this.store.setState(s => ({
        ...s,
        pendingAttachments: [...s.pendingAttachments, uploaded],
      }));
      return uploaded;
    } finally {
      this.store.setState(s => ({ ...s, uploadingCount: Math.max(0, s.uploadingCount - 1) }));
    }
  }

  removePendingAttachment(mediaId: string): void {
    this.store.setState(s => ({
      ...s,
      pendingAttachments: s.pendingAttachments.filter(a => a.media_id !== mediaId),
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

    this.store.setState(s => ({
      ...s,
      entries: s.entries.map(e =>
        e.id === effectOrMessageId || e.effectId === effectOrMessageId ? { ...e, rating } : e,
      ),
    }));

    const res = await this.mux.call<{ body?: { head?: { version?: number } } }>(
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
    const nextVer = res?.body?.head?.version;
    if (typeof nextVer === "number") {
      this.store.setState(s => ({
        ...s,
        entries: s.entries.map(e =>
          e.id === effectOrMessageId || e.effectId === effectOrMessageId
            ? { ...e, feedbackVersion: nextVer }
            : e,
        ),
      }));
    }
  }

  async completeFileReference(prefix: string): Promise<string[]> {
    const { activeSessionId, activeHeaderKey } = this.store.getSnapshot();
    if (!activeSessionId || !activeHeaderKey) return [];
    const target = { session_id: activeSessionId, header_key: activeHeaderKey };
    const res = await this.mux.call<{
      body?: { items?: Array<{ path?: string; display?: string }> };
      matches?: Array<{ path: string }>;
    }>(`/api/v2/${FILES_API}/files/complete-reference/1/read`, {
      target,
      input: { query: prefix },
    });
    const rawItems = res?.body?.items ?? res?.matches ?? [];
    const matches = rawItems.map(m => m.display ?? decodeHexPath(m.path ?? ""));
    this.store.setState(s => ({ ...s, autocompleteSuggestions: matches }));
    return matches;
  }

  async loadWorkspaceTree(): Promise<void> {
    const { activeSessionId, activeHeaderKey } = this.store.getSnapshot();
    if (!activeSessionId || !activeHeaderKey) return;
    const target = { session_id: activeSessionId, header_key: activeHeaderKey };
    const res = await this.mux.call<{
      body?: { entries?: Array<{ name: string; path: string; kind: "file" | "directory" }> };
      entries?: Array<{ name?: string; path: string; kind: "file" | "directory" }>;
    }>(`/api/v2/${FILES_API}/files/tree/1/read`, {
      target,
      input: {
        path: "",
        offset: 0,
        maximum: 200,
        include_hidden: false,
        respect_gitignore: true,
      },
    });
    const rawEntries = res?.body?.entries ?? res?.entries ?? [];
    const parsed: WorkspaceTreeEntry[] = rawEntries.map(e => {
      const decodedPath = decodeHexPath(e.path);
      return {
        name: e.name ?? (decodedPath.split("/").pop() || decodedPath),
        path: decodedPath,
        hexPath: e.path,
        kind: e.kind,
      };
    });
    this.store.setState(s => ({ ...s, workspaceFiles: parsed }));
  }

  async loadDiffReview(filePath: string): Promise<void> {
    const { activeWorkspace, activeSessionId } = this.store.getSnapshot();
    try {
      const scope = {
        workspace: { location: "local", path: activeWorkspace },
        conversation: { native: activeSessionId ?? "sess_default" },
      };
      const listRes = await this.mux.call<{
        kind?: string;
        items?: Array<{ id: string }>;
      }>(`/api/v2/${REVIEW_API}/workspace-review/list/1/read`, {
        operation: "list",
        scope,
        after: null,
      });
      const intervalId = listRes?.items?.[0]?.id;
      if (!intervalId) {
        this.store.setState(s => ({
          ...s,
          reviewStatus: "ready",
          reviewFile: filePath,
          reviewHunks: [],
        }));
        return;
      }
      const res = await this.mux.call<{
        kind?: string;
        expired?: boolean;
        text?: string;
        chunks?: string[];
        patch?: string;
      }>(`/api/v2/${REVIEW_API}/workspace-review/diff/1/read`, {
        operation: "diff",
        scope,
        id: intervalId,
        path: filePath,
        offset: 0,
      });
      if (res?.kind === "expired" || res?.expired) {
        this.store.setState(s => ({
          ...s,
          reviewStatus: "expired",
          reviewFile: filePath,
          reviewHunks: [],
        }));
        return;
      }
      const parser = new StreamingDiffParser();
      const chunks = res?.chunks ?? (res?.text ? [res.text] : res?.patch ? [res.patch] : []);
      for (const chunk of chunks) {
        parser.pushChunk(chunk);
      }
      this.store.setState(s => ({
        ...s,
        reviewStatus: "ready",
        reviewFile: filePath,
        reviewHunks: parser.finish(),
      }));
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
    }
  }

  async savePluginHostConfiguration(nodePath: string, enabledBundles: string[]): Promise<void> {
    const trimmedNode = nodePath.trim();
    const cleanedBundles = enabledBundles.map(b => b.trim()).filter(Boolean);
    try {
      const cat = await this.mux.call<{
        host_epoch?: string;
        root?: string | null;
        profiles?: string[];
      }>(`/api/v2/${CONFIG_API}/profile-leaves/catalog/3/read`, {
        profile: null,
        after: null,
      });
      const root = cat?.root;
      const profile = cat?.profiles?.[0] ?? "default";
      const hostEpoch = cat?.host_epoch ?? this.mux.hostEpoch ?? "";

      const commitLeaf = async (leaf: string, value: unknown) => {
        if (!root || !hostEpoch) return;
        const target = { root, profile, leaf };
        const change = { kind: "configuration", value };
        const preview = await this.mux.call<{ digest: string }>(
          `/api/v2/${CONFIG_API}/profile-leaves/preview/3/read`,
          { target, change },
        );
        if (preview?.digest) {
          await this.mux.call(`/api/v2/${CONFIG_API}/profile-leaves/commit/3/mutation`, {
            host_epoch: hostEpoch,
            target,
            change,
            digest: preview.digest,
          });
        }
      };

      if (trimmedNode) {
        await commitLeaf("node-runtime", { node: trimmedNode, environment: [] });
      }
      await commitLeaf("rsi-plugin-host", {
        host_id: "default",
        enabled_bundles: cleanedBundles,
      });
      this.store.setState(s => ({
        ...s,
        nodeExecutablePath: trimmedNode,
        enabledPluginBundles: cleanedBundles,
      }));
    } catch (err) {
      this.store.setState(s => ({
        ...s,
        lastError: String(err instanceof Error ? err.message : err),
      }));
    }
  }

  async refreshAttentionSummary(): Promise<void> {
    try {
      await this.mux.call(`/api/v2/${NAV_API}/navigation/snapshot/1/read`, {});
    } catch {
      // Optional navigation summary refresh.
    }
  }

  #disposeSessionStreams(): void {
    for (const unsub of this.#sessionUnsubs) {
      unsub();
    }
    this.#sessionUnsubs = [];
  }

  dispose(): void {
    this.#disposeSessionStreams();
    this.mux.close();
  }
}
