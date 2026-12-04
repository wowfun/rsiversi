import assert from "node:assert/strict";
import test from "node:test";
import { createDockStore } from "../src/kernel/dockkit.ts";
import { setLocale } from "../src/kernel/i18n.ts";
import { SESSION_SURFACES_API, WorkbenchController } from "../src/models/session-store.ts";
import {
  executeSurfaceAction,
  interpolateSurfaceTemplate,
} from "../src/plugins/session-surfaces-view.ts";

test("interpolateSurfaceTemplate and executeSurfaceAction interpolate bounded fields and gate diff review on active session", async () => {
  setLocale("en");
  const fields = new Map([
    ["target_file", "crates/rsi/session-surfaces/src/lib.rs"],
    ["unused", "ignored"],
  ]);
  assert.equal(
    interpolateSurfaceTemplate("Audit {target_file} ({missing})", fields),
    "Audit crates/rsi/session-surfaces/src/lib.rs ()",
  );
  const huge = new Map([["blob", "x".repeat(80_000)]]);
  assert.equal(interpolateSurfaceTemplate("{blob}", huge).length, 65_536);

  const copied = [];
  const diffCalls = [];
  const controller = new WorkbenchController({
    connected: false,
    hostEpoch: "ep",
    onStatusChange: () => () => {},
    connect: async () => {},
    close: () => {},
    callRaw: async () => ({ jsonBytes: new Uint8Array(0), binaryBytes: new Uint8Array(0) }),
    call: async (path, req) => {
      diffCalls.push({ path, req });
      return {};
    },
    subscribe: () => () => {},
  });
  const dock = createDockStore(1440);
  const bridge = {
    isDesktop: false,
    bindLifecycle: () => () => {},
    onBeforeClose: () => () => {},
    copyText: async text => {
      copied.push(text);
    },
    exportCancel: async () => {},
  };

  await executeSurfaceAction(
    { kind: "prefill_prompt", template: "Fix {target_file}" },
    fields,
    { controller, dock, bridge },
  );
  assert.equal(
    controller.store.getSnapshot().composerPrefill?.text,
    "Fix crates/rsi/session-surfaces/src/lib.rs",
  );

  await executeSurfaceAction(
    { kind: "copy_text", text: "path:{target_file}" },
    fields,
    { controller, dock, bridge },
  );
  assert.deepEqual(copied, ["path:crates/rsi/session-surfaces/src/lib.rs"]);

  // Without an active session, `open_diff` surfaces a deterministic error without opening Review tab
  await executeSurfaceAction(
    { kind: "open_diff", path: "README.md" },
    fields,
    { controller, dock, bridge },
  );
  assert.match(String(controller.store.getSnapshot().lastError), /session/i);

  controller.store.setState(s => ({ ...s, activeSessionId: "sess_1", lastError: null }));
  await executeSurfaceAction(
    { kind: "open_diff", path: "README.md" },
    fields,
    { controller, dock, bridge },
  );
  assert.deepEqual(dock.store.getSnapshot().rightTab, { kind: "builtin", tab: "review" });
  controller.dispose();
});

test("WorkbenchController tracks live SessionSurfaces over observe/1, resets on cold historical sessions while projecting historicalSurface summaries, and re-subscribes after draft materialization", async () => {
  let materialized = false;
  const surfaceSubscriptions = [];
  const encoder = new TextEncoder();

  const mockMux = {
    connected: true,
    hostEpoch: "epoch_surf",
    deviceId: "dev_1",
    onStatusChange() {
      return () => {};
    },
    async connect() {},
    close() {},
    async callRaw(path, req) {
      if (path.includes("/session/attach/")) {
        return {
          jsonBytes: encoder.encode(JSON.stringify({ session_id: req.session_id })),
          binaryBytes: new Uint8Array(0),
        };
      }
      return { jsonBytes: new Uint8Array(0), binaryBytes: new Uint8Array(0) };
    },
    async call(path, req) {
      if (path.includes("/session/submit/")) {
        materialized = true;
        return {};
      }
      if (path.includes("/session/history/")) {
        const target = typeof req.target === "string" ? {session_id:req.target, header_key:"c".repeat(64)} : req.target;
        if (target.session_id === "sess_cold") {
          return {target, body:{
            durable_seq: 4,
            facts: [
              {
                seq: 1,
                body: {
                  type: "tool_intent",
                  turn_id: "turn_hist",
                  effect_id: "eff_decl",
                  name: "ui_mount",
                  arguments: {
                    surface_id: "hist_card",
                    slot: "transcript_card",
                    kind: "declarative",
                    view: {
                      title: "Archived Summary",
                      elements: [{ kind: "text", text: "Saved read-only snapshot" }],
                    },
                  },
                },
              },
              {
                seq: 2,
                body: {
                  type: "tool_result",
                  turn_id: "turn_hist",
                  effect_id: "eff_decl",
                  result: { content: [{ type: "text", text: "{\"published\":true}" }], is_error: false },
                },
              },
              {
                seq: 3,
                body: {
                  type: "tool_intent",
                  turn_id: "turn_hist",
                  effect_id: "eff_sbx",
                  name: "ui_mount",
                  arguments: {
                    surface_id: "hist_sbx",
                    slot: "right_dock_tab",
                    kind: "sandbox_esm",
                    title: "Historical Chart",
                    module_js: "export function render() {}",
                  },
                },
              },
              {
                seq: 4,
                body: {
                  type: "tool_result",
                  turn_id: "turn_hist",
                  effect_id: "eff_sbx",
                  result: { content: [{ type: "text", text: "{\"published\":true}" }], is_error: false },
                },
              },
            ],
          }};
        }
        return { target, body: { facts: [], durable_seq: 0 } };
      }
      return {};
    },
    subscribe(path, payload, handlers) {
      if (path === `/api/v2/${SESSION_SURFACES_API}/session-surfaces/observe/1/stream`) {
        const rec = { payload, handlers, closed: false };
        surfaceSubscriptions.push(rec);
        if (payload.session_id === "sess_draft_1" && !materialized) {
          handlers.onError?.(new Error("session_not_found"));
        }
        return () => {
          rec.closed = true;
        };
      }
      return () => {};
    },
  };

  const controller = new WorkbenchController(mockMux);

  // Draft session fails initial observe/1 with NotFound, then re-subscribes once submitPrompt materializes!
  await controller.selectSession("sess_draft_1", null);
  assert.equal(surfaceSubscriptions.length, 1);
  await controller.submitPrompt("Mount a live checklist");
  assert.equal(surfaceSubscriptions.length, 2);

  surfaceSubscriptions[1].handlers.onItem({
    session_id: "sess_draft_1",
    sequence: 1,
    surfaces: [
      {
        surface_id: "first_turn_card",
        revision: 1,
        slot: "transcript_card",
        payload: {
          kind: "declarative",
          view: { title: "First Turn Surface", elements: [{ kind: "text", text: "Mounted!" }] },
          actions: {},
        },
      },
    ],
  });
  assert.equal(controller.store.getSnapshot().liveSurfaces.length, 1);
  assert.equal(controller.store.getSnapshot().liveSurfaces[0].surface_id, "first_turn_card");

  // Switching to a cold session clears liveSurfaces and projects read-only `historicalSurface` metadata onto tool entries!
  await controller.selectSession("sess_cold", "b".repeat(64));
  assert.equal(controller.store.getSnapshot().liveSurfaces.length, 0);
  const toolEntries = controller.store
    .getSnapshot()
    .entries.filter(e => e.role === "tool" && e.historicalSurface);
  assert.equal(toolEntries.length, 2);
  assert.deepEqual(toolEntries[0].historicalSurface, {
    kind: "declarative",
    surfaceId: "hist_card",
    view: {
      title: "Archived Summary",
      elements: [{ kind: "text", text: "Saved read-only snapshot" }],
    },
  });
  assert.deepEqual(toolEntries[1].historicalSurface, {
    kind: "sandbox_esm",
    surfaceId: "hist_sbx",
    title: "Historical Chart",
  });

  controller.dispose();
});
