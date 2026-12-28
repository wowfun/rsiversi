import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { CONFIG_API, type SettingsVersionWire } from "./setup-store.ts";

interface Credential { owner: "rsi.mcp"; slot: string }
interface BaseServer {
  id: string;
  enabled: boolean;
  tools: string[];
  resource_templates: boolean;
}
export interface HttpServer extends BaseServer {
  transport: {
    kind: "streamable_http";
    url: string;
    credential?: Credential | null;
    oauth?: {authorization_endpoint: string; token_endpoint: string; client_id: string; scope?: string};
  };
}
export type Environment = {kind:"literal"; value:string} | {kind:"credential"; reference:Credential};
export interface StdioServer extends BaseServer {
  transport: {
    kind: "stdio";
    program: string;
    arguments: string[];
    cwd: string;
    environment: Record<string, Environment>;
  };
}
export type Server = HttpServer | StdioServer;
export interface Status { id:string; enabled:boolean; ready:boolean; credential?:Credential|null; tools:{name:string}[] }
export interface Servers {
  version: SettingsVersionWire;
  can_manage_stdio: boolean;
  servers: Server[];
  status: {settings_pending:boolean; servers:Status[]};
}
export type Change =
  | {action:"upsert"; server:Server; secrets?:Record<string,string>; confirm_stdio?:boolean}
  | {action:"remove"; id:string}
  | {action:"import"; servers:Server[]};
export interface Scan {
  source: "codex" | "claude_code" | "kimi_code" | "zcode" | "antigravity";
  state: "read" | "missing" | "unreadable" | "invalid";
  skipped: boolean;
  candidates: {server:Server; disabled:boolean; project:boolean}[];
}
interface Receipt {
  saved: Servers;
  credentials_retained:boolean;
  convergence: {state:"applied" | "pending_reload" | "failed"};
}
export type Probe = {state:"passed"; server:Status} | {state:"failed"; error:string};
export function mcp<T>(mux: MuxClient, operation: string, request: unknown, signal?: AbortSignal) {
  const effect = ["read", "scan", "status", "credential-status", "oauth-wait"].includes(operation) ? "read" : "mutation";
  return mux.call<T>(`/api/v2/${CONFIG_API}/mcp-configuration/${operation}/1/${effect}`, request, signal);
}

export function readServers(mux:MuxClient, signal:AbortSignal) {
  return mcp<Servers>(mux, "read", {}, signal);
}

type Binding = HttpServer["transport"]["credential"];
function sameCredential(expected:Binding, actual:Binding) {
  return !!expected && actual?.owner === expected.owner && actual.slot === expected.slot;
}

export async function connectorCredential(mux:MuxClient, operation:"credential-status" | "credential-unset",
    server:HttpServer, signal:AbortSignal) {
  const target = {server:server.id, reference:server.transport.credential};
  const reply = await mcp<{target:typeof target; removed?:boolean}>(mux, operation, target, signal);
  const removing = operation === "credential-unset";
  if (reply?.target?.server !== target.server || !sameCredential(target.reference, reply.target.reference) ||
      (removing && typeof reply.removed !== "boolean")) {
    throw new MuxCallError(removing ? "outcome_unknown" : "api", "Unexpected connector credential reply");
  }
  return reply;
}

export async function refreshConnector(mux:MuxClient, server:HttpServer, signal:AbortSignal) {
  const reply = await mcp<{server:string; error:string|null; status:Servers["status"]}>(
    mux, "refresh", {server:server.id}, signal,
  );
  if (reply.server !== server.id || reply.error !== null) return;
  const observed = reply.status.servers.find(item => item.id === server.id);
  if (!observed?.ready || !sameCredential(server.transport.credential, observed.credential)) return;
  return {status:reply.status, observed};
}

/** Only the server's returned definitions replace a saved draft. A lost reply is reconciled by reading. */
export async function saveServers(mux:MuxClient, expected:SettingsVersionWire, change:Change, signal:AbortSignal) {
  try {
    const result = await mcp<Receipt>(mux, "save", {expected, change}, signal);
    return {saved:result.saved, state:result.convergence.state, retained:result.credentials_retained};
  } catch (error) {
    if (signal.aborted || !(error instanceof MuxCallError && error.kind === "outcome_unknown")) throw error;
    return {saved:await readServers(mux, signal), state:"reconciled" as const, retained:false};
  }
}
