import { MuxClient } from "../kernel/mux-client.ts";
import { createStore } from "../kernel/store.ts";
import { publishFileAttachment, type PublishedMediaAttachment } from "../kernel/streaming-upload.ts";
import { LiveTurnReconciler, ModelLiveDecoder, type ModelLivePage } from "./model-live.ts";
import { StreamingDiffParser, type ParsedDiffHunk } from "./review-diff.ts";

export interface SessionSummaryItem {
  sessionId: string;
  headerKey?: string;
  title: string;
  cwd: string;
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
  text: string;
  reasoning?: string;
  toolName?: string;
  isError?: boolean;
  streaming?: boolean;
  rating?: "positive" | "negative" | null;
}

export interface PendingApprovalItem {
  id: string;
  toolName: string;
  summary: string;
  requestSha256?: string;
}

export interface PendingQuestionItem {
  id: string;
  prompt: string;
}

export interface WorkspaceTreeEntry {
  path: string;
  kind: "file" | "directory";
  size?: number;
}

export interface WorkbenchModelState {
  connected: boolean;
  workspaces: string[];
  activeWorkspace: string;
  sessions: SessionSummaryItem[];
  activeSessionId: string | null;
  activeHeaderKey: string | null;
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

const SESSION_API_V = 43;
const FILES_API_V = 7;
const NAV_API_V = 10;
const REVIEW_API_V = 4;
const CONFIG_API_V = 6;

export class WorkbenchController {
  readonly mux: MuxClient;
  readonly store = createStore<WorkbenchModelState>({
    connected: false,
    workspaces: [],
    activeWorkspace: "/",
    sessions: [],
    activeSessionId: null,
    activeHeaderKey: null,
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
  #sessionUnsubs: Array<() => void> = [];

  constructor(mux: MuxClient = new MuxClient()) {
    this.mux = mux;
    this.mux.onStatusChange(connected => {
      this.store.setState(s => ({ ...s, connected }));
    });
  }

  async initialize(): Promise<void> {
    try {
      await this.mux.connect();
    } catch {
      // HTTP fallback remains operational while WebSocket reconnects.
    }
    await this.refreshRecentSessions();
  }

  async refreshRecentSessions(): Promise<void> {
    try {
      const res = await this.mux.call<{ items?: Array<Record<string, unknown>> }>(
        `/api/v2/rsi.session.api/${SESSION_API_V}/session/recent/1/read`,
        { limit: 50 },
      );
      const items = (res?.items ?? []).map((raw): SessionSummaryItem => {
        const header = (raw.header ?? raw) as Record<string, unknown>;
        const sid = String(raw.session_id ?? header.session_id ?? header.id ?? "");
        const cwd = String(raw.working_directory ?? header.working_directory ?? "/");
        return {
          sessionId: sid,
          headerKey: typeof raw.header_key === "string" ? raw.header_key : undefined,
          title: String(raw.title ?? header.title ?? (sid.slice(0, 12) || "Session")),
          cwd,
          running: Boolean(raw.running ?? raw.active ?? false),
          attention: Boolean(raw.attention ?? false),
          parentSessionId:
            typeof raw.parent_session_id === "string" ? raw.parent_session_id : undefined,
          updatedAtMs: Number(raw.last_activity_ms ?? Date.now()),
        };
      });
      const workspaces = [...new Set(items.map(i => i.cwd).filter(Boolean))];
      this.store.setState(s => ({
        ...s,
        sessions: items,
        workspaces: workspaces.length ? workspaces : s.workspaces,
        activeWorkspace: workspaces[0] ?? s.activeWorkspace,
      }));
    } catch (err) {
      this.store.setState(s => ({ ...s, lastError: String(err instanceof Error ? err.message : err) }));
    }
  }

  async createSession(cwd?: string): Promise<string | null> {
    const targetCwd = cwd ?? this.store.getSnapshot().activeWorkspace;
    try {
      const res = await this.mux.call<Record<string, unknown>>(
        `/api/v2/rsi.session.api/${SESSION_API_V}/session/create/1/mutation`,
        { working_directory: targetCwd },
      );
      const sessionId = String(res?.session_id ?? (res?.target as Record<string, unknown>)?.session_id ?? "");
      const headerKey =
        typeof (res?.target as Record<string, unknown>)?.header_key === "string"
          ? String((res.target as Record<string, unknown>).header_key)
          : null;
      if (sessionId) {
        await this.selectSession(sessionId, headerKey);
        await this.refreshRecentSessions();
      }
      return sessionId || null;
    } catch (err) {
      this.store.setState(s => ({ ...s, lastError: String(err instanceof Error ? err.message : err) }));
      return null;
    }
  }

  async selectSession(sessionId: string, headerKey: string | null = null): Promise<void> {
    this.#disposeSessionStreams();
    this.#liveDecoder = new ModelLiveDecoder();
    this.#reconciler = new LiveTurnReconciler();

    let resolvedHeaderKey = headerKey;
    if (!resolvedHeaderKey) {
      try {
        const attached = await this.mux.call<Record<string, unknown>>(
          `/api/v2/rsi.session.api/${SESSION_API_V}/session/attach/1/read`,
          { session_id: sessionId },
        );
        const target = (attached?.target ?? attached) as Record<string, unknown>;
        if (typeof target?.header_key === "string") {
          resolvedHeaderKey = target.header_key;
        }
      } catch {
        // Proceed with sessionId when attach returns flat metadata.
      }
    }

    this.store.setState(s => ({
      ...s,
      activeSessionId: sessionId,
      activeHeaderKey: resolvedHeaderKey,
      entries: [],
      approvals: [],
      questions: [],
    }));

    await this.loadSessionHistory(sessionId, resolvedHeaderKey);
    if (this.mux.connected && resolvedHeaderKey) {
      const target = { session_id: sessionId, header_key: resolvedHeaderKey };
      const unsubModel = this.mux.subscribe<{ target: unknown; body: ModelLivePage }>(
        `/api/v2/rsi.session.api/${SESSION_API_V}/session/model-observe/1/stream`,
        { target, input: null },
        {
          onItem: wrapper => {
            const page = (wrapper?.body ?? wrapper) as ModelLivePage;
            const snapshot = this.#liveDecoder.push(page);
            if (snapshot) {
              this.#reconciler.applyLiveSnapshot(snapshot);
              this.#syncReconciledLiveEntries();
            }
          },
          onError: () => {
            this.#liveDecoder.resetForReconnect();
          },
        },
      );
      this.#sessionUnsubs.push(unsubModel);
    }
  }

  async loadSessionHistory(sessionId: string, headerKey: string | null): Promise<void> {
    try {
      const target = headerKey ? { session_id: sessionId, header_key: headerKey } : { session_id: sessionId };
      const page = await this.mux.call<Record<string, unknown>>(
        `/api/v2/rsi.session.api/${SESSION_API_V}/session/history/1/read`,
        { target, input: { after_seq: 0, limit: 128 } },
      );
      const body = (page?.body ?? page) as Record<string, unknown>;
      const facts = (body?.facts ?? []) as Array<Record<string, unknown>>;
      const entries: ConversationEntry[] = [];
      let maxSeq = 0;

      for (const f of facts) {
        const seq = Number(f.seq ?? 0);
        if (seq > maxSeq) maxSeq = seq;
        const factBody = (f.body ?? f) as Record<string, unknown>;
        const kind = String(factBody.type ?? "");
        if (kind === "turn_accepted" && typeof factBody.text === "string") {
          entries.push({
            id: `user-${seq}`,
            role: "user",
            turnId: String(factBody.turn_id ?? ""),
            factSeq: seq,
            text: factBody.text,
          });
        } else if (kind === "model_attempt_settled") {
          const effectId = String(factBody.effect_id ?? `eff-${seq}`);
          const turnId = String(factBody.turn_id ?? "");
          const text = typeof factBody.summary_text === "string" ? factBody.summary_text : "";
          this.#reconciler.applyDurableTurn(
            { turnId, effectId, settledFactSeq: seq, text },
            maxSeq,
          );
          if (text) {
            entries.push({
              id: `assistant-${effectId}`,
              role: "assistant",
              turnId,
              effectId,
              factSeq: seq,
              text,
            });
          }
        } else if (kind === "tool_result") {
          entries.push({
            id: `tool-${seq}`,
            role: "tool",
            turnId: String(factBody.turn_id ?? ""),
            factSeq: seq,
            toolName: String(factBody.name ?? "tool"),
            text: JSON.stringify(factBody.result ?? {}),
          });
        }
      }

      this.store.setState(s => ({ ...s, entries }));
    } catch {
      // Fresh session may have zero facts before first submission.
    }
  }

  #syncReconciledLiveEntries(): void {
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
      return { ...s, entries: [...durableOnly, ...liveEntries] };
    });
  }

  async submitPrompt(text: string): Promise<void> {
    const trimmed = text.trim();
    if (!trimmed && this.store.getSnapshot().pendingAttachments.length === 0) return;

    let { activeSessionId, activeHeaderKey } = this.store.getSnapshot();
    if (!activeSessionId) {
      activeSessionId = await this.createSession();
      activeHeaderKey = this.store.getSnapshot().activeHeaderKey;
    }
    if (!activeSessionId) return;

    const attachments = this.store.getSnapshot().pendingAttachments;
    this.store.setState(s => ({
      ...s,
      pendingAttachments: [],
      entries: [
        ...s.entries,
        {
          id: `optimistic-${Date.now()}`,
          role: "user",
          text: trimmed,
        },
      ],
    }));

    const target = activeHeaderKey
      ? { session_id: activeSessionId, header_key: activeHeaderKey }
      : { session_id: activeSessionId };

    await this.mux.call(
      `/api/v2/rsi.session.api/${SESSION_API_V}/session/submit/1/mutation`,
      {
        target,
        input: {
          text: trimmed,
          attachments: attachments.map(a => a.media_id),
          sandbox: this.store.getSnapshot().sandboxMode,
        },
      },
    );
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

  async setMessageFeedback(
    effectOrMessageId: string,
    rating: "positive" | "negative" | null,
    note?: string,
  ): Promise<void> {
    const { activeSessionId, activeHeaderKey } = this.store.getSnapshot();
    if (!activeSessionId) return;
    const target = activeHeaderKey
      ? { session_id: activeSessionId, header_key: activeHeaderKey }
      : { session_id: activeSessionId };

    this.store.setState(s => ({
      ...s,
      entries: s.entries.map(e =>
        e.id === effectOrMessageId || e.effectId === effectOrMessageId ? { ...e, rating } : e,
      ),
    }));

    await this.mux.call(
      `/api/v2/rsi.session.api/${SESSION_API_V}/session/change-message-feedback/1/mutation`,
      {
        target,
        input: {
          message_id: effectOrMessageId,
          decision: rating === null ? { action: "clear" } : { action: "set", rating, note: note ?? null },
        },
      },
    );
  }

  async completeFileReference(prefix: string): Promise<string[]> {
    const { activeSessionId } = this.store.getSnapshot();
    if (!activeSessionId) return [];
    const res = await this.mux.call<{ matches?: Array<{ path: string }> }>(
      `/api/v2/rsi.session.files/${FILES_API_V}/files/complete-reference/1/read`,
      { session_id: activeSessionId, prefix, limit: 20 },
    );
    const matches = (res?.matches ?? []).map(m => m.path);
    this.store.setState(s => ({ ...s, autocompleteSuggestions: matches }));
    return matches;
  }

  async loadWorkspaceTree(): Promise<void> {
    const { activeSessionId } = this.store.getSnapshot();
    if (!activeSessionId) return;
    const res = await this.mux.call<{ entries?: WorkspaceTreeEntry[] }>(
      `/api/v2/rsi.session.files/${FILES_API_V}/files/tree/1/read`,
      { session_id: activeSessionId, max_entries: 200 },
    );
    this.store.setState(s => ({ ...s, workspaceFiles: res?.entries ?? [] }));
  }

  async loadDiffReview(filePath: string): Promise<void> {
    const { activeWorkspace } = this.store.getSnapshot();
    try {
      const res = await this.mux.call<{ expired?: boolean; chunks?: string[]; patch?: string }>(
        `/api/v2/rsi.workspace.review.api/${REVIEW_API_V}/workspace-review/diff/1/read`,
        { workspace: activeWorkspace, path: filePath },
      );
      if (res?.expired) {
        this.store.setState(s => ({
          ...s,
          reviewStatus: "expired",
          reviewFile: filePath,
          reviewHunks: [],
        }));
        return;
      }
      const parser = new StreamingDiffParser();
      for (const chunk of res?.chunks ?? (res?.patch ? [res.patch] : [])) {
        parser.pushChunk(chunk);
      }
      this.store.setState(s => ({
        ...s,
        reviewStatus: "ready",
        reviewFile: filePath,
        reviewHunks: parser.finish(),
      }));
    } catch (err) {
      this.store.setState(s => ({ ...s, lastError: String(err instanceof Error ? err.message : err) }));
    }
  }

  async savePluginHostConfiguration(nodePath: string, enabledBundles: string[]): Promise<void> {
    if (nodePath.trim()) {
      await this.mux.call(
        `/api/v2/rsi.configuration.api/${CONFIG_API_V}/profile-leaf/set/1/mutation`,
        {
          leaf_id: "rsi.node.runtime",
          config: { executable: nodePath.trim() },
        },
      );
    }
    await this.mux.call(
      `/api/v2/rsi.configuration.api/${CONFIG_API_V}/profile-leaf/set/1/mutation`,
      {
        leaf_id: "rsi.plugin.host",
        config: { host_id: "default", enabled_bundles: enabledBundles },
      },
    );
    this.store.setState(s => ({
      ...s,
      nodeExecutablePath: nodePath.trim(),
      enabledPluginBundles: [...enabledBundles],
    }));
  }

  async refreshAttentionSummary(): Promise<void> {
    try {
      await this.mux.call(`/api/v2/rsi.navigation.api/${NAV_API_V}/navigation/snapshot/1/read`, {});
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
