import { modelRouteKey, type ModelRefWire } from "../models/setup-store.ts";

type ModelOption = HTMLOptionElement & {route?: ModelRefWire};

export function modelOption(doc: Document, route: ModelRefWire): HTMLOptionElement {
  const option: ModelOption = doc.createElement("option");
  option.value = modelRouteKey(route);
  option.textContent = option.value;
  option.route = route;
  return option;
}

export function selectedModel(select: HTMLSelectElement): ModelRefWire | null {
  return (select.selectedOptions[0] as ModelOption | undefined)?.route ?? null;
}
