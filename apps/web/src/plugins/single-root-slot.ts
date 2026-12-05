import type { RegisteredSlotContribution, SlotRegistry } from "../kernel/slots.ts";

type SingleRootSlot = "sidebar.brand.name" | "sidebar.brand.mark" | "conversation.hero.brand.mark" | "shell.bottom";

/** Mounts the first ordered contribution while the root outlet is shown. */
export function singleRootSlot(
  slots: SlotRegistry,
  name: SingleRootSlot,
  element: HTMLElement,
  fallback?: Node,
  props?: Record<string, unknown>,
) {
  element.dataset.slot = name;
  let current: RegisteredSlotContribution | undefined;
  let unmount: (() => void) | undefined;
  let unsubscribe: (() => void) | undefined;
  const render = () => {
    const next = slots.contributionsFor(name)[0];
    if (next === current) return;
    current = next;
    const previous = unmount;
    unmount = undefined;
    previous?.();
    if (current !== next || !unsubscribe) return;
    if (!next) {
      element.replaceChildren();
      if (fallback) element.append(fallback);
      return;
    }
    const container = element.ownerDocument.createElement("span");
    element.replaceChildren(container);
    const dispose = slots.mountContribution(next, container, name, props, "root");
    if (next === current) unmount = dispose;
    else dispose();
  };
  return {
    element,
    show(visible: boolean) {
      if (visible === Boolean(unsubscribe)) return;
      if (visible) {
        if (fallback) element.replaceChildren(fallback);
        unsubscribe = slots.subscribe(name, render);
        render();
      } else {
        unsubscribe?.();
        unsubscribe = undefined;
        current = undefined;
        unmount?.();
        unmount = undefined;
        element.replaceChildren();
      }
    },
  };
}
