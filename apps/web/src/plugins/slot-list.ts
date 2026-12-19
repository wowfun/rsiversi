import { createSlotListRenderer, createSlotRefresh, type RegisteredSlotContribution, type SlotName, type SlotRegistry } from "../kernel/slots.ts";

/** Keeps unchanged list items mounted while peers change. An undefined owner hides the outlet. */
export function slotList<Owner>(
  element: HTMLElement,
  slots: SlotRegistry,
  name: SlotName,
  mount: (item: RegisteredSlotContribution, host: HTMLElement, owner: Owner) => () => void,
  {tag = "span", fallbackPlugin, focusOnRemoval, arrangeWithSiblings}: {
    tag?: "span" | "div";
    fallbackPlugin?: string;
    arrangeWithSiblings?(items: readonly RegisteredSlotContribution[]): void;
    focusOnRemoval?(container: HTMLElement): void;
  } = {},
) {
  element.dataset.slot = name;
  element.hidden = true;
  const display = createSlotListRenderer(element, tag, mount, !!arrangeWithSiblings);
  let owner: Owner | undefined;
  let unsubscribe: (() => void) | undefined;
  const render = createSlotRefresh(() => {
    if (owner === undefined) {
      display(undefined);
      element.hidden = true;
      return;
    }
    const entries = slots.contributionsFor(name);
    const items = fallbackPlugin && entries.length > 1 ? entries.filter(item => item.pluginId !== fallbackPlugin ||
      !entries.some(peer => peer.pluginId !== fallbackPlugin && peer.id === item.id && peer.order === item.order)) : entries;
    display(owner, items, focusOnRemoval);
    if (arrangeWithSiblings) {
      element.hidden = false;
      arrangeWithSiblings(items);
    } else if (!items.length) element.hidden = true;
  });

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
