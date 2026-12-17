import { randomHex } from "../../kernel/mux-client.ts";
import { fileBlob } from "./file-actions.ts";

const TOKEN_TYPE = "application/x-rsi-workspace-file";

interface DragFile {
  sessionId: string;
  path: string;
  name: string;
  mime?: string;
  bytes?: Uint8Array<ArrayBuffer>;
}

export type FileTransferManager = ReturnType<typeof createFileTransferManager>;

export function createFileTransferManager(win: Window) {
  let active: {sessionId: string; path: string; token: string; end: () => void} | undefined;

  function beginDrag(source: HTMLElement, transfer: DataTransfer, {sessionId, path, name, mime, bytes}: DragFile) {
    active?.end();
    const token = randomHex();
    transfer.items.clear();
    transfer.effectAllowed = "copy";
    transfer.setData(TOKEN_TYPE, token);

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
    active = {sessionId, path, token, end};
    // The tree can recycle a row before dragend reaches its source.
    source.addEventListener("dragend", end);
    win.addEventListener("drop", dropped);
    win.addEventListener("pagehide", end);
    if (bytes) {
      const blob = fileBlob(bytes, mime ?? "");
      url = URL.createObjectURL(blob);
      transfer.setData("DownloadURL", `${blob.type}:${name.replaceAll(":", "_")}:${url}`);
    }
  }

  return {
    beginDrag,
    canDrop(transfer: DataTransfer) {
      return transfer.types.includes("Files") || (active !== undefined && transfer.types.includes(TOKEN_TYPE));
    },
    acceptDrop(sessionId: string, transfer: DataTransfer) {
      if (!active || transfer.getData(TOKEN_TYPE) !== active.token) return;
      const current = active;
      current.end();
      if (current.sessionId === sessionId) return current.path;
    },
    cancel() {
      active?.end();
    },
  };
}
