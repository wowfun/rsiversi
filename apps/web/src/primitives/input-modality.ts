export type InputModality = "keyboard" | "pointer";

const MODIFIER_KEYS = new Set([
  "Alt",
  "AltGraph",
  "CapsLock",
  "Control",
  "Meta",
  "NumLock",
  "ScrollLock",
  "Shift",
]);

/**
 * Tracks whether the most recent user interaction came from keyboard or pointer
 * input and publishes `data-input-modality` on `<html>` so pointer clicks can
 * suppress focus rings on non-editable controls while keyboard focus stays clear.
 */
export function bindInputModality(doc: Document, signal?: AbortSignal): () => void {
  const root = doc.documentElement;
  const win = doc.defaultView;
  if (!root || !win) return () => {};

  let current: InputModality | undefined;
  const set = (modality: InputModality) => {
    if (current !== modality) {
      current = modality;
      if (root.dataset.inputModality !== modality) {
        root.dataset.inputModality = modality;
      }
    }
  };

  set("keyboard");

  const onPointer = () => set("pointer");
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.metaKey || event.ctrlKey || event.altKey) {
      if (event.key === "Tab" || event.key === "Escape") set("keyboard");
      return;
    }
    if (!MODIFIER_KEYS.has(event.key)) set("keyboard");
  };

  const controller = signal ? undefined : new AbortController();
  const activeSignal = signal ?? controller!.signal;
  const opts = { capture: true, passive: true, signal: activeSignal } as const;
  win.addEventListener("pointerdown", onPointer, opts);
  win.addEventListener("mousedown", onPointer, opts);
  win.addEventListener("keydown", onKeyDown, opts);

  return () => {
    controller?.abort();
  };
}
