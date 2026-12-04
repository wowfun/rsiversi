import type { MuxClient } from "../kernel/mux-client.ts";
import type { WorkspaceLocation } from "./session-store.ts";

interface Entry {
  session: string;
  path: string;
  location: WorkspaceLocation;
  working_directory?: string;
  workspace: string | null;
  metadata: { title: string | null; pinned: boolean };
}
type Pin = { status: "available"; entry: Entry } | { status: "missing" };

/** Pins have their own order and are omitted from the Host's ordinary pages. */
export async function readConversations(mux: MuxClient, query: string, after: object | null, signal: AbortSignal) {
  const api = "/api/v2/rsi-navigation-api/17/navigation/";
  const filter = {query, archived:false, workspace:{kind:"all"}};
  const [page, pins] = await Promise.all([
    mux.call<{entries: Entry[]; next: object | null}>(api + "query/5/read", {filter, after}, signal),
    after ? undefined : mux.call<{entries: Pin[]}>(api + "pinned/5/read", filter, signal),
  ]);
  if (!pins?.entries.length) return page;
  const entries = pins.entries.flatMap(pin => pin.status === "available" ? [pin.entry] : []);
  entries.push(...page.entries);
  return {entries, next:page.next};
}
