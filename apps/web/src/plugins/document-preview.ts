import type { SlotAuthorityHandle, SlotOutletController } from "../kernel/slots.ts";
import { fileExtension } from "../primitives/file-type-icon.ts";
import { workspacePathText } from "../features/files/file-path.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";

export interface WorkspaceFileSelection {
  path: string;
  name: string;
}

function viewerKind(extension: string) {
  switch (extension) {
    case "pdf": return "pdf";
    case "docx": case "pptx": case "csv": case "tsv": case "xls": case "xlsx": return "office";
    case "md": case "mdx": case "markdown": return "markdown";
    case "htm": case "html": return "html";
    case "png": case "jpg": case "jpeg": case "gif": case "webp": case "bmp": case "ico": case "svg": return "image";
    case "": case "txt": case "log": return "text";
    default: return "code";
  }
}

export function mountDocument(
  handles: InstalledWorkbenchComposition["handles"],
  file: WorkspaceFileSelection,
  toolbar: HTMLElement,
  status: HTMLElement,
  viewer: HTMLElement,
  refresh: () => void,
  showNavigator: () => void,
  focusOnRemoval: () => void,
) {
  const {name} = file;
  const extension = fileExtension(name).toLowerCase();
  const kind = viewerKind(extension);
  const path = workspacePathText(file.path);
  const row = toolbar.ownerDocument.createElement("div");
  row.className = "rsi-file-actions";
  toolbar.after(row);
  const props = (valid: () => boolean) => ({
    name, path, kind, extension,
    showNavigator() { if (valid()) showNavigator(); },
  });
  function bind(owner: SlotAuthorityHandle | undefined, visible = true) {
    if (!owner) return;
    const host = row.ownerDocument.createElement("div");
    row.append(host);
    return owner.mountOutlet(host, {visible, entryKey:kind, props, focusOnRemoval});
  }
  const general = bind(handles["sidebar.right.tab.document.actions"]);
  const action = bind(handles["sidebar.right.tab.document.action"], false);
  const nativeFormat = extension === "docx" || extension === "pptx" || extension === "xlsx";
  const native = nativeFormat
    ? bind(handles["sidebar.right.tab.document.office.native.action"], false) : undefined;
  let failure: SlotOutletController | undefined;

  function clearFailure() {
    failure?.dispose();
    failure?.element.remove();
    failure = undefined;
  }

  let covered = false;
  let mounted = false;
  function select(next: boolean) {
    if (next === covered) return;
    covered = next;
    if (mounted) refresh();
  }

  type Mount = (parent: HTMLElement) => (() => void) | undefined;
  function layer(owner: SlotAuthorityHandle | undefined, next: Mount): Mount {
    if (!owner) return next;
    return parent => {
      const host = parent.ownerDocument.createElement("div");
      parent.append(host);
      const outlet = owner.mountOutlet(host, {
        entryKey:kind, focusOnRemoval,
        props:valid => ({
          ...props(valid),
          unavailable() {
            queueMicrotask(() => { if (valid()) outlet.rejectCurrent(); });
          },
        }),
        mountFallback:next,
        onSelection(choice) { if (choice) select(true); },
      });
      return () => {
        outlet.dispose();
        host.remove();
      };
    };
  }

  let fallback: Mount = () => { select(false); return undefined; };
  if (kind === "office") {
    fallback = layer(extension === "docx" || extension === "pptx"
      ? handles["sidebar.right.tab.document.office.pdf"]
      : handles["sidebar.right.tab.document.office.spreadsheet"], fallback);
    if (nativeFormat) fallback = layer(handles["sidebar.right.tab.document.office.native"], fallback);
  }
  const releaseBody = layer(handles["sidebar.right.tab.document"], fallback)(viewer);
  mounted = true;

  return {
    get covered() { return covered; },
    format: kind === "pdf" || kind === "office" ? extension : undefined,
    image: kind === "image",
    clearFailure,
    ready() {
      action?.show(true);
      native?.show(true);
    },
    failed(retry: () => void) {
      action?.show(false);
      native?.show(false);
      const owner = handles["sidebar.right.tab.document.unpreviewable"];
      if (!owner) return;
      const host = row.ownerDocument.createElement("div");
      host.className = "rsi-file-actions";
      status.after(host);
      failure = owner.mountOutlet(host, {
        focusOnRemoval,
        props:valid => ({...props(valid), retry() { if (valid()) retry(); }}),
      });
    },
    dispose() {
      releaseBody?.();
      action?.dispose();
      native?.dispose();
      clearFailure();
      general?.dispose();
      row.remove();
    },
  };
}
