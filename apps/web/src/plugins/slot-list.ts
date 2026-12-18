import { createSlotListRenderer, type RegisteredSlotContribution, type SlotName, type SlotRegistry } from "../kernel/slots.ts";

/** Keeps unchanged list items mounted while peers change. An undefined owner hides the outlet. */
export function slotList<Owner>(
  element: HTMLElement,
  slots: SlotRegistry,
  name: SlotName,
  mount: (item: RegisteredSlotContribution, host: HTMLElement, owner: Owner) => () => void,
  {tag = "span", fallbackPlugin, focusOnRemoval}: {
    tag?: "span" | "div";
    fallbackPlugin?: string;
    focusOnRemoval?(container: HTMLElement): void;
  } = {},
) {
  element.dataset.slot = name;
  element.hidden = true;
  const display = createSlotListRenderer(element, tag, mount);
  let owner: Owner | undefined;
  let unsubscribe: (() => void) | undefined;
  let rendering = false;
  let pending = false;

  function render() {
    pending = true;
    if (rendering) return;
    rendering = true;
    try {
      while (pending) {
        pending = false;
        const current = owner;
        if (current === undefined) {
          display(undefined);
          element.hidden = true;
          continue;
        }
        const entries = slots.contributionsFor(name);
        const items = fallbackPlugin ? entries.filter(item => item.pluginId !== fallbackPlugin ||
          !entries.some(peer => peer.pluginId !== fallbackPlugin && peer.id === item.id && peer.order === item.order)) : entries;
        display(current, items, focusOnRemoval);
        if (!items.length) element.hidden = true;
      }
    } finally {
      rendering = false;
    }
  }

  return (next: Owner | undefined) => {
    if (owner === next) return;
    owner = next;
    if (next === undefined) {
      unsubscribe?.();
      unsubscribe = undefined;
    } else {
      unsubscribe ??= slots.subscribe(name, render);
    }
    render();
  };
}
