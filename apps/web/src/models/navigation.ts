import { t } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import type { WorkspaceLocation } from "./session-store.ts";

interface Entry {
  session: string;
  blank?: boolean;
  path: string;
  location: WorkspaceLocation;
  working_directory?: string;
  workspace: string | null;
  metadata: { title: string | null; pinned: boolean; archived: boolean };
}
type Pin = { status: "available"; entry: Entry } | { status: "missing" };
const api = "/api/v2/rsi-navigation-api/18/navigation/";

export interface RenameTarget {
  session: string;
  revision: string;
  metadata: Entry["metadata"];
}

/** An attached conversation can be outside the loaded sidebar pages. */
export async function readNavigationEntry(mux: MuxClient, session: string, signal?: AbortSignal) {
  const filter = {query: session, archived: null, workspace: {kind: "all"}};
  const page = await mux.call<{entries: Entry[]; metadata_revision: string}>(api + "query/5/read", {filter, after: null}, signal);
  const entry = page.entries.find(row => row.session === session) ??
    (await mux.call<{entries: (Entry | null)[]}>(api + "summaries/5/read",
      {sessions: [session], metadata_revision: page.metadata_revision}, signal)).entries[0];
  return {entry:entry?.session === session ? entry : null, revision:page.metadata_revision};
}

export async function renameConversation(mux: MuxClient, target: RenameTarget, title: string) {
  const metadata = {...target.metadata, title};
  const receipt = await mux.call<{session: string; revision: string; metadata: Entry["metadata"]}>(api + "replace/4/mutation", {
    session: target.session, expected_revision: target.revision, metadata, stop_activity: false,
  });
  if (receipt.session !== target.session || receipt.metadata?.title !== title ||
      receipt.metadata.archived !== metadata.archived || receipt.metadata.pinned !== metadata.pinned ||
      typeof receipt.revision !== "string") throw Error(t("rename.verify"));
  return receipt.revision;
}

export type DraftKind = "local" | "shared";

export async function changePin(mux: MuxClient, session: string, pinned: boolean) {
  const outcome = await mux.call<string>(api + "pin/1/mutation", {session, pinned});
  if (outcome === "applied") return;
  if (outcome === "archived" || outcome === "unknown") throw Error(t("nav.pinUnavailable"));
  throw new MuxCallError("outcome_unknown", t("nav.pinUnknown"));
}

export type ArchiveAction = "archive" | "stop_and_archive" | "restore";
export type ArchiveActivity = {kind: "turn"} | {kind: "job" | "subagent"; items: {id: string; label: string}[]};

export async function changeArchive(mux: MuxClient, session: string, action: ArchiveAction): Promise<ArchiveActivity[] | null> {
  try {
    const receipt = await mux.call<{session: string; metadata: Entry["metadata"]}>(api + "archive/1/mutation", {session, action});
    if (receipt.session !== session || receipt.metadata?.archived !== (action !== "restore")) throw new MuxCallError("outcome_unknown", t("archive.verify"));
    return null;
  } catch (error) {
    if (action === "archive" && error instanceof MuxCallError && error.kind === "domain" &&
        Array.isArray(error.detail) && error.detail.length && error.detail.every(item =>
          item?.kind === "turn" || (["job", "subagent"].includes(item?.kind) && Array.isArray(item.items)))) return error.detail;
    throw error;
  }
}

export function conversationTitle(title: string | null, draftKind?: DraftKind): string {
  return title ?? t(draftKind === "shared" ? "nav.sharedDraft" : draftKind === "local" ? "nav.draft" : "nav.untitled");
}

/** Pins have their own order and are omitted from the Host's ordinary pages. */
export async function readConversations(mux: MuxClient, query: string, after: object | null, signal: AbortSignal, archived = false) {
  const filter = {query, archived, workspace:{kind:"all"}};
  const [page, pins] = await Promise.all([
    mux.call<{entries: Entry[]; next: object | null; metadata_revision: string; can_archive: boolean}>(api + "query/5/read", {filter, after}, signal),
    after || archived ? undefined : mux.call<{entries: Pin[]; metadata_revision: string}>(api + "pinned/5/read", filter, signal),
  ]);
  if (!pins || (!pins.entries.length && pins.metadata_revision === page.metadata_revision)) return page;
  const entries = pins.entries.flatMap(pin => pin.status === "available" ? [pin.entry] : []);
  entries.push(...page.entries);
  const revision = pins.metadata_revision === page.metadata_revision ? page.metadata_revision : null;
  return {entries, next:page.next, metadata_revision:revision, can_archive:page.can_archive};
}
