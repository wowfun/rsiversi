import type { SlotAuthorityHandle } from "../../kernel/slots.ts";
import type { FenceBlock } from "../../primitives/syntax-highlight.ts";
import type { MessageRow } from "./message-slots.ts";

export function mountFences(body: HTMLElement, owner: SlotAuthorityHandle, row: Pick<MessageRow, "stream">) {
  type Layer = ReturnType<typeof attach>;
  let layers: Map<FenceBlock, Layer | null> | undefined;
  let active: Layer | undefined;

  function attach(block: FenceBlock, open: boolean) {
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
          if (!row.stream || !valid()) return () => {};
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
    return {
      release,
      update(next: boolean) {
        open = next;
        if (!listeners?.size) return;
        try {
          for (const listener of listeners) listener();
        } catch {
          // This wrapper chain failed. Keep native code through subsequent appends.
          active = undefined;
          layers?.set(block, null);
          release();
        }
      },
    };
  }

  function finish() {
    const last = active;
    active = undefined;
    last?.update(false);
  }

  function remove(block: FenceBlock, layer: Layer | null) {
    layers!.delete(block);
    if (active === layer) active = undefined;
    layer?.release();
  }

  function render(block: FenceBlock, open: boolean) {
    const layer = layers?.get(block);
    if (active && active !== layer) finish();
    if (layer === null) return;
    // An incomplete language header can still change. A closing line
    // can also consume the last characters of a previously nonempty block.
    if (!block.source.length) {
      if (layer) remove(block, layer);
      return;
    }
    if (layer) {
      active = open ? layer : undefined;
      layer.update(open);
      return;
    }
    const next = attach(block, open);
    (layers ??= new Map()).set(block, next);
    if (open) active = next;
  }

  function reset() {
    active = undefined;
    layers?.forEach(layer => layer?.release());
    layers = undefined;
  }

  function mount() {
    if (layers) for (const [block, layer] of layers) {
      if (!body.contains(block) || !block.source.length) remove(block, layer);
    }
    for (const block of body.querySelectorAll<FenceBlock>(".rsi-md-codeblock:not(:scope [data-slot] *)")) {
      if (!layers?.has(block)) render(block, block === row.stream?.open);
    }
  }
  mount();
  return {body, render, finish, reset, mount};
}
