import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { CONFIG_API, type SettingsVersionWire } from "./setup-store.ts";

export interface Source { name: string; url: string; public_key: string }
export interface Package { name: string; digest: string }
export interface Offer extends Package { selected: string | null }
export interface Listing { id: string; source: Source; packages: Offer[] }
export interface Review {
  operation_id: string;
  source_id: string;
  name: string;
  manifest_sha256: string;
  dependency_closure_digests: Record<string, string>;
}
export interface Installation {
  operation_id: string;
  source_id: string;
  name: string;
  phase: "installing" | "cancelling" | "publishing" | "installed" | "cancelled" | "failed";
  failure?: Record<string, string>;
}
export interface Selection {
  installed: Package[];
  more: boolean;
  listing: Listing | null;
  default_source: Source | null;
  sources?: Source[];
  sources_version: SettingsVersionWire;
  operation?: Installation | null;
}
export type SelectionAction = "status" | "discover" | "forget-source" | "remove";
export type Operation = SelectionAction | "review" | "install" | "operation-status" | "cancel";
const paths = {
  status: "status/2/read", discover: "discover/2/mutation", "forget-source": "forget-source/1/mutation",
  review: "review/1/mutation", install: "install/2/mutation", remove: "remove/2/mutation",
  "operation-status": "operation-status/1/read", cancel: "cancel/1/mutation",
} as const;

export function marketCall<T>(mux:MuxClient, operation:Operation, body:object, signal?:AbortSignal) {
  return mux.call<T>(`/api/v2/${CONFIG_API}/package-market/${paths[operation]}`, body, signal);
}

/** Resolve only the index the user selected. A proposal cannot supply a trust root or URL. */
export async function packageOffer(mux:MuxClient, name:string, signal:AbortSignal) {
  const state = await marketCall<Selection>(mux,"status",{},signal);
  const listing = state.listing ?? (state.default_source
    ? (await marketCall<Selection>(mux,"discover",{source:state.default_source},signal)).listing : null);
  const item = listing?.packages.find(entry=>entry.name === name);
  return item && listing ? {listing,item} : undefined;
}

/** Follow the sorted installed list only if its first page and current listing omit the name. */
export async function selectedDigest(mux:MuxClient, name:string, signal:AbortSignal, initial?:Selection) {
  let after;
  do {
    const state:Selection = !after && initial ? initial : await marketCall(mux,"status",{after},signal);
    const installed = state.installed.find(item => item.name === name);
    if (installed) return installed.digest;
    if (!after) {
      const entry = state.listing?.packages.find(item => item.name === name);
      if (entry) return entry.selected;
    }
    after = state.more ? state.installed.at(-1)?.name : undefined;
  } while (after && after < name);
  return null;
}

export async function checkInstall(mux:MuxClient, id:string, pkg:Package, signal:AbortSignal) {
  let phase:Installation["phase"] | undefined;
  for (;;) {
    const item = await marketCall<Installation | null>(mux,"operation-status",{operation_id:id, wait_while:phase},signal);
    if (!item) return (await selectedDigest(mux,pkg.name,signal)) === pkg.digest;
    if (item.phase === "installed") return true;
    if (item.phase === "failed" || item.phase === "cancelled") return false;
    phase = item.phase;
  }
}

export async function installPackage(mux:MuxClient, plan:Review, signal:AbortSignal) {
  try {
    await marketCall(mux,"install",plan,signal);
    return true;
  } catch (error) {
    if (!(error instanceof MuxCallError) || error.kind !== "outcome_unknown" || signal.aborted) throw error;
    return checkInstall(mux,plan.operation_id,{name:plan.name, digest:plan.manifest_sha256},signal);
  }
}
