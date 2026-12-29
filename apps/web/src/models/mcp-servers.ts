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
export interface Status {
  id:string;
  transport:"http" | "stdio" | "ssh_stdio";
  enabled:boolean;
  ready:boolean;
  credential?:Credential|null;
  tools:{name:string}[];
}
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
type Probe = {state:"passed"; server:Status} | {state:"failed"; error:string};
export function mcp<T>(mux: MuxClient, operation: string, request: unknown, signal?: AbortSignal) {
  const effect = ["read", "scan", "status", "credential-status", "oauth-wait"].includes(operation) ? "read" : "mutation";
  const version = operation === "refresh" ? 2 : 1;
  return mux.call<T>(`/api/v2/${CONFIG_API}/mcp-configuration/${operation}/${version}/${effect}`, request, signal);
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

function readyStatus(server:Server, observed?:Status) {
  const transport = server.transport;
  const http = transport.kind === "streamable_http";
  if (observed?.id !== server.id || observed.enabled !== true || observed.ready !== true ||
      observed.transport !== (http ? "http" : "stdio") || !Array.isArray(observed.tools)) return;
  const expected = http ? transport.credential : null;
  if ((expected || observed.credential) && !sameCredential(expected, observed.credential)) return;
  return observed;
}

export async function probeServer(mux:MuxClient, server:Server, expected:SettingsVersionWire, signal:AbortSignal) {
  const result = await mcp<Probe>(mux, "probe", {id:server.id, expected}, signal);
  if (result?.state === "passed") return readyStatus(server, result.server);
}

/** A null target applies pending settings and refreshes HTTP endpoints only. */
export async function refreshServers(mux:MuxClient, server:Server|null, expected:SettingsVersionWire, signal:AbortSignal) {
  const id = server?.id ?? null;
  const command = server?.transport.kind === "stdio";
  const reply = await mcp<{server:string|null; error:string|null; status:Servers["status"]}>(
    mux, "refresh", command ? {server:id, expected} : {server:id}, signal,
  );
  if (reply?.server !== id) return;
  if (command && reply.error === "catalog_changed") return "changed";
  if (reply.error !== null ||
      typeof reply.status?.settings_pending !== "boolean" || !Array.isArray(reply.status.servers)) return;
  if (!server) return {status:reply.status};
  const observed = readyStatus(server, reply.status.servers.find(item => item.id === id));
  if (observed) return {status:reply.status, observed};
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
