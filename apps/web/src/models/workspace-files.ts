import { MuxCallError, parseFrameJson, type MuxClient } from "../kernel/mux-client.ts";
import { t } from "../kernel/i18n.ts";
import { FILES_API } from "../kernel/wire-contracts.ts";

import type { WorkspaceLocation } from "./session-store.ts";

export { FILES_API };

interface OpeningWatch {
  readonly ready: Promise<string | null | undefined>;
  readonly active: boolean;
}

export interface PreviewRead {
  mime: string;
  bytes: Uint8Array<ArrayBuffer>;
  changing?: boolean;
  version?: string | null;
}

interface WorkspaceFileMutationReceipt {
  path: string;
  kind: "file" | "directory";
  version: string | null;
  bytes: number;
}

type WorkspaceRenameReceipt = Omit<WorkspaceFileMutationReceipt, "path" | "bytes"> & {
  from: string;
  to: string;
};

function validEntryKind({kind, version}: Pick<WorkspaceFileMutationReceipt, "kind" | "version">) {
  return kind === "file" ? typeof version === "string" : kind === "directory" && version === null;
}

export interface WorkspacePathCandidate {
  path: string;
  display_path: string;
  kind: "file" | "directory";
}

export interface PathSearch {
  include_hidden:boolean;
  respect_gitignore:boolean;
  excluded_paths:string[];
}

export function completeWorkspacePaths(
  mux: MuxClient, target: string, query: string, signal?: AbortSignal, search?:PathSearch,
) {
  return mux.call<{body: {items: WorkspacePathCandidate[]; incomplete: boolean}}>(
    `/api/v2/${FILES_API}/files/complete-reference/2/read`, {target, input:{query, search}}, signal);
}

export function sessionFileUrl(
  target: string, path: string, location: WorkspaceLocation, device: string | null,
) {
  if (!device) throw new Error(t("files.unconfirmed"));
  const file = JSON.stringify({target, input:{path, location}});
  return `/api/v2/session-file?${new URLSearchParams({device, file})}`;
}

interface FilePageMetadata {
  mime: string;
  total: number;
  offset: number;
  eof: boolean;
  version: string | null;
}

export function workspaceFiles(mux: MuxClient, target: string, location: WorkspaceLocation = {kind:"local"}) {
  function windowRequest(path: string, operation: "read-bytes" | "read-lines", range: object | undefined, signal?: AbortSignal) {
    const input = range ? {path, location, range} : {path, location};
    return mux.callRaw(`/api/v2/${FILES_API}/files/${operation}/1/read`, {target,input}, signal);
  }

  async function page(path: string, operation: "read-bytes" | "read-lines", range: object, signal?: AbortSignal) {
    const reply = await windowRequest(path, operation, range, signal);
    return {...parseFrameJson<FilePageMetadata>(reply), bytes:reply.binaryBytes};
  }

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
    location,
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
    readLines(path: string, range: {offset?:number; limit?:number} = {}, signal?: AbortSignal) {
      return page(path, "read-lines", range, signal);
    },
    async readComplete(path:string, signal?:AbortSignal) {
      const reply = await windowRequest(path,"read-bytes",undefined,signal);
      const meta = parseFrameJson<FilePageMetadata>(reply);
      if (!meta.eof || !meta.version || meta.total !== reply.binaryBytes.length) throw new Error(t("files.unconfirmed"));
      return {bytes:reply.binaryBytes,version:meta.version};
    },
    readBytes(path: string, range: {offset?:number; length?:number} = {}, signal?: AbortSignal) {
      return page(path, "read-bytes", range, signal);
    },
    async readDisplay(path: string, kind: "image" | "body" | "document", signal: AbortSignal,
      opening?: OpeningWatch): Promise<PreviewRead> {
      // Only the first read races Ready. A later read can confirm a newer version.
      const read = () => kind === "image"
        ? mux.callRaw(`/api/v2/${FILES_API}/files/workspace-image/2/read`, {target,input:path}, signal)
        : windowRequest(path, kind === "document" ? "read-lines" : "read-bytes", undefined, signal);
      let reply = await read();
      const openingVersion = opening && await opening.ready;
      let previousVersion: string | undefined;
      for (let rereads = 0; ; rereads++) {
        const meta = parseFrameJson<{mime:string; version:string | null}>(reply);
        const mismatch = opening?.active && meta.version !== openingVersion && meta.version !== previousVersion;
        if (!mismatch || rereads === 2) {
          return {mime:meta.mime, bytes:reply.binaryBytes, version:meta.version, changing:mismatch};
        }
        previousVersion = meta.version ?? undefined;
        reply = await read();
      }
    },
    observeEntry(path: string, invalidate: () => void, lost?: () => void) {
      let active = true;
      let begin!: (version?: string | null) => void;
      const ready = new Promise<string | null | undefined>(resolve => { begin = resolve; });
      function end() {
        active = false;
        begin();
      }
      function unavailable() {
        end();
        lost?.();
      }
      const unsubscribe = mux.subscribe<{type: "ready"; version:string | null} | {type:"changes"}>(
        `/api/v2/${FILES_API}/files/watch/2/stream`,
        {target, input: {path, scope: "entry"}},
        {
          onItem(frame) {
            if (frame.type === "ready") begin(frame.version);
            else if (active) invalidate();
          },
          onError: unavailable,
          onEnd: unavailable,
        },
      );
      return {
        ready,
        get active() { return active; },
        stop() {
          end();
          unsubscribe();
        },
      };
    },
  };
}
