import { t } from "../../kernel/i18n.ts";
import type { ConversationEntry } from "../../models/session-store.ts";
import { createFileTypeIcon } from "../../primitives/file-type-icon.ts";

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

export function renderPresentedFiles(doc: Document, files: readonly PresentedFile[], open: (path: string, name: string) => void) {
  const region = doc.createElement("section");
  region.className = "rsi-deliveries";
  region.setAttribute("aria-label", t("files.presented"));
  function grid(group: readonly PresentedFile[]) {
    const list = doc.createElement("div");
    list.className = "rsi-delivery-grid";
    for (const file of group) {
      const display = displayDecoder.decode(Uint8Array.fromHex(file.path));
      const name = display.slice(display.lastIndexOf("/") + 1);
      const card = doc.createElement("button");
      card.type = "button";
      card.title = display.includes("\uFFFD") ? "path_hex:" + file.path : display;
      card.className = "rsi-delivery-card";
      const title = doc.createElement("bdi");
      title.textContent = name;
      card.append(createFileTypeIcon(doc, {path: name, size: 24}), title);
      if (file.description) {
        const description = doc.createElement("span");
        description.textContent = file.description;
        card.append(description);
      }
      card.onclick = () => open(file.path, name);
      list.append(card);
    }
    return list;
  }
  region.append(grid(files.slice(0, 4)));
  if (files.length > 4) {
    const more = doc.createElement("details");
    const summary = doc.createElement("summary");
    summary.textContent = t("files.moreDeliveries", {count: files.length - 4});
    more.append(summary);
    more.ontoggle = () => {
      if (!more.open) summary.nextElementSibling?.remove();
      else if (!summary.nextElementSibling) more.append(grid(files.slice(4)));
    };
    region.append(more);
  }
  return region;
}
