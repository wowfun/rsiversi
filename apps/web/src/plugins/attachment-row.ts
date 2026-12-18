import type { SlotAuthorityHandle } from "../kernel/slots.ts";
import type { PublishedFileRef } from "../kernel/streaming-upload.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import { icon } from "../primitives/icon.ts";
import { t } from "../kernel/i18n.ts";

export function createAttachmentRow(controller: WorkbenchController, promptInput: HTMLTextAreaElement,
    owner: SlotAuthorityHandle | undefined, attachmentThumbnail: (file: PublishedFileRef, className: string) => HTMLButtonElement | undefined,
    attachFiles: (files: Iterable<File>) => void) {
  const doc = promptInput.ownerDocument;
  const element = doc.createElement("div");
  element.className = "rsi-input-attachments";
  const attachmentStrip = doc.createElement("div");
  attachmentStrip.className = "rsi-attachments";
  const uploadStatus = doc.createElement("small");
  uploadStatus.className = "rsi-upload-status";
  uploadStatus.setAttribute("role", "status");
  let listedFiles: PublishedFileRef[] = [];

  function renderNative() {
    const {files, uploading} = controller.store.getSnapshot().draft.media.getSnapshot();
    const status = uploading ? t("composer.uploading") : "";
    if (uploadStatus.textContent !== status) uploadStatus.textContent = status;
    if (files === listedFiles) return;
    let start = 0;
    while (start < files.length && files[start] === listedFiles[start]) start++;
    let oldEnd = listedFiles.length;
    let newEnd = files.length;
    while (oldEnd > start && newEnd > start && listedFiles[oldEnd - 1] === files[newEnd - 1]) {
      oldEnd--;
      newEnd--;
    }
    for (let i = oldEnd; i > start; i--) attachmentStrip.children[i - 1]!.remove();
    const next = attachmentStrip.children.item(start);
    for (let i = start; i < newEnd; i++) {
      const att = files[i]!;
      const chip = doc.createElement("span");
      chip.className = "rsi-chip";
      chip.dataset.fileId = att.id;
      const thumb = attachmentThumbnail(att, "rsi-attachment-thumb");
      const size = att.bytes < 1024 ? `${att.bytes} B` : `${Math.ceil(att.bytes / 1024)} KiB`;
      const label = `${att.name} (${size})`;
      if (thumb) {
        thumb.title = label;
        chip.append(thumb);
      } else {
        const text = doc.createElement("span");
        text.title = att.name;
        text.textContent = label;
        chip.append(text);
      }
      const rmBtn = doc.createElement("button");
      rmBtn.type = "button";
      rmBtn.className = "rsi-chip-remove";
      rmBtn.append(icon(doc, "close"));
      rmBtn.setAttribute("aria-label", t("composer.removeAttachment", { name: att.name }));
      rmBtn.addEventListener("click", () => {
        if (!chip.parentNode) return;
        if (doc.activeElement === rmBtn) {
          const neighbor = chip.nextElementSibling ?? chip.previousElementSibling;
          (neighbor?.querySelector<HTMLButtonElement>(".rsi-chip-remove") ?? promptInput).focus();
        }
        controller.removePendingAttachment(att);
      });
      chip.append(rmBtn);
      attachmentStrip.insertBefore(chip, next);
    }
    if (files.length > listedFiles.length && !attachmentStrip.contains(doc.activeElement)) {
      attachmentStrip.scrollLeft = attachmentStrip.scrollWidth;
    }
    listedFiles = files;
  }

  function localize() {
    if (!attachmentStrip.parentNode) return;
    for (const [index, file] of listedFiles.entries()) {
      const chipEl = attachmentStrip.children[index];
      chipEl?.querySelector("button.rsi-chip-remove")?.setAttribute(
        "aria-label",
        t("composer.removeAttachment", { name: file.name }),
      );
      chipEl?.querySelector("button.rsi-attachment-thumb")?.setAttribute(
        "aria-label",
        `${t("lightbox.open")}: ${file.name}`,
      );
    }
    if (uploadStatus.textContent) uploadStatus.textContent = t("composer.uploading");
  }

  function mountFallback(host: HTMLElement) {
    host.replaceChildren(attachmentStrip, uploadStatus);
    renderNative();
    return () => {
      if (!listedFiles.length) return;
      listedFiles = [];
      attachmentStrip.replaceChildren();
    };
  }

  const outlet = owner?.mountOutlet(element, {
    mountFallback, focusOnRemoval:() => promptInput.focus(),
    props(valid) {
      const {files, uploading} = controller.store.getSnapshot().draft.media.getSnapshot();
      return {
        attachments:files, uploading,
        onAddFiles(files: File[]) { if (valid()) attachFiles(files); },
        onRemoveAttachment(index: number) {
          if (valid() && files[index]) controller.removePendingAttachment(files[index]);
        },
      };
    },
  });
  if (!outlet) mountFallback(element);

  function update(sessionChanged = false) {
    // The registry already refreshes a mounted outlet on Session changes.
    if (sessionChanged && outlet) return;
    if (attachmentStrip.parentNode) renderNative();
    else {
      if (element.contains(doc.activeElement)) promptInput.focus();
      outlet?.update();
    }
  }
  return {element, strip:attachmentStrip, localize, update};
}
