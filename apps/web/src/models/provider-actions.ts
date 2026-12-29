import { MuxCallError } from "../kernel/mux-client.ts";
import {
  credentialMapKey, isModelDisplayName, isModelIdentifier, providerSlot, providerSnapshot,
  type DiscoveredModelWire, type DiscoveryRequestWire,
  type ManagedProviderWire, type ProviderKind, type ProviderQuota, type ProvidersSnapshotWire,
  type SetupController, type SetupMessage,
} from "./setup-store.ts";

export async function readProviderQuota(
  setup: SetupController, deployment: string, expected_revision: string, signal: AbortSignal,
): Promise<ProviderQuota> {
  const reading = await setup.providerCall<ProviderQuota | null>(
    "providers/quota/1/read", { deployment, expected_revision }, signal,
  );
  if (reading?.status === "unsupported" || reading?.status === "expired") return {status:reading.status};
  if (reading?.status === "available" && typeof reading.sufficient === "boolean" &&
      Array.isArray(reading.balances) && reading.balances.length && reading.balances.every(balance =>
        typeof balance?.unit === "string" && balance.unit.trim() !== "" &&
        typeof balance.remaining === "string" && /^-?\d+(?:\.\d+)?$/.test(balance.remaining))) return reading;
  return {status:"unavailable"};
}

export function saveCredential(
  setup: SetupController, provider: ProviderKind, slot: string, secret: string,
): Promise<boolean> {
  return writeCredential(setup, provider, slot, secret);
}

export function unsetCredential(setup: SetupController, provider: ProviderKind, slot: string): Promise<boolean> {
  return writeCredential(setup, provider, slot);
}

async function writeCredential(
  setup: SetupController, provider: ProviderKind, slot: string, secret?: string,
): Promise<boolean> {
  const operation = secret === undefined ? "unset" : "set";
  const label = `credential-${operation}`;
  const address = {slot: `${provider}/${slot}`};
  const unknown: SetupMessage = [
    operation === "set" ? "settings.models.keyUnconfirmed" : "settings.models.removalUnconfirmed", address,
  ];
  setup.setBusyOperation(label);
  try {
    const receipt = await setup.providerCall<{ operation: string; removed?: boolean | null }>(
      `provider-credentials/${operation}/3/mutation`,
      secret === undefined ? {provider, slot} : {provider, slot, secret},
    );
    if (receipt?.operation !== operation ||
        (operation === "set" ? receipt.removed != null : typeof receipt.removed !== "boolean")) {
      setup.pushReceipt(label, "unknown", unknown);
      return false;
    }
    await setup.acceptCredentialWrite(provider, slot);
    const key = operation === "set" ? "settings.models.keySaved"
      : receipt.removed ? "settings.models.keyRemoved" : "settings.models.keyAbsent";
    setup.pushReceipt(label, "confirmed", [key, address]);
    return true;
  } catch (err) {
    if (err instanceof MuxCallError && err.kind === "outcome_unknown") {
      setup.pushReceipt(label, "unknown", unknown);
    } else {
      setup.pushReceipt(label, "failed", String(err instanceof Error ? err.message : err));
    }
    return false;
  } finally {
    setup.setBusyOperation(null);
  }
}

export function isTokenCapacity(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value > 0 && value <= 0xffff_ffff;
}

function isDiscoveryList(value: unknown): value is DiscoveredModelWire[] {
  if (!Array.isArray(value) || value.length > 4096) return false;
  const seen = new Set<string>();
  for (const model of value) {
    if (!isModelIdentifier(model?.id) || seen.has(model.id) ||
        (model.name != null && !isModelDisplayName(model.name))) return false;
    const {context_window_tokens:context, max_output_tokens:output} = model;
    if ((context != null && !isTokenCapacity(context)) || (output != null && !isTokenCapacity(output)) ||
        (context != null && output != null && output > context)) return false;
    seen.add(model.id);
  }
  return true;
}

export async function discoverModels(
  setup: SetupController,
  request: DiscoveryRequestWire,
  transientSecret: string,
  signal: AbortSignal,
): Promise<DiscoveredModelWire[]> {
  const reply = await setup.providerCall<{request?: DiscoveryRequestWire; models?: unknown} | null>("providers/discover/2/read", {
    request, secret: transientSecret || undefined,
  }, signal);
  if (
    reply?.request?.provider !== request.provider ||
    reply.request.endpoint !== request.endpoint ||
    reply.request.slot !== request.slot ||
    !isDiscoveryList(reply.models)
  ) {
    throw new Error("Invalid provider discovery reply.");
  }
  return reply.models;
}

// JSON object order may change on the Host. Array positions and literal keys must still match.
export function sameProviderValue(expected: unknown, actual: unknown): boolean {
  if (expected === actual) return true;
  if (!expected || !actual || typeof expected !== "object" || typeof actual !== "object" ||
      Array.isArray(expected) !== Array.isArray(actual)) return false;
  const keys = Object.keys(expected);
  return keys.length === Object.keys(actual).length && keys.every(key =>
    Object.hasOwn(actual, key) && sameProviderValue(Reflect.get(expected, key), Reflect.get(actual, key)));
}

export async function saveProviderDeployment(
  setup: SetupController,
  definition: ManagedProviderWire,
  expectedRevision: string,
  previousName: string | null,
): Promise<ProvidersSnapshotWire | null> {
  const currentProviders = setup.store.getSnapshot().providersSnapshot;
  if (!currentProviders) return null;
  const deploymentName = definition.config.deployment;
  const deployments = currentProviders.deployments;
  if (
    previousName !== deploymentName &&
    deployments.some(d => d.config.deployment === deploymentName)
  ) {
    setup.pushReceipt(
      "providers-replace",
      "failed",
      ["settings.models.nameTaken", {deployment: deploymentName}],
    );
    return null;
  }
  const nextDeployments = previousName === null
    ? [...deployments, definition]
    : deployments.map(row => row.config.deployment === previousName ? definition : row);

  setup.setBusyOperation("providers-replace");
  try {
    const response = await setup.providerCall<unknown>(
      "providers/replace/1/mutation",
      {
        expected_revision: expectedRevision,
        deployments: nextDeployments,
      },
    );
    const updated = providerSnapshot(response, expectedRevision);
    if (!updated || !sameProviderValue(nextDeployments, updated.deployments)) {
      throw new MuxCallError("outcome_unknown", "Unexpected provider replacement receipt");
    }
    setup.acceptProviderWrite(updated);
    if (
      updated.applying ||
      updated.applied_revision !== updated.desired_revision ||
      updated.diagnostic
    ) {
      setup.pushReceipt("providers-replace", "confirmed", ["settings.models.routeSaved", {deployment: deploymentName}]);
      return updated;
    }

    setup.pushReceipt(
      "providers-replace",
      "confirmed",
      ["settings.models.routeApplied", {deployment: deploymentName, revision: updated.applied_revision}],
    );
    await refreshAfterProviderWrite(setup, updated);
    return updated;
  } catch (err) {
    if (err instanceof MuxCallError && err.kind === "outcome_unknown") {
      setup.pushReceipt(
        "providers-replace",
        "unknown",
        ["settings.models.providerUnconfirmed"],
      );
    } else {
      const latest = setup.store.getSnapshot().allowed
        ? await setup.readProviders().catch(() => null)
        : null;
      if (latest && latest.desired_revision !== expectedRevision) {
        setup.acceptProviderWrite(latest);
        setup.pushReceipt("providers-replace", "failed", ["settings.models.conflict"]);
      } else {
        setup.pushReceipt(
          "providers-replace",
          "failed",
          String(err instanceof Error ? err.message : err),
        );
      }
    }
    return null;
  } finally {
    setup.setBusyOperation(null);
  }
}

export async function removeProviderDeployment(
  setup: SetupController,
  entry: ManagedProviderWire, expectedRevision: string, removeCredential: boolean,
): Promise<boolean> {
  const {deployment} = entry.config;
  const slot = providerSlot(entry);
  const address = {slot: `${entry.provider}/${slot}`};
  const keyUnknown: SetupMessage = ["settings.models.removalUnconfirmed", address];
  const unconfirmed = () => {
    if (removeCredential) setup.pushReceipt("credential-unset", "unknown", keyUnknown);
    setup.pushReceipt("providers-remove", "unknown", ["settings.models.providerUnconfirmed"]);
    return false;
  };
  setup.setBusyOperation("providers-remove");
  try {
    const reply = await setup.providerCall<{
      snapshot: ProvidersSnapshotWire;
      credential: "kept" | "removed" | "absent" | "failed" | "unknown";
    }>("providers/remove/1/mutation", {
      expected_revision: expectedRevision, deployment, remove_credential: removeCredential,
    });
    const snapshot = providerSnapshot(reply?.snapshot, expectedRevision);
    if (!snapshot || snapshot.deployments.some(d => d.config.deployment === deployment)) {
      return unconfirmed();
    }
    const retiredKey = removeCredential && reply.credential !== "kept"
      ? credentialMapKey(entry.provider, slot) : undefined;
    setup.acceptProviderWrite(snapshot, retiredKey);
    const applied = !snapshot.applying && !snapshot.diagnostic && snapshot.applied_revision === snapshot.desired_revision;
    setup.pushReceipt(
      "providers-remove",
      "confirmed",
      [applied ? "settings.models.routeRemoved" : "settings.models.routeRemovalSaved", {deployment}],
    );
    if (removeCredential) {
      const {credential} = reply;
      if (credential === "kept") {
        setup.pushReceipt("credential-unset", "confirmed", ["settings.models.keyKept", address]);
      } else if (credential === "failed") {
        setup.pushReceipt("credential-unset", "failed", ["settings.models.keyRemovalFailed", address]);
      } else if (applied && (credential === "removed" || credential === "absent")) {
        const key = credential === "removed" ? "settings.models.keyRemoved" : "settings.models.keyAbsent";
        setup.pushReceipt("credential-unset", "confirmed", [key, address]);
      } else {
        setup.pushReceipt("credential-unset", "unknown", keyUnknown);
      }
    }
    await refreshAfterProviderWrite(setup, snapshot);
    return true;
  } catch (err) {
    if (err instanceof MuxCallError && err.kind === "outcome_unknown") return unconfirmed();
    setup.pushReceipt("providers-remove", "failed", String(err instanceof Error ? err.message : err));
    return false;
  } finally {
    setup.setBusyOperation(null);
  }
}

async function refreshAfterProviderWrite(setup: SetupController, snapshot: ProvidersSnapshotWire): Promise<void> {
  const current = setup.store.getSnapshot();
  if (!current.allowed || current.providersSnapshot !== snapshot) return;
  try {
    await setup.refreshConfiguredModels();
  } catch (error) {
    setup.pushReceipt("models-list", "failed", String(error instanceof Error ? error.message : error));
  }
}
