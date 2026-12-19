import { randomHex } from "../../kernel/mux-client.ts";
import { fileBlob } from "./file-actions.ts";

const FILE_TYPE = "application/x-rsi-workspace-file";
const SESSION_TYPE = "application/x-rsi-session";

interface DragFile {
  sessionId: string;
  path: string;
  name: string;
  mime?: string;
  bytes?: Uint8Array<ArrayBuffer>;
}

interface DragSession {
  sourceSessionId:string;
  label:string;
}
export type FileTransferManager = ReturnType<typeof createFileTransferManager>;

export function createFileTransferManager(win: Window) {
  let active: {item:Pick<DragFile,"sessionId"|"path">|DragSession; type:string; token:string; end:()=>void} | undefined;

  function beginDrag(source: HTMLElement, transfer: DataTransfer, item: DragFile | DragSession) {
    active?.end();
    const type = "path" in item ? FILE_TYPE : SESSION_TYPE;
    const token = randomHex();
    transfer.items.clear();
    transfer.effectAllowed = "copy";
    transfer.setData(type, token);

    let url: string | undefined;
    function end() {
      if (active?.end !== end) return;
      active = undefined;
      source.removeEventListener("dragend", end);
      win.removeEventListener("drop", dropped);
      win.removeEventListener("pagehide", end);
      if (url) URL.revokeObjectURL(url);
    }
    function dropped() {
      queueMicrotask(end);
    }
    const reference = "path" in item ? {sessionId:item.sessionId,path:item.path} : item;
    active = {item:reference, type, token, end};
    // The tree can recycle a row before dragend reaches its source.
    source.addEventListener("dragend", end);
    win.addEventListener("drop", dropped);
    win.addEventListener("pagehide", end);
    if ("bytes" in item && item.bytes) {
      const {bytes,name,mime} = item;
      const blob = fileBlob(bytes, mime ?? "");
      url = URL.createObjectURL(blob);
      transfer.setData("DownloadURL", `${blob.type}:${name.replaceAll(":", "_")}:${url}`);
    }
  }

  return {
    beginDrag,
    canDrop(transfer: DataTransfer) {
      return transfer.types.includes("Files") || (active !== undefined && transfer.types.includes(active.type));
    },
    acceptDrop(sessionId: string | null, transfer: DataTransfer) {
      if (!active || transfer.getData(active.type) !== active.token) return;
      const current = active;
      current.end();
      const {item} = current;
      if ("path" in item) return item.sessionId === sessionId ? item.path : undefined;
      if (item.sourceSessionId !== sessionId) return item;
    },
    cancel() {
      active?.end();
    },
  };
}
