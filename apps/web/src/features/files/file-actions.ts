/** Accessible file context menu and browser download/copy helpers. */

export interface FileActionItem {
  readonly id: string;
  readonly label: string;
  readonly disabled?: boolean;
  readonly danger?: boolean;
  readonly onSelect: () => void | Promise<void>;
}

export interface FileContextMenuHandle {
  open: (anchor: { x: number; y: number; opener?: HTMLElement | null }, items: readonly FileActionItem[]) => void;
  dispose: () => void;
}

export function createFileContextMenu(doc: Document): FileContextMenuHandle {
  const menu = doc.createElement("div");
  menu.className = "rsi-context-menu";
  menu.setAttribute("role", "menu");
  menu.hidden = true;
  let opener: HTMLElement | null = null;

  const buttons = () =>
    Array.from(menu.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not([disabled])'));

  function close(restoreFocus = false) {
    if (menu.hidden) return;
    menu.hidden = true;
    menu.onclick = null;
    menu.replaceChildren();
    doc.removeEventListener("pointerdown", onOutsidePointer, true);
    doc.removeEventListener("keydown", onKeyDown, true);
    doc.defaultView?.removeEventListener("resize", onResize);
    if (restoreFocus && opener && opener.isConnected) {
      opener.focus();
    }
    opener = null;
  }

  function onOutsidePointer(event: Event) {
    if (event.target instanceof Node && menu.contains(event.target)) return;
    close(false);
  }

  function onResize() {
    close(false);
  }

  function onKeyDown(event: KeyboardEvent) {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      close(true);
      return;
    }
    const items = buttons();
    if (items.length === 0) return;
    const idx = items.indexOf(doc.activeElement as HTMLButtonElement);
    if (event.key === "ArrowDown") {
      event.preventDefault();
      items[(idx + 1 + items.length) % items.length]!.focus();
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      items[(idx - 1 + items.length) % items.length]!.focus();
    } else if (event.key === "Home") {
      event.preventDefault();
      items[0]!.focus();
    } else if (event.key === "End") {
      event.preventDefault();
      items[items.length - 1]!.focus();
    } else if (event.key === "Tab") {
      close(false);
    }
  }

  function open(
    anchor: { x: number; y: number; opener?: HTMLElement | null },
    items: readonly FileActionItem[],
  ) {
    close(false);
    if (items.length === 0) return;
    opener = anchor.opener ?? (doc.activeElement instanceof HTMLElement ? doc.activeElement : null);
    for (const item of items) {
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.className = item.danger ? "rsi-context-menu-item is-danger" : "rsi-context-menu-item";
      btn.setAttribute("role", "menuitem");
      btn.dataset.fileAction = item.id;
      btn.textContent = item.label;
      if (item.disabled) btn.disabled = true;
      menu.append(btn);
    }
    menu.onclick = event => {
      if (!(event.target instanceof HTMLButtonElement)) return;
      const id = event.target.dataset.fileAction;
      const item = items.find(action => action.id === id);
      if (!item || item.disabled) return;
      close(true);
      void item.onSelect();
    };
    if (!menu.isConnected) doc.body.append(menu);
    menu.hidden = false;

    const vw = doc.defaultView?.innerWidth ?? 1440;
    const vh = doc.defaultView?.innerHeight ?? 900;
    const rect = menu.getBoundingClientRect();
    const width = rect.width || 196;
    const height = rect.height || items.length * 32 + 12;
    const left = Math.max(8, Math.min(anchor.x, vw - width - 8));
    const top = Math.max(8, Math.min(anchor.y, vh - height - 8));
    menu.style.left = `${Math.round(left)}px`;
    menu.style.top = `${Math.round(top)}px`;

    doc.addEventListener("pointerdown", onOutsidePointer, true);
    doc.addEventListener("keydown", onKeyDown, true);
    doc.defaultView?.addEventListener("resize", onResize);

    buttons()[0]?.focus();
  }

  return {
    open,
    dispose() {
      close(false);
      menu.remove();
    },
  };
}

/** Both Session export and Files open the picker on the activating gesture. */
export function saveFilePicker(doc: Document) {
  const win = doc.defaultView as (Window & {
    showSaveFilePicker?: (options: Record<string, unknown>) => Promise<FileSystemFileHandle>;
  }) | null;
  const picker = win?.showSaveFilePicker;
  if (typeof picker !== "function") return;
  return (options: Record<string, unknown>) => picker.call(win, options).catch((error: unknown) => {
    if (error instanceof DOMException && error.name === "AbortError") return null;
    throw error;
  });
}

export function fileBlob(bytes: Uint8Array<ArrayBuffer>, mime: string): Blob {
  return new Blob([bytes], {type: mime || "application/octet-stream"});
}

export async function saveFile(
  handle: FileSystemFileHandle,
  bytes: Uint8Array<ArrayBuffer>,
): Promise<void> {
  const writable = await handle.createWritable();
  try {
    await writable.write(bytes);
    await writable.close();
  } catch (error) {
    await writable.abort(error).catch(() => {});
    throw error;
  }
}

async function clipboardPng(blob: Blob, signal: AbortSignal): Promise<Blob> {
  signal.throwIfAborted();
  if (blob.type === "image/png") return blob;
  if (blob.type === "image/svg+xml") throw new Error("Raster image required");
  const bitmap = await createImageBitmap(blob);
  try {
    signal.throwIfAborted();
    const canvas = document.createElement("canvas");
    canvas.width = bitmap.width;
    canvas.height = bitmap.height;
    const context = canvas.getContext("2d");
    if (!context) throw new Error("Image conversion unavailable");
    context.drawImage(bitmap, 0, 0);
    return await new Promise<Blob>((resolve, reject) => canvas.toBlob(value => {
      if (value) resolve(value);
      else reject(new Error("Image conversion failed"));
    }, "image/png"));
  } finally {
    bitmap.close();
  }
}

export async function copyImage(blob: Promise<Blob>, signal: AbortSignal): Promise<void> {
  const png = blob.then(source => clipboardPng(source, signal));
  return navigator.clipboard.write([new ClipboardItem({"image/png": png})]);
}
