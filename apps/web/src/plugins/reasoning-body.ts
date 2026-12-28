import type { CopyText } from "../features/conversation/copy-button.ts";
import type { MessageRow } from "../features/conversation/message-slots.ts";
import { reasoningPreview } from "../features/conversation/process-folding.ts";
import { t } from "../kernel/i18n.ts";
import type { SlotAuthorityHandle, SlotRegistry } from "../kernel/slots.ts";
import { createSignal, type Signal } from "../kernel/store.ts";
import type { ConversationEntry } from "../models/session-store.ts";
import { icon } from "../primitives/icon.ts";
import { streamMarkdown } from "./markdown.ts";

export function reasoningBlock(
  row: MessageRow, slots: SlotRegistry, handle: SlotAuthorityHandle | undefined, copy: CopyText,
) {
  const doc = row.el.ownerDocument;
  const details = doc.createElement("details");
  details.className = "rsi-reasoning";
  const summary = doc.createElement("summary");

  const leading = doc.createElement("span");
  leading.className = "rsi-process-leading";
  leading.setAttribute("aria-hidden", "true");
  const idleIcon = doc.createElement("span");
  idleIcon.className = "rsi-process-icon-idle";
  idleIcon.append(icon(doc, "think-outline"));
  const hoverIcon = doc.createElement("span");
  hoverIcon.className = "rsi-process-icon-hover";
  hoverIcon.append(icon(doc, "chevron-down"));
  const openIcon = doc.createElement("span");
  openIcon.className = "rsi-process-icon-open";
  openIcon.append(icon(doc, "chevron-up"));
  leading.append(idleIcon, hoverIcon, openIcon);

  const title = doc.createElement("span");
  title.className = "rsi-process-title";
  title.textContent = t("message.reasoning");

  const sep = doc.createElement("span");
  sep.className = "rsi-process-sep";
  sep.setAttribute("aria-hidden", "true");
  sep.hidden = true;

  const preview = doc.createElement("span");
  preview.className = "rsi-reasoning-preview";
  summary.append(leading, title, sep, preview);
  details.append(summary);
  let chat = false;
  let body: ReturnType<typeof expand> | undefined;

  function expand() {
    const host = doc.createElement("div");
    host.className = "rsi-reasoning-body";
    details.append(host);
    if (!chat || !handle) {
      const render = streamMarkdown(host, copy);
      return { update:() => render(row.entry.reasoning!, row.entry.reasoningCursor, !!row.entry.streaming), dispose:() => host.remove() };
    }
    let current: Signal<ConversationEntry> | undefined;
    let rejectFactory: (() => void) | undefined;
    function props(valid: () => boolean, reject?: () => void) {
      rejectFactory = reject;
      const source = current = createSignal(row.entry);
      return {
        get rawText() { return valid() ? source.get().reasoning : undefined; },
        get cursor() { return valid() ? source.get().reasoningCursor : undefined; },
        get text() { return valid() ? source.get().reasoning : undefined; },
        get running() { return valid() && !!source.get().streaming; },
        subscribe:source.subscribe,
        copyCode: (text: string) => valid() ? copy(text) : Promise.resolve(),
      };
    }
    const focusOnRemoval = () => summary.focus({preventScroll:true});
    const outlet = handle.mountOutlet(host, {
      instanceId:handle.name + ":" + row.entry.id, props,
      mountFallback:element => slots.mountFactory("conversation.chat.reasoning.content", element, props, {focusOnRemoval}),
      onSelection:(_, focused) => { if (focused) focusOnRemoval(); },
    });
    return {
      update() {
        try { current?.set(row.entry); }
        catch {
          if (rejectFactory) rejectFactory();
          else outlet.rejectCurrent();
        }
      },
      dispose() {
        outlet.dispose();
        host.remove();
      },
    };
  }

  function release() {
    body?.dispose();
    body = undefined;
  }

  function update() {
    const {reasoning, streaming} = row.entry;
    if (details.open) {
      sep.hidden = true;
      (body ??= expand()).update();
    } else {
      release();
      const line = reasoningPreview(reasoning!, streaming);
      if (line !== preview.textContent) preview.textContent = line;
      sep.hidden = !line;
    }
    details.classList.toggle("is-streaming", Boolean(streaming));
  }
  details.addEventListener("toggle", () => {
    // A corrected snapshot can remove this disclosure before toggle dispatch.
    if (details.isConnected) update();
  });
  return {
    details, update, release,
    setChat(next: boolean) {
      if (chat === next) return;
      chat = next;
      release();
      if (chat && details.open) update();
    },
  };
}
