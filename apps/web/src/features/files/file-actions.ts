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
  close: (restoreFocus?: boolean) => void;
  isOpen: () => boolean;
  dispose: () => void;
}

export function createFileContextMenu(doc: Document): FileContextMenuHandle {
  const menu = doc.createElement("div");
  menu.className = "rsi-context-menu";
  menu.setAttribute("role", "menu");
  menu.hidden = true;
  let opener: HTMLElement | null = null;
  let openState = false;

  const buttons = () =>
    Array.from(menu.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not([disabled])'));

  function close(restoreFocus = false) {
    if (!openState) return;
    openState = false;
    menu.hidden = true;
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
    if (!openState) return;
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
    menu.replaceChildren();
    for (const item of items) {
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.className = item.danger ? "rsi-context-menu-item is-danger" : "rsi-context-menu-item";
      btn.setAttribute("role", "menuitem");
      btn.dataset.fileAction = item.id;
      btn.textContent = item.label;
      if (item.disabled) btn.disabled = true;
      btn.addEventListener("click", () => {
        close(false);
        void item.onSelect();
      });
      menu.append(btn);
    }
    if (!menu.isConnected) doc.body.append(menu);
    menu.hidden = false;
    openState = true;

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
    close,
    isOpen: () => openState,
    dispose() {
      close(false);
      menu.remove();
    },
  };
}

export async function saveBytesToDisk(
  doc: Document,
  name: string,
  mime: string,
  bytes: Uint8Array,
  useSavePicker: boolean,
): Promise<boolean> {
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  const blob = new Blob([copy], { type: mime || "application/octet-stream" });
  const win = doc.defaultView as
    | (Window & {
        showSaveFilePicker?: (opts?: { suggestedName?: string }) => Promise<{
          createWritable: () => Promise<{ write: (data: Blob) => Promise<void>; close: () => Promise<void> }>;
        }>;
      })
    | null;
  if (useSavePicker && typeof win?.showSaveFilePicker === "function") {
    try {
      const handle = await win.showSaveFilePicker({ suggestedName: name });
      const writable = await handle.createWritable();
      await writable.write(blob);
      await writable.close();
      return true;
    } catch (error) {
      if ((error as { name?: string } | null)?.name === "AbortError") return false;
      throw error;
    }
  }
  const url = URL.createObjectURL(blob);
  try {
    const a = doc.createElement("a");
    a.href = url;
    a.download = name;
    a.hidden = true;
    doc.body.append(a);
    a.click();
    a.remove();
    return true;
  } finally {
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  }
}

export async function copyImageBytes(mime: string, bytes: Uint8Array): Promise<void> {
  if (typeof navigator === "undefined" || !navigator.clipboard?.write || typeof ClipboardItem === "undefined") {
    throw new Error("Image clipboard write is unavailable in this browser.");
  }
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  const normalizedMime = mime === "image/png" ? "image/png" : mime;
  await navigator.clipboard.write([
    new ClipboardItem({ [normalizedMime]: new Blob([copy], { type: normalizedMime }) }),
  ]);
}
