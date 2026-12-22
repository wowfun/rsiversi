import { modelRouteKey, type ModelRefWire } from "../models/setup-store.ts";

type ModelOption = HTMLOptionElement & {route?: ModelRefWire};

export function modelOption(doc: Document, route: ModelRefWire, displayName?: string): HTMLOptionElement {
  const option: ModelOption = doc.createElement("option");
  option.value = modelRouteKey(route);
  const trimmed = displayName?.trim();
  option.textContent = trimmed && trimmed !== route.model
    ? `${route.deployment} / ${trimmed}`
    : option.value;
  option.route = route;
  return option;
}

export function selectedModel(select: HTMLSelectElement): ModelRefWire | null {
  return (select.selectedOptions[0] as ModelOption | undefined)?.route ?? null;
}
