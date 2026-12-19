import type { SlotAuthorityHandle, SlotOutletController, SlotRegistry } from "../../kernel/slots.ts";
import type { SlotName } from "../../kernel/slot-catalog.ts";
import type { ConversationEntry } from "../../models/session-store.ts";

export interface MessageRow {
  el: HTMLElement;
  entry: ConversationEntry;
  turnNumber?: number;
  actions?: HTMLElement;
  extra?: SlotOutletController;
  before?: SlotOutletController;
}

function focusCopy(row: MessageRow) {
  row.actions?.querySelector<HTMLButtonElement>(".rsi-copy-message")?.focus({preventScroll:true});
}

function remove(row: MessageRow, key: "extra" | "before") {
  const mounted = row[key];
  if (!mounted) return;
  row[key] = undefined;
  const host = mounted.element;
  const focused = host.contains(host.ownerDocument.activeElement);
  mounted.dispose();
  host.remove();
  if (focused) focusCopy(row);
}

export function releaseMessage(row: MessageRow) {
  remove(row, "extra");
  remove(row, "before");
}

export function createMessageSlots(
  registry: SlotRegistry,
  handles: Readonly<Partial<Record<SlotName, SlotAuthorityHandle>>>,
  rows: ReadonlyMap<string, MessageRow>,
  finalReply: (entry: ConversationEntry, turnNumber: number) => boolean,
) {
  let visible = false;
  const stops: (() => void)[] = [];
  const watch = (name: SlotName) => {
    const handle = handles[name];
    let present = !!registry.contributionsFor(name).length;
    stops.push(registry.subscribe(name, () => {
      const next = !!registry.contributionsFor(name).length;
      if (present === next) return;
      present = next;
      enabled = hasRenderers();
      if (visible) refresh();
    }));
    return () => present ? handle : undefined;
  };
  const user = watch("conversation.chat.user-actions");
  const assistant = watch("conversation.chat.assistant-actions");
  const decoration = watch("conversation.chat.user.before");
  const hasRenderers = () => !!(user() || assistant() || decoration());
  let enabled = hasRenderers();

  function update(row: MessageRow) {
    const {entry, actions, el} = row;
    if (!actions || !entry.factSeq || entry.imported || entry.streaming || !row.turnNumber) {
      releaseMessage(row);
      return;
    }
    const author = entry.role === "user";
    let extra = author ? user() : assistant();
    if (extra && !author && !finalReply(entry, row.turnNumber)) extra = undefined;
    const before = author && decoration();
    if (!extra || row.extra?.element.parentNode !== actions) {
      remove(row, "extra");
      if (extra) {
        const host = el.ownerDocument.createElement("div");
        host.dataset.slot = extra.name;
        actions.append(host);
        row.extra = extra.mountOutlet(host, {
          instanceId:extra.name + ":" + entry.id,
          props:{messageId:entry.id}, focusOnRemoval:() => focusCopy(row),
        });
      }
    }
    if (!before || row.before?.element.parentNode !== el) {
      remove(row, "before");
      if (before) {
        const host = el.ownerDocument.createElement("div");
        host.dataset.slot = before.name;
        el.prepend(host);
        row.before = before.mountOutlet(host, {
          instanceId:before.name + ":" + entry.id, props:{kind:"user", source:"human"},
          onSelection:(_, hadFocus) => { if (hadFocus) focusCopy(row); },
        });
      }
    }
  }
  function refresh() {
    for (const row of rows.values()) {
      if (!row.el.parentNode) continue;
      if (visible) update(row);
      else releaseMessage(row);
    }
  }
  return {
    show(next: boolean) {
      if (visible === next) return;
      visible = next;
      if (enabled) refresh();
    },
    render(row: MessageRow) {
      if (enabled && visible) update(row);
    },
    dispose() {
      for (const stop of stops) stop();
    },
  };
}
