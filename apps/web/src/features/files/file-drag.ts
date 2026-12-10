/** Gesture-bound cross-pane file drag manager with deterministic resource cleanup. */

export interface DragFilePayload {
  readonly sessionId: string;
  readonly path: string;
  readonly name: string;
  readonly mime?: string;
  readonly bytes?: Uint8Array;
}

export interface ActiveFileDragToken {
  readonly id: number;
  readonly sessionId: string;
  readonly path: string;
  readonly name: string;
  readonly mime: string;
  readonly blobUrl?: string;
}

export interface FileTransferManager {
  beginDrag: (
    payload: DragFilePayload,
    dataTransfer: DataTransfer | null | undefined,
  ) => ActiveFileDragToken;
  getActive: () => ActiveFileDragToken | null;
  acceptDrop: (expectedSessionId: string) => ActiveFileDragToken | null;
  cancel: () => void;
  onSessionChange: (nextSessionId: string | null) => void;
  dispose: () => void;
  readonly activeBlobUrlCount: number;
}

export interface FileTransferEnv {
  createObjectURL?: (blob: Blob) => string;
  revokeObjectURL?: (url: string) => void;
  addWindowListener?: (event: string, listener: EventListener) => void;
  removeWindowListener?: (event: string, listener: EventListener) => void;
}

export function createFileTransferManager(env: FileTransferEnv = {}): FileTransferManager {
  const createUrl =
    env.createObjectURL ??
    (typeof URL !== "undefined" && typeof URL.createObjectURL === "function"
      ? (blob: Blob) => URL.createObjectURL(blob)
      : undefined);
  const revokeUrl =
    env.revokeObjectURL ??
    (typeof URL !== "undefined" && typeof URL.revokeObjectURL === "function"
      ? (url: string) => URL.revokeObjectURL(url)
      : undefined);

  let nextId = 1;
  let active: ActiveFileDragToken | null = null;
  const allocatedBlobUrls = new Set<string>();

  function releaseAll() {
    active = null;
    for (const url of allocatedBlobUrls) {
      try {
        revokeUrl?.(url);
      } catch {
        // Best-effort revocation during cleanup.
      }
    }
    allocatedBlobUrls.clear();
  }

  const onUnload: EventListener = () => releaseAll();
  const addListener =
    env.addWindowListener ??
    (typeof window !== "undefined" ? (ev, fn) => window.addEventListener(ev, fn) : undefined);
  const removeListener =
    env.removeWindowListener ??
    (typeof window !== "undefined" ? (ev, fn) => window.removeEventListener(ev, fn) : undefined);

  addListener?.("pagehide", onUnload);
  addListener?.("beforeunload", onUnload);

  return {
    beginDrag(payload, dataTransfer) {
      releaseAll();
      const mime = payload.mime || "application/octet-stream";
      let blobUrl: string | undefined;
      if (payload.bytes && payload.bytes.byteLength > 0 && createUrl) {
        const copy = new Uint8Array(payload.bytes.byteLength);
        copy.set(payload.bytes);
        blobUrl = createUrl(new Blob([copy], { type: mime }));
        allocatedBlobUrls.add(blobUrl);
      }
      const token: ActiveFileDragToken = {
        id: nextId++,
        sessionId: payload.sessionId,
        path: payload.path,
        name: payload.name,
        mime,
        blobUrl,
      };
      active = token;
      if (dataTransfer) {
        try {
          dataTransfer.effectAllowed = "copyMove";
          dataTransfer.setData("text/plain", `@${payload.path}`);
          dataTransfer.setData(
            "application/x-rsi-workspace-file",
            JSON.stringify({ sessionId: payload.sessionId, path: payload.path, name: payload.name }),
          );
          if (blobUrl) {
            const safeName = payload.name.replaceAll(":", "_");
            dataTransfer.setData("DownloadURL", `${mime}:${safeName}:${blobUrl}`);
          }
        } catch {
          // Some browsers restrict custom drag MIME types in synthetic events.
        }
      }
      return token;
    },
    getActive() {
      return active;
    },
    acceptDrop(expectedSessionId) {
      const current = active;
      if (!current || current.sessionId !== expectedSessionId) {
        releaseAll();
        return null;
      }
      const accepted = current;
      releaseAll();
      return accepted;
    },
    cancel() {
      releaseAll();
    },
    onSessionChange(nextSessionId) {
      if (active && active.sessionId !== nextSessionId) {
        releaseAll();
      }
    },
    dispose() {
      releaseAll();
      removeListener?.("pagehide", onUnload);
      removeListener?.("beforeunload", onUnload);
    },
    get activeBlobUrlCount() {
      return allocatedBlobUrls.size;
    },
  };
}
