import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { t } from "../kernel/i18n.ts";

export const FILES_API = "rsi-session-files/12";

interface WorkspaceFileMutationReceipt {
  path: string;
  kind: "file" | "directory";
  version: string | null;
  bytes: number;
}

interface WorkspaceFileWatchEvent {
  path: string;
  kind: "changed" | "removed";
  version: string | null;
}

type WorkspaceRenameReceipt = Omit<WorkspaceFileMutationReceipt, "path" | "bytes"> & {
  from: string;
  to: string;
};

function validEntryKind({kind, version}: Pick<WorkspaceFileMutationReceipt, "kind" | "version">) {
  return kind === "file" ? typeof version === "string" : kind === "directory" && version === null;
}

export function completeWorkspacePaths(
  mux: MuxClient, target: string, query: string, signal?: AbortSignal,
) {
  return mux.call<{body: {items: {path: string; display_path: string; kind: "file" | "directory"}[]; incomplete: boolean}}>(
    `/api/v2/${FILES_API}/files/complete-reference/1/read`, {target, input:{query}}, signal);
}

export function workspaceFiles(mux: MuxClient, target: string) {
  async function mutate<T>(
    operation: "create" | "write" | "rename" | "delete",
    input: object, matches: (body: T) => boolean,
  ): Promise<T> {
    const receipt = await mux.call<{target:string; body:T}>(
      `/api/v2/${FILES_API}/files/${operation}/2/mutation`, {target, input},
    );
    if (receipt?.target !== target || !receipt.body || !matches(receipt.body)) {
      throw new MuxCallError("outcome_unknown", t("files.unconfirmed"));
    }
    return receipt.body;
  }

  function upload(
    operation: "create" | "write", path: string, kind: "file" | "directory", content: Uint8Array | undefined,
    createParents: boolean, expectedVersion?: string,
  ) {
    const bytes = content?.byteLength ?? 0;
    return mutate<WorkspaceFileMutationReceipt>(operation, {
      path, content_base64: content?.toBase64() ?? null, create_parents: createParents,
      ...(operation === "create" ? {kind} : {expected_version: expectedVersion ?? null}),
    }, body => body.path === path && body.kind === kind && body.bytes === bytes && validEntryKind(body));
  }

  return {
    createEntry(path: string, kind: "file" | "directory", options?: { contentBytes?: Uint8Array; createParents?: boolean }) {
      return upload("create", path, kind, kind === "file" ? options?.contentBytes : undefined, Boolean(options?.createParents));
    },
    writeFile(path: string, content: Uint8Array, options?: {expectedVersion?: string; createParents?: boolean}) {
      return upload("write", path, "file", content, Boolean(options?.createParents), options?.expectedVersion);
    },
    renameEntry(from: string, to: string, replace = false) {
      return mutate<WorkspaceRenameReceipt>("rename", {from, to, replace},
        body => body.from === from && body.to === to && validEntryKind(body));
    },
    deleteEntry(path: string, recursive = false) {
      return mutate<{path:string}>("delete", {path, recursive}, body => body.path === path);
    },
    watch(path: string, handlers: {
      onReady?: (version: string | null) => void;
      onChanges: (events: WorkspaceFileWatchEvent[], rescanRequired: boolean) => void;
      onError?: (error: unknown) => void;
    }) {
      return mux.subscribe<
        | { type: "ready"; path: string; version: string | null }
        | { type: "changes"; events: WorkspaceFileWatchEvent[]; rescan_required: boolean }
      >(
        `/api/v2/${FILES_API}/files/watch/1/stream`,
        { target, input: { path } },
        {
          onItem: frame => {
            if (frame.type === "ready") {
              handlers.onReady?.(frame.version ?? null);
            } else if (frame.type === "changes") {
              handlers.onChanges(frame.events, frame.rescan_required);
            }
          },
          onError: handlers.onError,
        },
      );
    },
  };
}
