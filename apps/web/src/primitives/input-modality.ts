const NAVIGATION = new Set(["Tab", "Home", "End", "PageUp", "PageDown"]);
const POINTER_FOCUS = "data-rsi-pointer-focus";

// Keyboard navigation inside an opaque frame cannot clear the last pointer mark.
export function focusFromFrame(button: HTMLButtonElement) {
  button.focus({preventScroll:true, focusVisible:true});
  button.removeAttribute(POINTER_FOCUS);
}

export function focusReplacement(previous: Element | null, target: HTMLElement, options?: FocusOptions) {
  target.focus(options);
  if ((previous instanceof HTMLInputElement || previous instanceof HTMLTextAreaElement) &&
      (target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement) &&
      target.selectionStart !== null) {
    const {selectionStart, selectionEnd, selectionDirection} = previous;
    if (selectionStart !== null) target.setSelectionRange(selectionStart, selectionEnd, selectionDirection ?? undefined);
  }
}

export function bindInputModality(doc: Document, signal?: AbortSignal): () => void {
  const win = doc.defaultView;
  if (!win || signal?.aborted) return () => {};

  let pointer = false;
  let keyOrigin: EventTarget | undefined;
  function markFocus() {
    const active = doc.activeElement;
    if (active && active !== doc.body && !active.hasAttribute("contenteditable")) {
      active.toggleAttribute(POINTER_FOCUS, pointer);
    }
  }
  function keyboardFocus() {
    keyOrigin = undefined;
    pointer = false;
    markFocus();
  }

  const controller = signal ? undefined : new AbortController();
  const activeSignal = signal ?? controller!.signal;
  const opts = { capture: true, passive: true, signal: activeSignal } as const;
  win.addEventListener("pointerdown", () => {
    keyOrigin = undefined;
    if (!pointer) {
      pointer = true;
      markFocus();
    }
  }, opts);
  win.addEventListener("keydown", event => {
    if (!pointer) return;
    if (event.isComposing) {
      keyOrigin = undefined;
    } else if (NAVIGATION.has(event.key) || event.key.startsWith("Arrow")) {
      keyboardFocus();
    } else {
      // A keystroke that moves focus can originate inside an open shadow root.
      keyOrigin ??= event.composedPath()[0];
    }
  }, opts);
  win.addEventListener("focus", event => {
    if (keyOrigin !== undefined && event.composedPath()[0] !== keyOrigin) keyboardFocus();
    else markFocus();
  }, opts);
  win.addEventListener("blur", event => {
    if (!pointer) return;
    if (event.target === win) keyOrigin = undefined;
    else if (event.target instanceof win.Element) event.target.removeAttribute(POINTER_FOCUS);
  }, opts);
  activeSignal.addEventListener("abort", () => doc.activeElement?.removeAttribute(POINTER_FOCUS), { once: true });

  return () => controller?.abort();
}
