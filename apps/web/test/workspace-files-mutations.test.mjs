import assert from "node:assert/strict";
import test from "node:test";
import { MuxCallError } from "../src/kernel/mux-client.ts";
import { FILES_API, WorkbenchController } from "../src/models/session-store.ts";

test("WorkbenchController workspace mutations address rsi-session-files/11 and never replay delete on outcome_unknown", async () => {
  assert.equal(FILES_API, "rsi-session-files/11");

  const calls = [];
  let watchHandlers = null;
  let unsubscribed = false;

  const fakeMux = {
    onStatusChange: () => () => {},
    subscribe(path, payload, handlers) {
      calls.push({ kind: "subscribe", path, payload });
      watchHandlers = handlers;
      return () => {
        unsubscribed = true;
      };
    },
    async call(path, payload) {
      calls.push({ kind: "call", path, payload });
      if (path.includes("/session/conversation-history/2/read")) {
        return {
          target: payload.target,
          body: { entries: [], durable_control_seq: 0, durable_seq: 0, has_more: false, running: false },
          coordinates: { location: { kind: "local" }, path: "/workspace" },
        };
      }
      if (path === `/api/v2/${FILES_API}/files/create/1/mutation`) {
        return {
          body: { path: payload.input.path, kind: payload.input.kind, version: "v1", bytes: 5 },
        };
      }
      if (path === `/api/v2/${FILES_API}/files/write/1/mutation`) {
        return {
          body: { path: payload.input.path, kind: "file", version: "v2", bytes: 7 },
        };
      }
      if (path === `/api/v2/${FILES_API}/files/rename/1/mutation`) {
        return {
          body: { from: payload.input.from, to: payload.input.to, kind: "file", version: "v2" },
        };
      }
      if (path === `/api/v2/${FILES_API}/files/delete/1/mutation`) {
        throw new MuxCallError("outcome_unknown", "transport lost before delete receipt");
      }
      return {};
    },
  };

  const controller = new WorkbenchController(fakeMux);
  await controller.selectSession("sess_files_v10");

  const created = await controller.createWorkspaceEntry("notes.txt", "file", {
    contentBytes: new TextEncoder().encode("hello"),
    createParents: true,
  });
  assert.equal(created?.version, "v1");

  const written = await controller.writeWorkspaceFile("notes.txt", new TextEncoder().encode("updated"), {
    expectedVersion: "v1",
  });
  assert.equal(written?.version, "v2");

  const renamed = await controller.renameWorkspaceEntry("notes.txt", "notes-2.txt");
  assert.equal(renamed?.to, "notes-2.txt");

  // Delete receipt loss must send strictly 1 call and report outcomeUnknown without replaying.
  const delResult = await controller.deleteWorkspaceEntry("notes-2.txt");
  assert.equal(delResult.ok, false);
  assert.equal(delResult.outcomeUnknown, true);
  assert.equal(
    calls.filter(c => c.path === `/api/v2/${FILES_API}/files/delete/1/mutation`).length,
    1,
  );

  // Watch forwards Ready and rescan_required Changes frames and cleans up on unsubscribe.
  let readyVersion = null;
  const received = [];
  const stop = controller.watchWorkspaceFiles("", {
    onReady: ver => { readyVersion = ver; },
    onChanges: (events, rescan) => { received.push({ events, rescan }); },
  });
  assert.ok(watchHandlers);
  watchHandlers.onItem({ type: "ready", path: "", version: "v2" });
  watchHandlers.onItem({
    type: "changes",
    events: [{ path: "notes-2.txt", kind: "changed", version: "v3" }],
    rescan_required: true,
  });
  assert.equal(readyVersion, "v2");
  assert.deepEqual(received, [
    { events: [{ path: "notes-2.txt", kind: "changed", version: "v3" }], rescan: true },
  ]);
  stop();
  assert.equal(unsubscribed, true);
});
