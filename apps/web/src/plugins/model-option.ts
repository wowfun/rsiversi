import { t } from "../kernel/i18n.ts";
import { modelRouteKey, type ModelRefWire } from "../models/setup-store.ts";

type ModelOption = HTMLOptionElement & {route?: ModelRefWire};

export async function preserveModelFocus(
  control: HTMLElement, change: () => Promise<unknown>, target: () => HTMLElement | null | undefined,
) {
  const doc = control.ownerDocument;
  const focused = doc.activeElement === control;
  const pending = change();
  // While a control is disabled the browser can drop focus, or the dialog can move it to Close.
  const fallback = doc.activeElement;
  await pending;
  if (focused && (doc.activeElement === fallback || doc.activeElement === doc.body)) target()?.focus();
}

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

export function selectSavedValue(select: HTMLSelectElement, value: string): void {
  const last = select.options[select.options.length - 1];
  if (last?.disabled && last.value !== value) last.remove();
  select.value = value;
  if (select.selectedIndex >= 0) return;
  const unavailable = select.ownerDocument.createElement("option");
  unavailable.value = value;
  unavailable.textContent = t("settings.models.unavailableChoice", {value});
  unavailable.disabled = true;
  unavailable.selected = true;
  select.append(unavailable);
}
