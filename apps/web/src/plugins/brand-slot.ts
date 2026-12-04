import type { RegisteredSlotContribution, SlotRegistry } from "../kernel/slots.ts";

type BrandSlot = "sidebar.brand.name" | "sidebar.brand.mark" | "conversation.hero.brand.mark";

/** Mounts the winning root contribution only while its brand outlet is shown. */
export function brandSlot(
  slots: SlotRegistry,
  name: BrandSlot,
  fallback: Node,
  size?: number,
) {
  const doc = fallback.ownerDocument!;
  const element = doc.createElement(name === "sidebar.brand.name" ? "strong" : "span");
  element.dataset.slot = name;
  const props = size === undefined ? undefined : {size};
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
      element.replaceChildren(fallback);
      return;
    }
    const container = doc.createElement("span");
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
        element.replaceChildren(fallback);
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
