import type { SlotAuthorityHandle } from "../../kernel/slots.ts";

export function mountFences(body: HTMLElement, owner: SlotAuthorityHandle, current?: HTMLElement) {
  const releases: (() => void)[] = [];
  let active: ((open: boolean) => void) | undefined;

  function add(block: HTMLElement, open: boolean) {
    const bar = block.firstElementChild!;
    const pre = block.lastElementChild!;
    const source = pre.firstElementChild!.firstChild as Text;
    const lang = bar.firstElementChild!.textContent!.split(/\s/, 1)[0]!.toLowerCase();
    const host = body.ownerDocument.createElement("div");
    host.dataset.slot = owner.name;
    pre.before(host);
    let listeners: Set<() => void> | undefined;
    const outlet = owner.mountOutlet(host, {
      entryKey:lang, children:pre,
      props:valid => ({
        lang,
        get code() { return valid() ? source.data : ""; },
        get streaming() { return open && valid(); },
        subscribe(listener: () => void) {
          if (!open || !valid()) return () => {};
          (listeners ??= new Set()).add(listener);
          return () => listeners!.delete(listener);
        },
      }),
    });
    const release = () => {
      const focused = host.contains(body.ownerDocument.activeElement);
      outlet.dispose();
      listeners?.clear();
      host.replaceWith(pre);
      if (focused) bar.querySelector("button")?.focus({preventScroll:true});
    };
    releases.push(release);
    if (open) active = next => {
      open = next;
      if (!listeners?.size) return;
      try {
        for (const listener of listeners) listener();
      } catch {
        active = undefined;
        // Only the last fence can still receive source updates.
        releases.pop();
        release();
      }
    };
  }

  function update(open: boolean) {
    active?.(open);
    if (!open) active = undefined;
  }

  function reset() {
    active = undefined;
    for (const release of releases) release();
    releases.length = 0;
  }

  function mount() {
    if (releases.length) return;
    for (const block of body.querySelectorAll<HTMLElement>(":scope > .rsi-md-codeblock")) {
      add(block, block === current);
    }
  }
  mount();
  return {body, update, reset, add, mount};
}
