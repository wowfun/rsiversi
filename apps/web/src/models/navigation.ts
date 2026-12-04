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
  metadata: { title: string | null; pinned: boolean };
}
type Pin = { status: "available"; entry: Entry } | { status: "missing" };

export function conversationTitle(title: string | null, blank?: boolean): string {
  return title ?? t(blank ? "nav.sharedDraft" : "nav.untitled");
}

/** Pins have their own order and are omitted from the Host's ordinary pages. */
export async function readConversations(mux: MuxClient, query: string, after: object | null, signal: AbortSignal) {
  const api = "/api/v2/rsi-navigation-api/17/navigation/";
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
