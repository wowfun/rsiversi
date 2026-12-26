import type { SlotAuthorityHandle } from "../kernel/slots.ts";
import type { PublishedFileRef } from "../kernel/streaming-upload.ts";
import { isPublished, type DraftFile, type WorkbenchController } from "../models/session-store.ts";
import { icon } from "../primitives/icon.ts";
import { t } from "../kernel/i18n.ts";

export function createAttachmentRow(controller: WorkbenchController, promptInput: HTMLTextAreaElement,
    owner: SlotAuthorityHandle | undefined, attachmentThumbnail: (file: PublishedFileRef, className: string) => HTMLButtonElement | undefined,
    attachFiles: (files: Iterable<File>) => void) {
  const doc = promptInput.ownerDocument;
  const element = doc.createElement("div");
  element.className = "rsi-input-attachments";
  const extension = doc.createElement("div");
  const strip = doc.createElement("div");
  strip.className = "rsi-attachments";
  const status = doc.createElement("small");
  status.className = "rsi-upload-status";
  status.setAttribute("role", "status");
  element.append(extension, strip, status);
  let listed: DraftFile[] = [];
  let custom = false;
  let pendingRenderTimer: ReturnType<typeof setTimeout> | 0 = 0;
  const cardFiles = new WeakMap<HTMLElement, DraftFile>();
  const cardPendingEls = new WeakMap<HTMLElement, { progress?: HTMLProgressElement; retry?: HTMLButtonElement }>();

  function formatSize(bytes: number): string {
    return bytes < 1024 ? `${bytes} B` : `${Math.ceil(bytes / 1024)} KiB`;
  }

  function upgradePendingCard(card: HTMLElement, prev: DraftFile, file: PublishedFileRef): void {
    if (!isPublished(prev)) prev.report = undefined;
    cardFiles.set(card, file);
    const pendingEls = cardPendingEls.get(card);
    cardPendingEls.delete(card);
    const remove = card.lastElementChild as HTMLButtonElement;
    if (prev.name !== file.name) {
      remove.setAttribute("aria-label", t("composer.removeAttachment", { name: file.name }));
    }
    const thumb = attachmentThumbnail(file, "rsi-attachment-thumb");
    if (thumb) {
      thumb.title = `${file.name} (${formatSize(file.bytes)})`;
      while (card.firstChild && card.firstChild !== remove) card.firstChild.remove();
      card.insertBefore(thumb, remove);
      card.classList.add("rsi-thumb-card");
    } else {
      pendingEls?.progress?.remove();
      pendingEls?.retry?.remove();
      delete card.dataset.failed;
      card.removeAttribute("title");
    }
    card.classList.add("rsi-chip");
    card.dataset.fileId = file.id;
  }

  function fileCard(file: DraftFile) {
    const card = doc.createElement("div");
    cardFiles.set(card, file);
    card.className = "rsi-file-card";
    if (isPublished(file)) {
      card.classList.add("rsi-chip");
      card.dataset.fileId = file.id;
    }
    const thumb = isPublished(file) && attachmentThumbnail(file, "rsi-attachment-thumb");
    const size = formatSize(file.bytes);
    if (thumb) {
      card.classList.add("rsi-thumb-card");
      thumb.title = `${file.name} (${size})`;
      card.append(thumb);
    } else {
      const text = doc.createElement("span");
      const name = doc.createElement("bdi");
      name.textContent = name.title = file.name;
      const info = doc.createElement("small");
      info.textContent = `(${size})`;
      text.append(name, " ", info);
      card.append(icon(doc, "file"), text);
      if (!isPublished(file)) {
        if (file.abort) {
          const progress = doc.createElement("progress");
          progress.max = file.bytes || 1;
          if (file.loaded !== undefined) progress.value = file.loaded;
          file.report = bytes => { progress.value = bytes; };
          progress.setAttribute("aria-label", t("composer.progress", {name:file.name}));
          text.append(progress);
          cardPendingEls.set(card, { progress });
        } else {
          card.dataset.failed = "";
          info.setAttribute("role", "alert");
          info.textContent = card.title = file.error!;
          const source = file.source;
          if (source) {
            const retry = doc.createElement("button");
            retry.type = "button";
            retry.className = "rsi-upload-retry";
            retry.title = t("composer.uploadRetry", {name:file.name});
            retry.setAttribute("aria-label", retry.title);
            retry.append(icon(doc, "refresh-sm"));
            retry.addEventListener("click", () => void controller.attachFile(source, file));
            card.append(retry);
            cardPendingEls.set(card, { retry });
          }
        }
      }
    }
    const remove = doc.createElement("button");
    remove.type = "button";
    remove.className = "rsi-chip-remove";
    remove.append(icon(doc, "close"));
    remove.setAttribute("aria-label", t("composer.removeAttachment", { name: file.name }));
    remove.addEventListener("click", () => {
      if (!card.parentNode) return;
      const current = cardFiles.get(card) ?? file;
      if (doc.activeElement === remove) {
        const neighbor = card.nextElementSibling ?? card.previousElementSibling;
        (neighbor?.querySelector<HTMLButtonElement>(".rsi-chip-remove") ?? promptInput).focus();
      }
      controller.removePendingAttachment(current);
    });
    card.append(remove);
    return card;
  }

  function renderNative(immediate = false) {
    const media = controller.store.getSnapshot().draft.media.getSnapshot();
    const files = custom ? media.files.filter(file => !isPublished(file) && file.error) : media.files;
    const win = doc.defaultView;
    if (
      !immediate &&
      typeof win?.requestAnimationFrame === "function" &&
      typeof win?.setTimeout === "function" &&
      files.length > listed.length &&
      files.some((f, idx) => idx >= listed.length && !isPublished(f) && Boolean(f.abort) && f.bytes <= 256 * 1024)
    ) {
      if (!pendingRenderTimer) {
        pendingRenderTimer = win.setTimeout(() => {
          pendingRenderTimer = 0;
          if (element.isConnected) renderNative(true);
        }, 48);
      }
      return;
    }
    if (pendingRenderTimer) {
      win?.clearTimeout?.(pendingRenderTimer);
      pendingRenderTimer = 0;
    }
    const label = media.uploading && !custom ? t("composer.uploading") : "";
    if (status.textContent !== label) status.textContent = label;
    if (files === listed) return;
    let start = 0;
    while (start < files.length && files[start] === listed[start]) start++;
    let oldEnd = listed.length;
    let newEnd = files.length;
    while (oldEnd > start && newEnd > start && listed[oldEnd - 1] === files[newEnd - 1]) {
      oldEnd--;
      newEnd--;
    }
    if (
      oldEnd - start === 1 &&
      newEnd - start === 1 &&
      !isPublished(listed[start]!) &&
      !(listed[start] as { error?: string }).error &&
      isPublished(files[start]!)
    ) {
      const existingCard = strip.children[start] as HTMLElement | undefined;
      if (existingCard) {
        upgradePendingCard(existingCard, listed[start]!, files[start] as PublishedFileRef);
        listed = files;
        return;
      }
    }
    let focusIndex = -1;
    for (let i = oldEnd - 1; i >= start; i--) {
      const file = listed[i]!;
      if (!isPublished(file)) file.report = undefined;
      const card = strip.children[i]!;
      if (card.contains(doc.activeElement)) focusIndex = i;
      card.remove();
    }
    const next = strip.children.item(start);
    for (let i = start; i < newEnd; i++) {
      strip.insertBefore(fileCard(files[i]!), next);
    }
    if (focusIndex !== -1) {
      (strip.children[focusIndex]?.querySelector<HTMLButtonElement>(".rsi-chip-remove") ?? promptInput).focus();
    } else if (files.length > 1 && files.length > listed.length && !strip.contains(doc.activeElement)) {
      strip.scrollLeft = strip.scrollWidth;
    }
    listed = files;
  }

  function localize() {
    for (const [index, file] of listed.entries()) {
      const card = strip.children[index]!;
      const name = file.name;
      card.querySelector(".rsi-chip-remove")!.setAttribute("aria-label", t("composer.removeAttachment", {name}));
      card.querySelector(".rsi-attachment-thumb")?.setAttribute("aria-label", `${t("lightbox.open")}: ${name}`);
      card.querySelector("progress")?.setAttribute("aria-label", t("composer.progress", {name}));
      const retry = card.querySelector<HTMLButtonElement>(".rsi-upload-retry");
      if (retry) retry.setAttribute("aria-label", retry.title = t("composer.uploadRetry", {name}));
    }
    if (status.textContent) status.textContent = t("composer.uploading");
  }

  const outlet = owner?.mountOutlet(extension, {
    focusOnRemoval:() => promptInput.focus(),
    onSelection(layer) {
      custom = !!layer;
      renderNative();
    },
    props(valid) {
      const {files, uploading} = controller.store.getSnapshot().draft.media.getSnapshot();
      const attachments = files.filter(isPublished);
      return {
        attachments, uploading,
        onAddFiles(files: File[]) { if (valid()) attachFiles(files); },
        onRemoveAttachment(index: number) {
          if (valid() && attachments[index]) controller.removePendingAttachment(attachments[index]);
        },
      };
    },
  });
  renderNative();

  function update(sessionChanged = false) {
    renderNative();
    if (!custom || sessionChanged) return;
    if (extension.contains(doc.activeElement)) promptInput.focus();
    outlet?.update();
  }
  return {element, strip, localize, update};
}

export function installFileDrop(shell: HTMLElement, available: () => boolean,
    attachFiles: (files: File[]) => void, refuseFolder: () => void) {
  const doc = shell.ownerDocument;
  const listeners = new AbortController();
  const {signal} = listeners;
  let overlay: HTMLElement | undefined;

  function reset() {
    overlay?.remove();
    overlay = undefined;
  }
  function accept(event: DragEvent) {
    const transfer = event.dataTransfer;
    if (!transfer?.types.includes("Files") || event.defaultPrevented) return;
    event.preventDefault();
    if (!available()) {
      reset();
      transfer.dropEffect = "none";
      return;
    }
    transfer.dropEffect = "copy";
    if (event.type === "drop") {
      const files = [];
      let folder = false;
      for (const item of transfer.items) {
        if (item.kind !== "file") continue;
        if (item.webkitGetAsEntry?.()?.isDirectory) folder = true;
        else {
          const file = item.getAsFile();
          if (file) files.push(file);
        }
      }
      if (folder) refuseFolder();
      attachFiles(files);
    } else if (!overlay) {
      overlay = doc.createElement("div");
      overlay.className = "rsi-drop-overlay";
      overlay.setAttribute("role", "status");
      const title = doc.createElement("strong");
      const hint = doc.createElement("small");
      title.textContent = t("composer.dropFiles");
      hint.textContent = t("composer.dropLimit");
      overlay.append(icon(doc, "file-plus"), title, hint);
      shell.append(overlay);
    }
  }
  doc.addEventListener("dragenter", accept, {signal});
  doc.addEventListener("dragover", accept, {signal});
  doc.addEventListener("dragleave", event => { if (!event.relatedTarget) reset(); }, {signal});
  doc.addEventListener("drop", event => { reset(); accept(event); }, {signal});
  doc.addEventListener("dragend", reset, {signal});
  doc.defaultView!.addEventListener("pagehide", reset, {signal});
  return {reset, dispose() { reset(); listeners.abort(); }};
}
