import type { WorkbenchController } from "../../models/session-store.ts";
import { attachmentThumbnail } from "../../plugins/attachment-row.ts";
import { t } from "../../kernel/i18n.ts";
import type { QueueSlot } from "../../models/input-queue.ts";
import type { createUserText } from "../secret-mask/user-message.ts";

/** Leave the running status in place across claims and step boundaries. */
export function inboxRows(anchor: HTMLElement, side:"before" | "after", text:ReturnType<typeof createUserText>, controller:WorkbenchController) {
  let group: HTMLElement | undefined;
  let current: readonly QueueSlot[] | undefined;
  return (items?: readonly QueueSlot[], localize = false) => {
    if (!localize && items === current) return;
    current = items;
    if (group) {
      text.conceal(group);
      group.remove();
      group = undefined;
    }
    if (!items?.length) return;
    const doc = anchor.ownerDocument;
    const label = t(side === "before" ? "queue.admitting" : "queue.steering");
    group = doc.createElement("div");
    group.className = "rsi-inbox-rows";
    group.setAttribute("role","group");
    group.setAttribute("aria-label",label);
    for (const item of items) {
      const row = doc.createElement("div");
      row.className = "rsi-entry rsi-entry-user";
      row.dataset.pendingInput = item.message_id;
      if (item.media) {
        const gallery = doc.createElement("div");
        gallery.className = "rsi-message-images";
        for (const file of item.media.files) {
          const url = controller.getAttachmentPreviewUrl(file.id);
          if (url) gallery.append(attachmentThumbnail(doc, url, file.name));
        }
        if (gallery.childElementCount) row.append(gallery);
      }
      const body = doc.createElement("div");
      body.className = "rsi-entry-body";
      text.render(body, item.preview || label);
      row.append(body);
      group.append(row);
    }
    anchor[side](group);
  };
}
