import type { SlotAuthorityHandle } from "../../kernel/slots.ts";
import type { FenceBlock } from "../../primitives/syntax-highlight.ts";

export function mountFences(body: HTMLElement, owner: SlotAuthorityHandle, current?: HTMLElement) {
  let releases: Map<HTMLElement, () => void> | undefined;
  let active: ((open: boolean) => void) | undefined;

  function add(block: FenceBlock, open: boolean) {
    const bar = block.firstElementChild!;
    const pre = block.lastElementChild!;
    const source = block.source;
    const lang = (block.codeInfo || "text").split(/\s/, 1)[0]!.toLowerCase();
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
    (releases ??= new Map()).set(block, release);
    if (open) active = next => {
      open = next;
      if (!listeners?.size) return;
      try {
        for (const listener of listeners) listener();
      } catch {
        active = undefined;
        releases?.delete(block);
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
    releases?.forEach(release => release());
    releases = undefined;
  }

  function mount() {
    if (releases) for (const [block, release] of releases) {
      if (block.parentNode === body) continue;
      releases.delete(block);
      release();
    }
    for (const block of body.querySelectorAll<FenceBlock>(":scope > .rsi-md-codeblock")) {
      if (!releases?.has(block)) add(block, block === current);
    }
    current = undefined;
  }
  mount();
  return {body, update, reset, add, mount};
}
