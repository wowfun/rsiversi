import type { RegisteredSlotContribution, SlotRegistry } from "../kernel/slots.ts";

type SingleRootSlot = "sidebar.brand.name" | "sidebar.brand.mark" | "sidebar.settings"
  | "conversation.hero.brand.mark" | "shell.bottom" | "settings.header" | "settings.close";

/** Mounts the first ordered contribution while the root outlet is shown. */
export function singleRootSlot(
  slots: SlotRegistry,
  name: SingleRootSlot,
  element: HTMLElement,
  fallback?: Node,
  defaultProps?: Record<string, unknown>,
) {
  element.dataset.slot = name;
  let props = defaultProps;
  let current: RegisteredSlotContribution | undefined;
  let unmount: (() => void) | undefined;
  let unsubscribe: (() => void) | undefined;
  const render = (propsChanged = false) => {
    const next = slots.contributionsFor(name)[0];
    if (next === current && !(next && propsChanged)) return;
    const mountProps = props;
    current = next;
    const previous = unmount;
    unmount = undefined;
    previous?.();
    if (current !== next || !unsubscribe || props !== mountProps) return;
    if (!next) {
      element.replaceChildren();
      if (fallback) element.append(fallback);
      return;
    }
    const container = element.ownerDocument.createElement("span");
    element.replaceChildren(container);
    const dispose = slots.mountContribution(next, container, name, mountProps, "root");
    if (next === current && props === mountProps) unmount = dispose;
    else dispose();
  };
  return {
    element,
    show(visible: boolean, nextProps = defaultProps) {
      const changed = nextProps !== props;
      props = nextProps;
      if (visible === Boolean(unsubscribe)) {
        if (visible && changed) render(true);
        return;
      }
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
