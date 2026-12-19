import type { SlotAuthorityHandle, SlotOutletController } from "../../kernel/slots.ts";
import { t } from "../../kernel/i18n.ts";
import type { ConversationEntry } from "../../models/session-store.ts";
import { createFileTypeIcon, fileExtension } from "../../primitives/file-type-icon.ts";
import { localFileTarget, workspacePathText } from "../files/file-path.ts";
import type { LocalLauncher } from "../open-in-app/open-in-app.ts";

const displayDecoder = new TextDecoder("utf-8", {ignoreBOM: true});

export interface PresentedFile {
  path: string;
  description: string;
}

export function collectPresentedFiles(entry: ConversationEntry, files?: Map<string, PresentedFile>) {
  if (entry.isError || entry.toolResult?.is_error) return files;
  const value = entry.toolResult?.value as {presented?: {version?: number; files?: unknown}} | undefined;
  const declaration = value?.presented;
  if (declaration?.version !== 1 || !Array.isArray(declaration.files) || declaration.files.length > 8) return files;
  for (const file of declaration.files) {
    if (typeof file?.path_hex !== "string" || !file.path_hex || file.path_hex.length > 32768
      || file.path_hex.length % 2 || /[^0-9a-f]/.test(file.path_hex) || typeof file.description !== "string") continue;
    (files ??= new Map()).set(file.path_hex, {path: file.path_hex, description: file.description});
  }
  return files;
}

export function createFileActions(parent: HTMLElement, name: string, path: string | null,
  preview: () => void, focusOnRemoval: () => void) {
  let outlet: SlotOutletController | undefined;
  return (owner?: SlotAuthorityHandle) => {
    if (owner) {
      if (outlet) return;
      const row = parent.ownerDocument.createElement("div");
      row.className = "rsi-file-actions";
      if (owner.name === "deliverables.review.file.actions") parent.prepend(row);
      else parent.append(row);
      outlet = owner.mountOutlet(row, {
        focusOnRemoval,
        props:valid => ({name, path, preview() { if (valid()) preview(); }}),
      });
    } else if (outlet) {
      const row = outlet.element;
      const focused = row.contains(row.ownerDocument.activeElement);
      outlet.dispose();
      outlet = undefined;
      row.remove();
      if (focused) focusOnRemoval();
    }
  };
}

export type PresentedFilesView = ReturnType<typeof renderPresentedFiles>;

export function renderPresentedFiles(
  doc: Document,
  files: readonly PresentedFile[],
  launcher: LocalLauncher,
  workspace: () => string | undefined,
  open: (path: string, name: string) => void,
) {
  const region = doc.createElement("section");
  region.className = "rsi-deliveries";
  region.setAttribute("aria-label", t("files.presented"));
  const controls: ReturnType<typeof createFileActions>[] = [];
  let owner: SlotAuthorityHandle | undefined;
  function grid(start: number, end: number, more?: HTMLDetailsElement) {
    const list = doc.createElement("div");
    list.className = "rsi-delivery-grid";
    for (let i = start; i < end; i++) {
      const file = files[i]!;
      const path = workspacePathText(file.path);
      const display = path ?? displayDecoder.decode(Uint8Array.fromHex(file.path));
      const name = display.slice(display.lastIndexOf("/") + 1);
      const row = doc.createElement("div");
      row.className = "rsi-delivery";
      const card = doc.createElement("button");
      card.type = "button";
      card.title = path ?? "path_hex:" + file.path;
      card.className = "rsi-delivery-card";
      const tile = doc.createElement("span");
      tile.append(createFileTypeIcon(doc, {path: name, size: 20}));
      const title = doc.createElement("bdi");
      title.textContent = name;
      const description = doc.createElement("small");
      description.textContent = file.description || fileExtension(name).toUpperCase() || t("files.genericFile");
      card.setAttribute("aria-label", t("files.previewDelivery", {name}) + " · " + description.textContent);
      card.append(tile, title, description);
      const preview = () => { if (card.isConnected && (!more || more.open)) open(file.path, name); };
      card.onclick = preview;
      row.append(card);
      if (path !== null) {
        const action = launcher.button({
          fileName: name,
          getTargetPath: () => localFileTarget(workspace(), path),
          onStatus(message) {
            row.querySelector('[role="status"]')?.remove();
            if (message) {
              const status = doc.createElement("span");
              status.setAttribute("role", "status");
              status.textContent = message;
              row.append(status);
            }
          },
        });
        row.append(action.element);
      }
      const show = createFileActions(row, name, path, preview, () => card.focus({preventScroll:true}));
      controls.push(show);
      if (owner) show(owner);
      list.append(row);
    }
    return list;
  }
  region.append(grid(0, Math.min(files.length, 4)));
  if (files.length > 4) {
    const more = doc.createElement("details");
    const summary = doc.createElement("summary");
    summary.textContent = t("files.moreDeliveries", {count: files.length - 4});
    more.append(summary);
    more.ontoggle = () => {
      if (!more.open) {
        while (controls.length > 4) controls.pop()!();
        summary.nextElementSibling?.remove();
      } else if (!summary.nextElementSibling) more.append(grid(4, files.length, more));
    };
    region.append(more);
  }
  return {
    region,
    show(next?: SlotAuthorityHandle) {
      if (next === owner) return;
      owner = next;
      for (const show of controls) show(next);
    },
  };
}
