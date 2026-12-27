import type { MuxClient } from "../kernel/mux-client.ts";
import { FILES_API, type workspaceFiles } from "./workspace-files.ts";

export interface TreeEntry {
  name: string;
  path: string;
  kind: "file" | "directory";
}

interface TreePage {
  entries: TreeEntry[];
  total: number;
  truncated: boolean;
}

export interface DirectoryState {
  entries: TreeEntry[];
  truncated: boolean;
  more: boolean;
  loading: boolean;
  error?: string;
}

export type DirectoryListing = ReturnType<typeof createDirectoryListing>;

export function createDirectoryListing(
  mux:MuxClient, target:string, path:string, watchPath:string|null, files:ReturnType<typeof workspaceFiles>,
) {
  const lifetime = new AbortController();
  const {signal} = lifetime;
  const listeners = new Set<(state:DirectoryState) => void>();
  const state:DirectoryState = {entries:[],truncated:false,more:false,loading:false};
  let dirty = false;
  let retryReset = true;
  let observation:ReturnType<typeof files.observeEntry> | undefined;

  function notify() {
    for (const listener of listeners) listener(state);
  }

  async function load(reset:boolean) {
    if (signal.aborted) return;
    if (state.loading) {
      dirty ||= reset;
      return;
    }
    state.loading = true;
    state.error = undefined;
    notify();
    const previousCount = state.entries.length;
    const entries = reset ? [] : state.entries;
    try {
      let body:TreePage;
      do {
        ({body} = await mux.call<{body:TreePage}>(
          `/api/v2/${FILES_API}/files/tree/1/read`,
          {target,input:{path,offset:entries.length,maximum:200}},signal));
        if (signal.aborted) return;
        entries.push(...body.entries);
      } while (entries.length < previousCount && entries.length < body.total && body.entries.length);
      state.entries = entries;
      state.more = entries.length < body.total && !!body.entries.length;
      state.truncated = body.truncated;
      retryReset = false;
    } catch (error) {
      if (signal.aborted) return;
      retryReset = reset;
      state.error = error instanceof Error ? error.message : String(error);
    }
    state.loading = false;
    notify();
    if (dirty) {
      dirty = false;
      void load(true);
    }
  }

  function observe() {
    if (observation?.active || signal.aborted) return;
    if (watchPath !== null && mux.connected) observation = files.observeEntry(watchPath,() => void load(true));
    void load(true);
  }

  return {
    observe,
    async refresh(force:boolean) {
      if (force || !observation?.active) await load(true);
    },
    next() { return load(retryReset); },
    subscribe(listener:(state:DirectoryState) => void) {
      listeners.add(listener);
      if (listeners.size === 1) observe();
      else queueMicrotask(() => { if (listeners.has(listener)) listener(state); });
      return () => {
        listeners.delete(listener);
        if (listeners.size) return false;
        lifetime.abort();
        observation?.stop();
        return true;
      };
    },
  };
}
