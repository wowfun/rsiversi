import type { ScheduleMark } from "./schedule.ts";
import { maskedLabel } from "../features/secret-mask/credential-scanner.ts";
import { t } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { NAVIGATION_API } from "../kernel/wire-contracts.ts";
import type { SessionSummaryItem, WorkspaceItem, WorkspaceLocation } from "./session-store.ts";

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

interface SessionPosition {
  workspace: string;
  pinned: boolean;
  rank: number;
}
export type WorkspaceSessionOrder = ReadonlyMap<string, SessionPosition>;

export async function readWorkspaceSessionOrder(mux: MuxClient, revision: string, signal: AbortSignal) {
  const seed = await mux.call<{
    host_epoch: string;
    metadata_revision: string;
    scope: {kind: string};
    membership: {kind: "too_large"} | {
      kind: "available";
      groups: {workspace: string | null}[];
      members: {session: string; group: number; account_position: number; pinned: boolean; archived: boolean; blank?: boolean}[];
    };
  }>(api + "order_seed/4/read", {kind:"all"}, signal);
  if (seed.host_epoch !== mux.hostEpoch || seed.metadata_revision !== revision || seed.scope.kind !== "all") {
    throw Error(t("nav.orderChanged"));
  }
  const membership = seed.membership;
  if (membership.kind === "too_large") return null;
  const positions = new Map<string, SessionPosition>();
  for (const row of membership.members) {
    const workspace = membership.groups[row.group]!.workspace;
    if (workspace && !row.archived && !row.blank) {
      positions.set(row.session, {workspace, pinned:row.pinned, rank:row.account_position});
    }
  }
  return positions;
}

function position(order: WorkspaceSessionOrder, row: SessionSummaryItem) {
  if (row.draftKind || row.archived) return;
  const member = order.get(row.sessionId);
  if (member && member.workspace === row.workspaceId && member.pinned === !!row.pinned) return member;
}

export function sortWorkspaceRows(rows: SessionSummaryItem[], order?: WorkspaceSessionOrder) {
  rows.sort((a,b) => Number(!!b.pinned && !b.archived) - Number(!!a.pinned && !a.archived) ||
    (order && ((position(order,a)?.rank ?? Infinity) - (position(order,b)?.rank ?? Infinity))) ||
    (b.lastActivityMs ?? 0) - (a.lastActivityMs ?? 0));
}

/** Fill only this workspace's own slots in a flat list with interleaved workspaces. */
export function orderFlatWorkspaceSessions(rows: SessionSummaryItem[], order: WorkspaceSessionOrder) {
  const slots = new Map<string, number[]>();
  for (let i = 0; i < rows.length; i++) {
    const member = position(order, rows[i]!);
    if (!member) continue;
    const key = member.pinned ? "+" + member.workspace : member.workspace;
    const indices = slots.get(key);
    if (indices) indices.push(i);
    else slots.set(key, [i]);
  }
  for (const indices of slots.values()) {
    if (indices.length < 2) continue;
    const sorted = indices.map(i => rows[i]!).sort((a,b) =>
      order.get(a.sessionId)!.rank - order.get(b.sessionId)!.rank);
    indices.forEach((index, i) => { rows[index] = sorted[i]!; });
  }
}

/** Inserting after a visible row may need an anchor beyond the loaded title pages. */
export function sessionMove(order: WorkspaceSessionOrder, source: SessionSummaryItem, target: SessionSummaryItem, after: boolean) {
  const from = position(order, source);
  const to = position(order, target);
  if (!from || !to || from.workspace !== to.workspace || from.pinned !== to.pinned) {
    throw Error(t("nav.orderChanged"));
  }
  function next(member: SessionPosition) {
    let before: string | null = null;
    let rank = Infinity;
    for (const [id, candidate] of order) {
      if (candidate.workspace !== member.workspace || candidate.pinned !== member.pinned) continue;
      if (candidate.rank > member.rank && candidate.rank < rank) {
        before = id;
        rank = candidate.rank;
      }
    }
    return before;
  }
  const before = after ? next(to) : target.sessionId;
  return before === source.sessionId || before === next(from) ? undefined : before;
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
  throw new MuxCallError("outcome_unknown", t("nav.orderUnknown"));
}

export interface NavigationPage {
  entries: Entry[];
  pins?: Pin[];
  next: object | null;
  metadata_revision: string;
  can_archive: boolean;
}

/** Pins have their own order and are omitted from the Host's ordinary pages. */
function withPins(page: NavigationPage) {
  if (page.pins) {
    const entries: Entry[] = [];
    for (const pin of page.pins) if (pin.status === "available") entries.push(pin.entry);
    page.entries.unshift(...entries);
  }
  return page;
}

export function observeNavigation(
  mux: MuxClient,
  onPage: (page: NavigationPage) => void,
  onEnd: () => void,
): () => void {
  return mux.subscribe<{host_epoch:string; page:NavigationPage}>(api + "observe/2/stream", null, {
    onItem({host_epoch, page}) {
      if (host_epoch === mux.hostEpoch) onPage(withPins(page));
    },
    onError: onEnd,
    onEnd,
  });
}

export function conversationTitle(title: string | null, draftKind?: DraftKind): string {
  if (title == null) return t(draftKind ? "nav.newSession" : "nav.untitled");
  return maskedLabel(title);
}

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
  return withPins(await mux.call<NavigationPage>(api + "query/6/read", payload, signal));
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

type DeletionStatus =
  | {kind:"not_admitted" | "in_progress" | "retired_cleanup_pending" | "completed"}
  | {kind:"confirmed_refusal"; reason:"busy" | "unavailable"};

// A missing reply can never justify submitting a second mutation.
export async function deleteConversation(mux:MuxClient, session:string, operation_id:string, disposed:()=>boolean) {
  const body = {session, operation_id};
  let reply = await mux.call<DeletionStatus>(api + "delete-session/1/mutation", body).catch(() => undefined);
  let delay = 125;
  while (!disposed()) {
    switch (reply?.kind) {
      case "not_admitted": throw Error(t("delete.notAdmitted"));
      case "confirmed_refusal": throw Error(t(reply.reason === "busy" ? "delete.busy" : "nav.conversationUnavailable"));
      case "completed": case "retired_cleanup_pending": return true;
      case "in_progress": await new Promise(resolve => setTimeout(resolve, delay)); break;
      default: if (reply) throw Error(t("delete.unknown"));
    }
    try {
      reply = await mux.call<DeletionStatus>(api + "delete-session-status/1/read", body);
    } catch {
      if (delay >= 2000) throw Error(t("delete.unknown"));
      await new Promise(resolve => setTimeout(resolve,delay));
      reply = undefined;
    }
    delay = Math.min(2000, delay * 2);
  }
  return false;
}
