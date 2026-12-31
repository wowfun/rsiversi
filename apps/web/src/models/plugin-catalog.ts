import { t } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { utf8Bytes } from "../kernel/utf8.ts";
import { CONFIG_API } from "../kernel/wire-contracts.ts";

export interface HostPluginPage {
  offset: number;
  next_offset: number | null;
  total: number;
  plugins: Array<{
    instance: string;
    desired_plugin: string | null;
    enabled: boolean;
    observed: { plugin: string; state: string } | null;
  }>;
}

export const HOST_PLUGIN_PAGE_SIZE = 32;

export interface ProfileTarget {
  root: string;
  profile: string;
  leaf: string;
}

export interface LeafPreview {
  host_epoch: string;
  target: ProfileTarget;
  plugin: string;
  digest: string;
  previous_version: string;
  previous_enabled: boolean;
  enabled: boolean;
  effective_enabled: boolean;
}

export type LeafOutcome =
  | {state:"pending" | "unknown"}
  | {state:"saved"; version: string | null; directory_synced: boolean; application: string}
  | {state:"failed"; failure:{kind: string}};

export interface ProfileCatalogPage {
  selected: string | null;
  root: string | null;
  profiles: string[];
  leaves: Array<{
    target: ProfileTarget;
    plugin: string;
    enabled: boolean;
    allowed: string[];
  }>;
  next: string | null;
}

export type EnhancementProvenanceWire =
  | { kind: "local" }
  | { kind: "signed"; repository: string; sequence: string };

export interface EnhancementPackageStateWire {
  name: string;
  selected_digest: string | null;
  provenance: EnhancementProvenanceWire | null;
  leased_digests: string[];
  leased_digests_truncated: boolean;
  stale_lease_present: boolean;
}

export interface EnhancementAvailabilityWire {
  compiled: boolean;
  platform_supported: boolean;
  requires_node_runtime: boolean;
  missing_runtime_config: boolean;
}

export interface EnhancementConfigurationWire {
  status: "ready" | "blocked" | "guided" | "unsupported";
  editable_leaf_mode: "live_setting" | "single_leaf" | "multi_step" | "agent_preset" | "package_only" | "none";
  target: ProfileTarget | null;
  proposed_enabled: boolean | null;
  blocking_reasons: string[];
  next_action:
    | "open_settings"
    | "preview_leaf_edit"
    | "copy_profile"
    | "request_grant"
    | "configure_node_runtime"
    | "follow_guided_steps"
    | "manage_package"
    | "upgrade_to_full"
    | "none";
  guidance_steps: string[];
}

export interface EnhancementRuntimeWire {
  desired_enabled: boolean | null;
  observed_state:
    | "active"
    | "partial"
    | "pending"
    | "loading"
    | "failed"
    | "disabled"
    | "absent"
    | "unknown";
  restart_required: boolean;
  session_pinned_note: boolean;
}

export interface EnhancementItemWire {
  id: string;
  category: "runtime" | "builtin" | "package";
  availability: EnhancementAvailabilityWire;
  package: EnhancementPackageStateWire | null;
  configuration: EnhancementConfigurationWire;
  runtime: EnhancementRuntimeWire;
}

export interface EnhancementCatalogWire {
  host_epoch: string;
  edition: "core" | "full";
  compiled_capabilities: string[];
  selected_profile: string | null;
  profile_writable: boolean;
  package_authority: "owner" | "owner_only" | "unavailable";
  package_unavailable_reason: string | null;
  restart_required: boolean;
  items: EnhancementItemWire[];
}

const pluginStates = new Set(["pending", "loading", "active", "failed", "unloading", "disposed"]);

function pluginIdentifier(value: unknown): value is string {
  return typeof value === "string" && value.length > 0 && utf8Bytes(value, 256) <= 256 &&
    !/[\p{White_Space}\p{Cc}\p{Cs}]/u.test(value);
}

// Rust orders UTF-8 identifiers by Unicode scalar value. JS compares UTF-16 units.
function beforeInstance(left: string, right: string): boolean {
  for (let i = 0; i < left.length && i < right.length; i++) {
    const delta = left.codePointAt(i)! - right.codePointAt(i)!;
    if (delta) return delta < 0;
  }
  return left.length < right.length;
}

function isHostPluginPage(value: unknown, offset: number): value is HostPluginPage {
  const page = value as (HostPluginPage & {context?: {target?: {kind?: unknown}}}) | null;
  if (page?.context?.target?.kind !== "host" || page.offset !== offset ||
      !Number.isInteger(page.total) || page.total < 0 || page.total > 8192 ||
      !Array.isArray(page.plugins) ||
      page.plugins.length !== Math.min(HOST_PLUGIN_PAGE_SIZE, Math.max(0, page.total - offset))) return false;
  const end = offset + page.plugins.length;
  if (page.next_offset !== (end < page.total ? end : null)) return false;
  let previous = "";
  for (const row of page.plugins) {
    if (!pluginIdentifier(row?.instance) || !beforeInstance(previous, row.instance) ||
        typeof row.enabled !== "boolean" ||
        (row.desired_plugin === null ? row.enabled || !row.observed : !pluginIdentifier(row.desired_plugin)) ||
        (row.observed !== null && (!pluginIdentifier(row.observed?.plugin) || !pluginStates.has(row.observed.state)))) return false;
    previous = row.instance;
  }
  return true;
}

export async function readHostPlugins(mux: MuxClient, offset: number, signal: AbortSignal): Promise<HostPluginPage> {
  const page = await mux.call<unknown>(
    `/api/v2/${CONFIG_API}/configuration/plugins/3/read`,
    { target: { kind: "host" }, offset, limit: HOST_PLUGIN_PAGE_SIZE }, signal,
  );
  if (!isHostPluginPage(page, offset)) throw new MuxCallError("api", t("plugins.readFailed"));
  return page;
}

export function readProfilePage(mux: MuxClient, profile: string | null, after: string | null, signal: AbortSignal) {
  return mux.call<ProfileCatalogPage>(
    `/api/v2/${CONFIG_API}/profile-leaves/catalog/4/read`, {profile, after}, signal,
  );
}

export function readEnhancementsCatalog(mux: MuxClient, signal: AbortSignal) {
  return mux.call<EnhancementCatalogWire>(
    `/api/v2/${CONFIG_API}/enhancements/catalog/1/read`, {}, signal,
  );
}

export async function previewProfileLeaf(
  mux: MuxClient,
  target: ProfileTarget,
  enabled: boolean,
  signal: AbortSignal,
  expectedHostEpoch?: string,
): Promise<LeafPreview> {
  const raw = await mux.call<unknown>(
    `/api/v2/${CONFIG_API}/profile-leaves/preview/4/read`,
    { target, change: { kind: "enabled", enabled } },
    signal,
  );
  return validateLeafPreview(raw, target, enabled, expectedHostEpoch);
}

export async function commitProfileLeaf(mux: MuxClient, submitted: LeafPreview, signal?: AbortSignal): Promise<LeafOutcome> {
  const { target, host_epoch, digest, enabled } = submitted;
  let raw: unknown;
  try {
    raw = await mux.call<unknown>(
      `/api/v2/${CONFIG_API}/profile-leaves/commit/4/mutation`,
      { target, change: { kind: "enabled", enabled }, host_epoch, digest },
      signal,
    );
  } catch (error) {
    if (error instanceof MuxCallError && error.kind === "domain") {
      const failureKind = extractLeafDomainFailure(error);
      if (failureKind) {
        return { state: "failed", failure: { kind: failureKind } };
      }
    }
    throw error;
  }
  return validateLeafCommitReply(raw, submitted);
}

export type ProfileEdit = Pick<LeafPreview, "enabled" | "plugin">;

export async function setProfileLeaf(mux: MuxClient, target: ProfileTarget, edit: ProfileEdit, signal: AbortSignal) {
  const preview = await previewProfileLeaf(mux, target, edit.enabled, signal);
  if (preview.plugin !== edit.plugin) throw new MuxCallError("api", t("enhancements.previewInvalid"));
  return commitProfileLeaf(mux, preview, signal);
}

const LEAF_FAILURE_KINDS = new Set([
  "unauthorized",
  "not_leaf",
  "disabled_ancestor",
  "preparation",
  "conflict",
  "busy",
  "source",
  "invalid",
]);

export function sameProfileTarget(candidate: unknown, expected: ProfileTarget): boolean {
  if (!candidate || typeof candidate !== "object") return false;
  const value = candidate as Partial<ProfileTarget>;
  return (
    value.root === expected.root &&
    value.profile === expected.profile &&
    value.leaf === expected.leaf
  );
}

function validHexDigest(value: unknown): value is string {
  return typeof value === "string" && /^[0-9a-f]{64}$/.test(value);
}

function validHostEpoch(value: unknown): value is string {
  return typeof value === "string" && value.length > 0 && value.length <= 128;
}

function validateLeafPreview(
  raw: unknown,
  target: ProfileTarget,
  enabled: boolean,
  expectedHostEpoch?: string,
): LeafPreview {
  if (!raw || typeof raw !== "object") {
    throw new MuxCallError("api", t("enhancements.previewInvalid"));
  }
  const preview = raw as Partial<LeafPreview>;
  const epochMatches =
    validHostEpoch(preview.host_epoch) &&
    (expectedHostEpoch === undefined || preview.host_epoch === expectedHostEpoch);
  if (
    !epochMatches ||
    !sameProfileTarget(preview.target, target) ||
    preview.enabled !== enabled ||
    !validHexDigest(preview.digest) ||
    typeof preview.plugin !== "string" ||
    preview.plugin.length === 0 ||
    typeof preview.previous_enabled !== "boolean" ||
    typeof preview.effective_enabled !== "boolean"
  ) {
    throw new MuxCallError("api", t("enhancements.previewInvalid"));
  }
  return preview as LeafPreview;
}

function extractLeafDomainFailure(error: MuxCallError): string | null {
  const detail = error.detail as { kind?: unknown; code?: unknown } | null;
  if (typeof detail?.kind === "string" && LEAF_FAILURE_KINDS.has(detail.kind)) {
    return detail.kind;
  }
  if (typeof detail?.code === "string" && LEAF_FAILURE_KINDS.has(detail.code)) {
    return detail.code;
  }
  return null;
}

function validateLeafCommitReply(raw: unknown, submitted: LeafPreview): LeafOutcome {
  if (!raw || typeof raw !== "object") return { state: "unknown" };
  const reply = raw as { preview?: unknown; outcome?: unknown };
  const echoed = reply.preview as Partial<LeafPreview> | undefined;
  if (!sameProfileTarget(echoed?.target, submitted.target) ||
      echoed?.plugin !== submitted.plugin ||
      echoed.enabled !== submitted.enabled ||
      echoed.host_epoch !== submitted.host_epoch ||
      echoed.digest !== submitted.digest) {
    return { state: "unknown" };
  }
  const outcome = reply.outcome as Partial<LeafOutcome> | undefined;
  if (!outcome || typeof outcome !== "object" || typeof outcome.state !== "string") {
    return { state: "unknown" };
  }
  if (outcome.state === "saved") {
    const saved = outcome as { version?: unknown; directory_synced?: unknown; application?: unknown };
    if (
      typeof saved.directory_synced !== "boolean" ||
      typeof saved.application !== "string" ||
      (saved.version !== null && saved.version !== undefined && typeof saved.version !== "string")
    ) {
      return { state: "unknown" };
    }
    return {
      state: "saved",
      version: (saved.version as string | null) ?? null,
      directory_synced: saved.directory_synced,
      application: saved.application,
    };
  }
  if (outcome.state === "failed") {
    const failed = outcome as { failure?: { kind?: unknown } };
    if (typeof failed.failure?.kind !== "string") return { state: "unknown" };
    return { state: "failed", failure: { kind: failed.failure.kind } };
  }
  if (outcome.state === "pending" || outcome.state === "unknown") {
    return { state: outcome.state };
  }
  return { state: "unknown" };
}
