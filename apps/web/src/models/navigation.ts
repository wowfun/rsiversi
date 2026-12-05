import { t } from "../kernel/i18n.ts";
import type { MuxClient } from "../kernel/mux-client.ts";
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
const api = "/api/v2/rsi-navigation-api/17/navigation/";

export interface RenameTarget {
  session: string;
  revision: string;
  metadata: Entry["metadata"];
}

/** An attached conversation can be outside the loaded sidebar pages. */
export async function readRenameTarget(mux: MuxClient, session: string, signal: AbortSignal): Promise<RenameTarget> {
  const filter = {query: session, archived: null, workspace: {kind: "all"}};
  const page = await mux.call<{entries: Entry[]; metadata_revision: string}>(api + "query/5/read", {filter, after: null}, signal);
  const entry = page.entries.find(row => row.session === session) ??
    (await mux.call<{entries: (Entry | null)[]}>(api + "summaries/5/read",
      {sessions: [session], metadata_revision: page.metadata_revision}, signal)).entries[0];
  if (!entry || entry.session !== session || entry.blank) throw Error(t("rename.unavailable"));
  return {session, revision: page.metadata_revision, metadata: entry.metadata};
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

export function conversationTitle(title: string | null, draftKind?: DraftKind): string {
  return title ?? t(draftKind === "shared" ? "nav.sharedDraft" : draftKind === "local" ? "nav.draft" : "nav.untitled");
}

/** Pins have their own order and are omitted from the Host's ordinary pages. */
export async function readConversations(mux: MuxClient, query: string, after: object | null, signal: AbortSignal) {
  const filter = {query, archived:false, workspace:{kind:"all"}};
  const [page, pins] = await Promise.all([
    mux.call<{entries: Entry[]; next: object | null; metadata_revision: string}>(api + "query/5/read", {filter, after}, signal),
    after ? undefined : mux.call<{entries: Pin[]; metadata_revision: string}>(api + "pinned/5/read", filter, signal),
  ]);
  if (!pins || (!pins.entries.length && pins.metadata_revision === page.metadata_revision)) return page;
  const entries = pins.entries.flatMap(pin => pin.status === "available" ? [pin.entry] : []);
  entries.push(...page.entries);
  const revision = pins.metadata_revision === page.metadata_revision ? page.metadata_revision : null;
  return {entries, next:page.next, metadata_revision:revision};
}
