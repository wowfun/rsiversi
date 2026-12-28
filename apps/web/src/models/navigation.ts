import type { ScheduleMark } from "./schedule.ts";
import { CredentialScanner } from "../features/secret-mask/credential-scanner.ts";
import { formatTables } from "../features/secret-mask/format-tables.ts";
import { t } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { NAVIGATION_API } from "../kernel/wire-contracts.ts";
import type { WorkspaceItem, WorkspaceLocation } from "./session-store.ts";

interface Entry {
  session: string;
  blank?: boolean;
  schedule?: ScheduleMark;
  path: string;
  location: WorkspaceLocation;
  working_directory?: string;
  workspace: string | null;
  created_at_ms?: string;
  last_activity_ms?: string;
  metadata: { title: string | null; pinned: boolean; archived: boolean };
}
type Pin = { status: "available"; entry: Entry } | { status: "missing" };
export { NAVIGATION_API };
const api = `/api/v2/${NAVIGATION_API}/navigation/`;

export function navigationRow(entry: Entry, published?: string | null) {
  const activity = Number(entry.last_activity_ms);
  return {
    sessionId: entry.session, title: entry.metadata.title, archived: entry.metadata.archived,
    draftKind: entry.blank && entry.session !== published ? "shared" as const : undefined,
    schedule: entry.schedule,
    pinned: entry.metadata.pinned,
    lastActivityMs: Number.isFinite(activity) && activity > 0 ? activity : undefined,
    cwd: entry.working_directory ?? entry.path,
    workspaceId: entry.workspace ?? undefined,
    workspaceCoordinates: {path:entry.path, location:entry.location},
  };
}

export interface RenameTarget {
  session: string;
  title: string | null;
}

export async function readNavigationEntries(mux: MuxClient, sessions: string[], signal?: AbortSignal) {
  const page = await mux.call<{entries: (Entry | null)[]}>(api + "summaries/6/read", {sessions}, signal);
  return page.entries;
}

/** An attached conversation can be outside the loaded sidebar pages. */
export async function readNavigationEntry(mux: MuxClient, session: string, signal?: AbortSignal) {
  const [entry] = await readNavigationEntries(mux, [session], signal);
  return entry?.session === session ? entry : null;
}

export function validSessionTitle(title: string) {
  return !/\p{Cc}/u.test(title) && new TextEncoder().encode(title).length <= 256;
}

export async function renameConversation(mux: MuxClient, target: RenameTarget, title: string) {
  const outcome = await mux.call<string>(api + "rename/1/mutation", {
    session: target.session, expected_title: target.title, title,
  });
  if (outcome === "conflict") throw Error(t("rename.conflict"));
  if (outcome !== "applied") throw Error(t("rename.verify"));
}

export type DraftKind = "local" | "shared";

export async function changePin(mux: MuxClient, session: string, pinned: boolean) {
  const outcome = await mux.call<string>(api + "pin/1/mutation", {session, pinned});
  if (outcome === "applied") return;
  if (outcome === "archived" || outcome === "unknown") throw Error(t("nav.pinUnavailable"));
  throw new MuxCallError("outcome_unknown", t("nav.pinUnknown"));
}

export type ArchiveAction = "archive" | "stop_and_archive" | "restore";
export type ArchiveActivity = {kind: "turn"} | {kind: "job" | "subagent" | "schedule"; items: {id: string; label: string}[]};

function archiveActivity(value: unknown): value is ArchiveActivity[] {
  return Array.isArray(value) && value.length > 0 && value.every(entry =>
    entry?.kind === "turn" || (entry?.kind === "job" || entry?.kind === "subagent" || entry?.kind === "schedule")
      && Array.isArray(entry.items));
}

export async function changeArchive(mux: MuxClient, session: string, action: ArchiveAction): Promise<ArchiveActivity[] | null> {
  try {
    const receipt = await mux.call<{session: string; metadata: Entry["metadata"]}>(api + "archive/1/mutation", {session, action});
    if (receipt.session !== session || receipt.metadata?.archived !== (action !== "restore")) throw new MuxCallError("outcome_unknown", t("archive.verify"));
    return null;
  } catch (error) {
    if (action === "archive" && error instanceof MuxCallError && error.kind === "domain" &&
        archiveActivity(error.detail)) return error.detail;
    throw error;
  }
}

export type ArchiveWorkspaceConflict = { session: string; activity: ArchiveActivity[] };

export async function archiveWorkspaceSessions(
  mux: MuxClient,
  workspace: string,
  stopActivity = false,
): Promise<{ archivedCount: number } | { conflicts: ArchiveWorkspaceConflict[] }> {
  try {
    const receipt = await mux.call<{ revision: string; archived_count: number }>(
      api + "archive-workspace/1/mutation",
      { workspace, stop_activity: stopActivity },
    );
    if (typeof receipt?.archived_count !== "number") {
      throw new MuxCallError("outcome_unknown", t("archive.verify"));
    }
    return { archivedCount: receipt.archived_count };
  } catch (error) {
    if (!stopActivity && error instanceof MuxCallError && error.kind === "domain" &&
        Array.isArray(error.detail) && error.detail.length > 0 &&
        error.detail.every(item => typeof item?.session === "string" && archiveActivity(item.activity))) {
      return { conflicts: error.detail as ArchiveWorkspaceConflict[] };
    }
    throw error;
  }
}

export async function reorderWorkspaceSession(
  mux: MuxClient,
  workspace: string,
  session: string,
  before: string | null,
): Promise<"applied" | "unknown_workspace" | "invalid_member"> {
  const outcome = await mux.call<string>(
    api + "reorder-session/1/mutation",
    { workspace, session, before },
  );
  if (outcome === "applied" || outcome === "unknown_workspace" || outcome === "invalid_member") {
    return outcome;
  }
  throw new MuxCallError("outcome_unknown", t("nav.pinUnknown"));
}

export interface NavigationObserveFrame {
  host_epoch: string;
  metadata_revision: string;
}

export function observeNavigation(
  mux: MuxClient,
  onFrame: (frame: NavigationObserveFrame) => void,
): () => void {
  return mux.subscribe<NavigationObserveFrame>(api + "observe/1/stream", null, {
    onItem(frame) {
      if (frame && typeof frame.metadata_revision === "string" && typeof frame.host_epoch === "string") {
        onFrame(frame);
      }
    },
    onError() {},
    onEnd() {},
  });
}

let titleScanner: CredentialScanner | undefined;
export function conversationTitle(title: string | null, draftKind?: DraftKind): string {
  if (title == null) return t(draftKind ? "nav.newSession" : "nav.untitled");
  return (titleScanner ??= new CredentialScanner(formatTables())).maskLabel(title);
}

/** Pins have their own order and are omitted from the Host's ordinary pages. */
export async function readConversations(
  mux: MuxClient,
  query: string,
  after: object | null,
  signal: AbortSignal,
  archived: boolean | null = false,
  limit?: number,
) {
  const filter = {query, archived, workspace:{kind:"all"}};
  const payload = limit === undefined ? {filter, after} : {filter, after, limit};
  const page = await mux.call<{
    entries: Entry[];
    pins?: Pin[];
    next: object | null;
    metadata_revision: string;
    can_archive: boolean;
  }>(api + "query/6/read", payload, signal);
  if (page.pins) {
    const entries: Entry[] = [];
    for (const pin of page.pins) if (pin.status === "available") entries.push(pin.entry);
    page.entries.unshift(...entries);
  }
  return page;
}

export function matchesTitle(title: string, query: string): boolean {
  let pos = 0;
  for (const character of query) {
    pos = title.indexOf(character, pos);
    if (pos < 0) return false;
    pos += character.length;
  }
  return true;
}

export function displayWorkspaceName(ws: WorkspaceItem, defaultName = t("workspace.default")): string {
  if (
    ws.location.kind !== "ssh" &&
    ws.name === "default-workspace" &&
    /[/\\]RSIversi[/\\]default-workspace$/i.test(ws.path)
  ) {
    return defaultName;
  }
  return ws.name;
}

export interface WorkspaceLabel {
  title: string;
  detail: string;
  name: string;
  path: string;
}

export function workspaceLabels(workspaces: WorkspaceItem[], defaultName = t("workspace.default")) {
  const labels = new Map<string, WorkspaceLabel>();
  type Group = WorkspaceItem | WorkspaceItem[];
  const groups = new Map<string, Group>();
  const pending: {peers:WorkspaceItem[]; matched:number}[] = [];
  function group(by: Map<string, Group>, key: string, item: WorkspaceItem, matched: number) {
    const previous = by.get(key);
    if (!previous) by.set(key, item);
    else if (Array.isArray(previous)) previous.push(item);
    else {
      const peers = [previous, item];
      by.set(key, peers);
      pending.push({peers, matched});
    }
  }
  for (const item of workspaces) {
    const title = displayWorkspaceName(item, defaultName);
    const host = item.location.kind === "ssh" ? item.location.target : "";
    const detail = item.sshName ?? host;
    labels.set(item.id, {
      title, detail, name:detail ? title + " · " + detail : title,
      path:host ? host + ":" + item.path : item.path,
    });
    if (workspaces.length > 1) group(groups, host + "\0" + title, item, 0);
  }

  // Only tied rows advance. Compare one more component, keeping its separator.
  while (pending.length) {
    const {peers, matched} = pending.pop()!;
    const components = new Map<string, Group>();
    for (const item of peers) {
      const end = item.path.length - matched;
      let start = Math.max(0, end - 1);
      while (start && item.path[start - 1] !== "/" && item.path[start - 1] !== "\\") start--;
      if (start) group(components, item.path.slice(start, end), item, item.path.length - start);
      const row = labels.get(item.id)!;
      const suffix = item.path.slice(start);
      row.detail = item.location.kind === "ssh" ? (item.sshName ?? item.location.target) + " · " + suffix : suffix;
      row.name = row.title + " · " + row.detail;
    }
  }
  return labels;
}

/** A workspace belongs to the nearest registered main folder on its machine. */
export function workspaceParents(workspaces: Iterable<WorkspaceItem>): Map<string, string> {
  const paths = new Map<string, string>();
  const parents = new Map<string, string>();
  const rows = Array.from(workspaces, item => {
    const host = item.location.kind === "local" ? "" : item.location.target;
    const path = item.path.startsWith("/") ? item.path : item.path.replaceAll("\\", "/");
    const key = host + "\0";
    paths.set(key + path, item.id);
    return {id: item.id, key, path};
  });
  for (const {id, key, path} of rows) {
    const root = path.startsWith("/") ? 1 : 3;
    let end = path.length;
    while (end > root) {
      end = Math.max(root, path.lastIndexOf("/", end - 1));
      const parent = paths.get(key + path.slice(0, end));
      if (parent) {
        parents.set(id, parent);
        break;
      }
    }
  }
  return parents;
}
