import type { SlotAuthorityHandle } from "../kernel/slots.ts";

// Only the first working presentation is mounted. The owner starts its
// built-in reader when all alternatives have yielded.
export function mountPresentations(
  parent: HTMLElement,
  owners: (SlotAuthorityHandle | undefined)[],
  props: (valid: () => boolean) => Record<string, unknown>,
  changed: () => void,
  focusOnRemoval: () => void,
  entryKey?: string,
) {
  let covered = false;
  let mounted = false;

  function select(next: boolean) {
    if (next === covered) return;
    covered = next;
    if (mounted) changed();
  }

  function mount(container: HTMLElement, index: number): (() => void) | undefined {
    if (index === owners.length) {
      select(false);
      return;
    }
    const owner = owners[index];
    if (!owner) return mount(container, index + 1);
    const host = container.ownerDocument.createElement("div");
    container.append(host);
    const outlet = owner.mountOutlet(host, {
      entryKey, focusOnRemoval,
      props:valid => Object.assign(props(valid), {
        unavailable() {
          // A renderer can decline during its initial synchronous mount.
          queueMicrotask(() => { if (valid()) outlet.rejectCurrent(); });
        },
      }),
      mountFallback:child => mount(child, index + 1),
      onSelection(choice) { if (choice) select(true); },
    });
    return () => {
      outlet.dispose();
      host.remove();
    };
  }

  const release = mount(parent, 0);
  mounted = true;
  return {
    get covered() { return covered; },
    dispose() { release?.(); },
  };
}
