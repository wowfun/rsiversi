import type { SlotOutletOptions } from "../kernel/slots.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";

type SingleRootSlot = "sidebar.toggle.badge" | "sidebar.brand.name" | "sidebar.brand.mark" | "sidebar.settings"
  | "conversation.hero.brand.mark" | "shell.leading" | "shell.bottom" | "settings.header" | "settings.close";

export function singleRootSlot(
  handles: InstalledWorkbenchComposition["handles"],
  name: SingleRootSlot,
  element: HTMLElement,
  fallback?: Node,
  props?: SlotOutletOptions["props"],
  focusOnRemoval?: () => void,
) {
  const owner = handles[name];
  if (owner) return owner.mountOutlet(element, { instanceId: name, visible: false, fallback, props, focusOnRemoval });

  // A different owner controls this slot. Keep the built-in content local.
  element.dataset.slot = name;
  if (fallback) element.append(fallback);
  return {
    element,
    show(visible: boolean) { element.hidden = !visible || !fallback; },
    dispose() { element.replaceChildren(); },
  };
}
