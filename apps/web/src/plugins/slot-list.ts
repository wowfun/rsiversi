import type { RegisteredSlotContribution, SlotName, SlotRegistry } from "../kernel/slots.ts";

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
  const mounted = new Map<RegisteredSlotContribution, {host: HTMLElement; dispose(): void}>();
  let owner: Owner | undefined;
  let displayed: Owner | undefined;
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
        const entries = current === undefined ? [] : slots.contributionsFor(name);
        const items = fallbackPlugin ? entries.filter(item => item.pluginId !== fallbackPlugin ||
          !entries.some(peer => peer.pluginId !== fallbackPlugin && peer.id === item.id && peer.order === item.order)) : entries;
        const retained = displayed === current && mounted.size ? new Set(items) : undefined;
        displayed = current;
        for (const [item, previous] of mounted) {
          if (retained?.has(item)) continue;
          mounted.delete(item);
          const recover = current !== undefined && focusOnRemoval &&
            previous.host.contains(element.ownerDocument.activeElement);
          previous.dispose();
          previous.host.remove();
          if (recover) focusOnRemoval(element);
        }
        element.hidden = items.length === 0;
        if (current === undefined) continue;
        let cursor = element.firstChild;
        for (const item of items) {
          const previous = mounted.get(item);
          if (previous) {
            cursor = previous.host.nextSibling;
            continue;
          }
          const host = element.ownerDocument.createElement(tag);
          element.insertBefore(host, cursor);
          mounted.set(item, {host, dispose: mount(item, host, current)});
        }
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
