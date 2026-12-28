import type { WorkspaceFileSelection } from "../../kernel/dockkit.ts";
import type { SlotAuthorityHandle, SlotOutletController } from "../../kernel/slots.ts";
import { t } from "../../kernel/i18n.ts";
import type { ConversationEntry } from "../../models/session-store.ts";
import { createFileTypeIcon, fileExtension } from "../../primitives/file-type-icon.ts";
import type { Edits } from "./changed-files-card.ts";
import { workspaceRelative, workspacePathText } from "../files/file-path.ts";
import type { LocalLauncher } from "../open-in-app/open-in-app.ts";

const displayDecoder = new TextDecoder("utf-8", {ignoreBOM: true});

export interface PresentedFile {
  path: string;
  description: string;
}

export function collectPresentedFiles(entry: Pick<ConversationEntry, "isError" | "toolResult">, files?: Map<string, PresentedFile>) {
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
  open: (file: WorkspaceFileSelection) => void,
) {
  const region = doc.createElement("section");
  region.className = "rsi-deliveries";
  region.setAttribute("aria-label", t("files.presented"));
  const controls: ReturnType<typeof createFileActions>[] = [];
  let owner: SlotAuthorityHandle | undefined;
  const initial = files.length > 1 ? new Map<string, HTMLButtonElement | null>() : undefined;
  function grid(start: number, end: number, more?: HTMLDetailsElement) {
    // The disclosure can qualify an earlier name without retaining its own buttons after collapse.
    const labels = more ? new Map(initial) : initial;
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
      const peer = labels?.get(name);
      if (peer === undefined) labels?.set(name, card);
      else if (peer) {
        peer.querySelector("bdi")!.textContent = peer.title;
        labels!.set(name, null);
      }
      title.textContent = peer === undefined ? name : card.title;
      const description = doc.createElement("small");
      description.textContent = file.description || fileExtension(name).toUpperCase() || t("files.genericFile");
      const target = files.length > 1 && path ? path : name;
      card.setAttribute("aria-label", t("files.previewDelivery", {name:target}) + " · " + description.textContent);
      const details = doc.createElement("span");
      details.append(title, description);
      card.append(tile, details);
      const preview = () => { if (card.isConnected && (!more || more.open)) open({path:file.path, textPath:path, name}); };
      card.onclick = preview;
      row.append(card);
      if (path !== null) {
        const action = launcher.button({
          workspace, path, name:target,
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

/** A basename is a shortcut only if it identifies exactly one file in the reply. */
export function fileMentions(files: readonly PresentedFile[] | undefined, edits: Edits | undefined, root?:string) {
  const byName = new Map<string, string | null>();
  function add(path:string, name:string) {
    const prior = byName.get(name);
    byName.set(name, prior === undefined || prior === path ? path : null);
  }
  function register(path:string) {
    add(path, path);
    const slash = path.lastIndexOf("/");
    if (slash >= 0) add(path, path.slice(slash + 1));
  }
  if (files) for (const file of files) {
    const path = workspacePathText(file.path);
    if (path) register(path);
  }
  if (edits) for (const [raw, action] of edits) {
    if (action === "deleted") continue;
    const path = workspaceRelative(raw, root);
    if (path) {
      register(path);
      if (path !== raw) add(path, raw);
    }
  }
  return byName;
}
