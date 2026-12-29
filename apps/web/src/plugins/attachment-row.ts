import { imageThumbnail } from "../features/conversation/image-lightbox.ts";
import type { SlotAuthorityHandle } from "../kernel/slots.ts";
import type { PublishedFileRef } from "../kernel/streaming-upload.ts";
import { isPublished, type DraftFile, type WorkbenchController, type SessionViewController } from "../models/session-store.ts";
import { icon } from "../primitives/icon.ts";
import { t } from "../kernel/i18n.ts";

export function attachmentThumbnail(doc: Document, url: string | undefined, name: string) {
  const button = imageThumbnail(doc, url, name, "rsi-attachment-thumb");
  button.dataset.action = "open-lightbox";
  return button;
}

function panAttachments(this: HTMLElement, event: WheelEvent) {
  if (!event.deltaY || event.deltaX || event.ctrlKey) return;
  const scale = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? 16
    : event.deltaMode === WheelEvent.DOM_DELTA_PAGE ? this.clientWidth : 1;
  const previous = this.scrollLeft;
  this.scrollLeft = previous + Math.sign(event.deltaY) * Math.min(60, Math.abs(event.deltaY) * scale);
  if (this.scrollLeft !== previous) event.preventDefault();
}

function revealFileCard(control: Element) {
  control.closest(".rsi-file-card")?.scrollIntoView({block:"nearest",inline:"nearest"});
}

export function createAttachmentRow(controller: WorkbenchController | SessionViewController, promptInput: HTMLElement,
    owner?: SlotAuthorityHandle) {
  const doc = promptInput.ownerDocument;
  const element = doc.createElement("div");
  element.className = "rsi-input-attachments";
  const extension = doc.createElement("div");
  const strip = doc.createElement("div");
  strip.className = "rsi-attachments";
  strip.addEventListener("wheel", panAttachments, {passive:false});
  strip.addEventListener("focusin", event => {
    const control = event.target as Element;
    if (control.matches(":focus-visible")) revealFileCard(control);
  });
  const status = doc.createElement("small");
  status.className = "rsi-upload-status";
  status.setAttribute("role", "status");
  element.append(extension, strip, status);
  let listed: DraftFile[] = [];
  let custom = false;

  function formatSize(bytes: number): string {
    return bytes < 1024 ? `${bytes} B` : `${Math.ceil(bytes / 1024)} KiB`;
  }

  let deferred: IntersectionObserver | undefined;
  function fileFor(card: Element) {
    return card.parentElement === strip ? listed[Array.prototype.indexOf.call(strip.children, card)] : undefined;
  }

  function refreshImage(card: Element, failed?: HTMLImageElement) {
    deferred?.unobserve(card);
    const file = fileFor(card);
    if (!file) return;
    const image = failed ?? card.querySelector("img");
    if (!image) return;
    if (failed) controller.discardFailedPreview(failed.src);
    // A deferred copy can lose its shared preview before it comes into view.
    const url = controller.draftImageUrl(file, failed ? "defer" : "visible");
    if (url === null) {
      const active = doc.activeElement;
      const end = atEnd(active);
      keepPosition(active, end, replaceThumbnail(card, file, active));
    } else if (url && image.src !== url) image.src = url;
    return url;
  }

  function openThumbnail(this: HTMLButtonElement, event: MouseEvent) {
    if (!refreshImage(this.parentElement!)) event.stopPropagation();
  }

  function removeCard(this: HTMLButtonElement) {
    const file = fileFor(this.parentElement!);
    if (file) controller.removePendingAttachment(file);
  }

  function markPublished(card: HTMLElement, file: PublishedFileRef) {
    card.classList.add("rsi-chip");
    card.dataset.fileId = file.id;
  }

  function upgradePendingCard(card: HTMLElement, file: PublishedFileRef, renamed: boolean) {
    const image = card.querySelector("img");
    const url = controller.draftImageUrl(file, image && !image.src ? "defer" : "if-room");
    if (image && url !== null) {
      if (url && image.src !== url) image.src = url;
      if (renamed) {
        image.parentElement!.title = `${file.name} (${formatSize(file.bytes)})`;
        image.alt = file.name;
        labelCard(card, file.name);
      }
    } else if (image || url || renamed) return false;
    card.querySelector("progress")!.remove();
    markPublished(card, file);
    return true;
  }

  function showFileLabel(card: Element, file: DraftFile, progress?: HTMLProgressElement | null) {
    const text = doc.createElement("span");
    const name = doc.createElement("bdi");
    name.textContent = name.title = file.name;
    const info = doc.createElement("small");
    info.textContent = `(${formatSize(file.bytes)})`;
    text.append(name, " ", info);
    if (progress) text.append(progress);
    card.prepend(icon(doc, "file"), text);
    return info;
  }

  function replaceThumbnail(card: Element, file: DraftFile, active: Element | null) {
    const thumb = card.firstElementChild!;
    thumb.remove();
    card.classList.remove("rsi-thumb-card");
    showFileLabel(card, file, card.querySelector("progress"));
    return thumb === active ? card.querySelector<HTMLButtonElement>(".rsi-chip-remove") : null;
  }

  function atEnd(active: Element | null) {
    return strip.childElementCount > 1 && !strip.contains(active) &&
      strip.scrollLeft >= strip.scrollWidth - strip.clientWidth - 1;
  }

  function keepPosition(active: Element | null, end: boolean, fallback?: HTMLButtonElement | null) {
    if (fallback) fallback.focus();
    else if (end) strip.scrollLeft = strip.scrollWidth;
    else if (active && strip.contains(active)) revealFileCard(active);
  }

  strip.addEventListener("error", event => {
    const image = event.target as HTMLImageElement;
    const card = image.closest(".rsi-thumb-card");
    if (card) refreshImage(card, image);
  }, true);

  function releasePreviews() {
    deferred?.disconnect();
    const active = doc.activeElement;
    let end: boolean | undefined;
    let fallback: HTMLButtonElement | null = null;
    for (const [index, file] of listed.entries()) {
      const card = strip.children[index] as HTMLElement;
      if (!card.classList.contains("rsi-thumb-card")) continue;
      end ??= atEnd(active);
      fallback = replaceThumbnail(card, file, active) ?? fallback;
    }
    if (end !== undefined) keepPosition(active, end, fallback);
  }

  function fileCard(file: DraftFile, batch: boolean) {
    const card = doc.createElement("div");
    card.className = "rsi-file-card";
    const published = isPublished(file);
    const progress = !published && file.abort ? doc.createElement("progress") : undefined;
    if (published) {
      markPublished(card, file);
    } else if (progress) {
      progress.max = file.bytes || 1;
      if (file.loaded !== undefined) progress.value = file.loaded;
      file.report = bytes => { progress.value = bytes; };
      progress.setAttribute("aria-label", t("composer.progress", {name:file.name}));
    }
    const url = controller.draftImageUrl(file, batch ? "defer" : "if-room");
    if (url !== null) {
      const thumb = attachmentThumbnail(doc, url, file.name);
      card.classList.add("rsi-thumb-card");
      if (!url) {
        deferred ??= new IntersectionObserver(entries => {
          for (const entry of entries) if (entry.isIntersecting) refreshImage(entry.target);
        }, {root:strip});
        deferred.observe(card);
      }
      thumb.addEventListener("click", openThumbnail);
      thumb.title = `${file.name} (${formatSize(file.bytes)})`;
      card.append(thumb);
      if (progress) card.append(progress);
    } else {
      const info = showFileLabel(card, file, progress);
      if (!published && !progress) {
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
        }
      }
    }
    const remove = doc.createElement("button");
    remove.type = "button";
    remove.className = "rsi-chip-remove";
    remove.append(icon(doc, "close"));
    remove.setAttribute("aria-label", t("composer.removeAttachment", { name: file.name }));
    remove.addEventListener("click", removeCard);
    card.append(remove);
    return card;
  }

  function renderNative() {
    const media = controller.store.getSnapshot().draft.media.getSnapshot();
    const files = custom ? media.files.filter(file => !isPublished(file) && file.error) : media.files;
    const label = media.uploading && !custom ? t("composer.uploading") : "";
    if (status.textContent !== label) status.textContent = label;
    if (files === listed) return;
    element.classList.toggle("has-files", !custom && files.length > 0);
    let start = 0;
    while (start < files.length && files[start] === listed[start]) start++;
    let oldEnd = listed.length;
    let newEnd = files.length;
    while (oldEnd > start && newEnd > start && listed[oldEnd - 1] === files[newEnd - 1]) {
      oldEnd--;
      newEnd--;
    }
    const replacing = oldEnd - start === 1 && newEnd - start === 1;
    if (replacing) {
      const prev = listed[start]!;
      const file = files[start]!;
      if (!isPublished(prev) && prev.abort && isPublished(file) && prev.bytes === file.bytes &&
          upgradePendingCard(strip.children[start] as HTMLElement, file, prev.name !== file.name)) {
        prev.report = undefined;
        listed = files;
        return;
      }
    }
    const active = doc.activeElement;
    const appended = files.length > 1 && files.length > listed.length;
    const end = appended ? !strip.contains(active)
      : replacing && strip.children[start]!.classList.contains("rsi-thumb-card") && atEnd(active);
    let focusIndex = -1;
    for (let i = oldEnd - 1; i >= start; i--) {
      const file = listed[i]!;
      if (!isPublished(file)) file.report = undefined;
      const card = strip.children[i]!;
      if (card.contains(active)) focusIndex = i;
      deferred?.unobserve(card);
      card.remove();
    }
    const next = strip.children.item(start);
    for (let i = start; i < newEnd; i++) {
      strip.insertBefore(fileCard(files[i]!, newEnd - start > 1), next);
    }
    if (focusIndex !== -1) {
      const neighbor = strip.children[focusIndex] ?? strip.lastElementChild;
      (neighbor?.querySelector<HTMLButtonElement>(".rsi-chip-remove") ?? promptInput).focus();
    } else {
      keepPosition(active, end);
    }
    listed = files;
  }

  function labelCard(card: Element, name: string) {
    card.querySelector(".rsi-chip-remove")!.setAttribute("aria-label", t("composer.removeAttachment", {name}));
    card.querySelector(".rsi-attachment-thumb")?.setAttribute("aria-label", `${t("lightbox.open")}: ${name}`);
    card.querySelector("progress")?.setAttribute("aria-label", t("composer.progress", {name}));
    const retry = card.querySelector<HTMLButtonElement>(".rsi-upload-retry");
    if (retry) retry.setAttribute("aria-label", retry.title = t("composer.uploadRetry", {name}));
  }

  function localize() {
    for (const [index, file] of listed.entries()) labelCard(strip.children[index]!, file.name);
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
        onAddFiles(files: File[]) { if (valid()) controller.attachFiles(files); },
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
  function dispose() {
    deferred?.disconnect();
    for (const file of listed) if (!isPublished(file)) file.report = undefined;
    listed = [];
  }
  return {element, localize, update, releasePreviews, dispose};
}

export function installFilePaste(input: HTMLElement, controller: WorkbenchController, available: () => boolean,
    target: WorkbenchController | SessionViewController = controller) {
  input.addEventListener("paste", event => {
    if (!available()) return;
    const data = event.clipboardData;
    const files = data?.files;
    if (files?.length) {
      event.preventDefault();
      target.attachFiles(files);
      return;
    }
    const bridge = controller.desktopBridge;
    if (!bridge || data?.getData("text/plain")) return;
    event.preventDefault();
    const {draft} = target.store.getSnapshot();
    void bridge.readClipboardImage().then(image => {
      if (!image || draft !== target.store.getSnapshot().draft || !available()) return;
      void target.attachFile(new File([image.bytes], "clipboard.png", {type:image.mediaType}));
    }).catch(() => {});
  });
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
