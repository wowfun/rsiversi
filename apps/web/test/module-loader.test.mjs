import { DESKTOP_BRIDGE_PROTOCOL } from "../src/kernel/desktop-bridge.ts";
import assert from "node:assert/strict";
import test from "node:test";
import {
  GovernedModuleLoader,
  WEB_ASSETS_COMMIT_MODULES_PATH,
  WEB_ASSETS_OBSERVE_MODULES_PATH,
} from "../src/kernel/module-loader.ts";
import { MuxCallError } from "../src/kernel/mux-client.ts";
import { SlotRegistry } from "../src/kernel/slots.ts";

const DIGEST_A = "a".repeat(64);
const DIGEST_B = "b".repeat(64);
const DIGEST_C = "c".repeat(64);
const CORE_1 = "1".repeat(64);
const CORE_2 = "2".repeat(64);

function makeManifest(revision, modules, overrides = {}) {
  return {
    revision,
    core_sha256: CORE_1,
    reload_required: false,
    trusted_inline_styles: false,
    desktop_bridge: DESKTOP_BRIDGE_PROTOCOL,
    modules,
    ...overrides,
  };
}

test("a repeated manifest module ID leaves the displayed revision and its registrations intact", async () => {
  const slots = new SlotRegistry();
  const imported = [];
  const loader = new GovernedModuleLoader({slots}, {
    importer: async url => {
      imported.push(url);
      return { activate: ctx => ctx.slots.register({
        id: "note", slot: "conversation.composer.toolbar", order: 1, render() {},
      }) };
    },
  });
  const first = { id: "notes", abi: "rsi-esm-v1", entry_url: "/notes/first.js",
    module_digest: DIGEST_A, style_urls: [] };
  await loader.applyBootManifest(makeManifest(DIGEST_A, [first]));
  const current = slots.contributionsFor("conversation.composer.toolbar")[0];
  const candidate = { ...first, entry_url: "/notes/next.js", module_digest: DIGEST_B };
  await assert.rejects(loader.applyBootManifest(makeManifest(DIGEST_B, [candidate, first])), /duplicate module id/i);
  assert.deepEqual(imported, [first.entry_url]);
  assert.equal(loader.state.getSnapshot().revision, DIGEST_A);
  assert.deepEqual(slots.contributionsFor("conversation.composer.toolbar"), [current]);
});

test("GovernedModuleLoader FIFO-serializes concurrent manifests and preserves unchanged module_digest entries", async () => {
  const slots = new SlotRegistry();
  const orderLog = [];
  let activateACount = 0;
  let disposeACount = 0;

  let releaseFirst;
  let markEnteredFirst;
  const enteredFirst = new Promise(resolve => {
    markEnteredFirst = resolve;
  });
  const firstGate = new Promise(resolve => {
    releaseFirst = resolve;
  });

  const loader = new GovernedModuleLoader(
    { slots },
    {
      importer: async url => {
        if (url.includes("/pkg.a/")) {
          return {
            activate: async ctx => {
              orderLog.push("activate-a-start");
              markEnteredFirst();
              await firstGate;
              activateACount += 1;
              ctx.slots.register({
                id: "btn-a",
                slot: "conversation.composer.toolbar",
                order: 1,
                render() {},
              });
              orderLog.push("activate-a-end");
              return () => {
                disposeACount += 1;
              };
            },
          };
        }
        return {
          activate: ctx => {
            orderLog.push("activate-b");
            ctx.slots.register({
              id: "btn-b",
              slot: "conversation.composer.toolbar",
              order: 2,
              render() {},
            });
          },
        };
      },
    },
  );

  const m1 = makeManifest(DIGEST_A, [
    {
      id: "pkg.a",
      abi: "rsi-esm-v1",
      entry_url: `/document/modules/${DIGEST_A}/pkg.a/index.js`,
      entry_sha256: DIGEST_A,
      module_digest: DIGEST_A,
      style_urls: [],
    },
  ]);
  const m2 = makeManifest(DIGEST_B, [
    {
      id: "pkg.a",
      abi: "rsi-esm-v1",
      // entry_url embeds the new generation revision DIGEST_B, while module_digest stays DIGEST_A!
      entry_url: `/document/modules/${DIGEST_B}/pkg.a/index.js`,
      entry_sha256: DIGEST_A,
      module_digest: DIGEST_A,
      style_urls: [],
    },
    {
      id: "pkg.b",
      abi: "rsi-esm-v1",
      entry_url: `/document/modules/${DIGEST_B}/pkg.b/index.js`,
      entry_sha256: DIGEST_B,
      module_digest: DIGEST_B,
      style_urls: [],
    },
  ]);

  const p1 = loader.applyBootManifest(m1);
  const p2 = loader.applyBootManifest(m2);
  await enteredFirst;
  await Promise.resolve();
  assert.deepEqual(orderLog, ["activate-a-start"], "second manifest must wait in FIFO queue");

  releaseFirst();
  await Promise.all([p1, p2]);

  assert.deepEqual(orderLog, ["activate-a-start", "activate-a-end", "activate-b"]);
  assert.equal(activateACount, 1, "unchanged module_digest must NOT re-import or re-activate pkg.a");
  assert.equal(disposeACount, 0, "unchanged module_digest must NOT dispose pkg.a");
  assert.deepEqual(
    slots.contributionsFor("conversation.composer.toolbar").map(c => c.id),
    ["btn-a", "btn-b"],
  );
});

test("GovernedModuleLoader rolls back register-then-throw slots and stylesheets before commit-modules(accept: false)", async () => {
  const origDoc = globalThis.document;
  const headLinks = [];
  globalThis.document = {
    head: {
      appendChild(el) {
        headLinks.push(el);
      },
    },
    createElement(tag) {
      const el = {
        tagName: tag.toUpperCase(),
        rel: "",
        href: "",
        remove() {
          const idx = headLinks.indexOf(el);
          if (idx >= 0) headLinks.splice(idx, 1);
        },
      };
      return el;
    },
  };

  try {
    const slots = new SlotRegistry();
    const loader = new GovernedModuleLoader(
      { slots },
      {
        importer: async url => {
          if (url.includes("/pkg.good/")) {
            return {
              activate: ctx => {
                ctx.slots.register({
                  id: "good-tab",
                  slot: "sidebar.right.tab",
                  order: 1,
                  title: "Good",
                  render() {},
                });
              },
            };
          }
          return {
            activate: ctx => {
              ctx.slots.register({
                id: "broken-tab",
                slot: "sidebar.right.tab",
                order: 2,
                title: "Broken",
                render() {},
              });
              throw new Error("boom after partial slot registration");
            },
          };
        },
      },
    );

    const goodManifest = makeManifest(DIGEST_A, [
      {
        id: "pkg.good",
        abi: "rsi-esm-v1",
        entry_url: `/document/modules/${DIGEST_A}/pkg.good/index.js`,
        entry_sha256: DIGEST_A,
        module_digest: DIGEST_A,
        style_urls: [`/document/modules/${DIGEST_A}/pkg.good/style.css`],
      },
    ]);
    await loader.applyBootManifest(goodManifest);
    assert.equal(headLinks.length, 1);
    assert.deepEqual(
      slots.contributionsFor("sidebar.right.tab").map(c => c.id),
      ["good-tab"],
    );

    // Wire mock MuxClient for live observe-modules/1 + commit-modules/1!
    let subscribedPayload = null;
    let streamHandlers = null;
    const commits = [];
    const offers = [];
    const fakeMux = {
      connected: true,
      onStatusChange() {
        return () => {};
      },
      subscribe(path, payload, handlers) {
        assert.equal(path, WEB_ASSETS_OBSERVE_MODULES_PATH);
        subscribedPayload = payload;
        streamHandlers = handlers;
        return () => {};
      },
      async call(path, payload) {
        assert.equal(path, WEB_ASSETS_COMMIT_MODULES_PATH);
        commits.push(payload);
        return true;
      },
    };

    const stop = loader.startLiveObservation(fakeMux, offer => offers.push(offer));
    assert.equal(subscribedPayload.displayed_revision, DIGEST_A);
    assert.equal(subscribedPayload.displayed_core_sha256, CORE_1);

    // Deliver broken Gen B (`register-then-throw`): must roll back `broken-tab` & broken CSS, keep `good-tab` & good CSS, and commit `accept: false`!
    const badManifest = makeManifest(DIGEST_B, [
      ...goodManifest.modules.map(m => ({
        ...m,
        entry_url: `/document/modules/${DIGEST_B}/pkg.good/index.js`,
        style_urls: [`/document/modules/${DIGEST_B}/pkg.good/style.css`],
      })),
      {
        id: "pkg.broken",
        abi: "rsi-esm-v1",
        entry_url: `/document/modules/${DIGEST_B}/pkg.broken/index.js`,
        entry_sha256: DIGEST_B,
        module_digest: DIGEST_B,
        style_urls: [`/document/modules/${DIGEST_B}/pkg.broken/style.css`],
      },
    ]);
    await streamHandlers.onItem({
      revision: DIGEST_B,
      core_sha256: CORE_1,
      reload_required: false,
      manifest: badManifest,
    });

    assert.equal(commits.length, 1);
    assert.equal(commits[0].revision, DIGEST_B);
    assert.equal(commits[0].accept, false);
    assert.equal(loader.state.getSnapshot().revision, DIGEST_A);
    assert.deepEqual(
      slots.contributionsFor("sidebar.right.tab").map(c => c.id),
      ["good-tab"],
      "register-then-throw must discard candidate generation slots while preserving displayed slots",
    );
    assert.equal(headLinks.length, 1, "candidate <link> stylesheet must be removed on rollback");
    assert.ok(headLinks[0].href.includes(DIGEST_A));

    // An incompatible release leaves the displayed revision in place until the user opts in.
    await streamHandlers.onItem({
      revision: DIGEST_C,
      core_sha256: CORE_2,
      reload_required: true,
      manifest: makeManifest(DIGEST_C, [], { core_sha256: CORE_2 }),
    });
    assert.deepEqual(offers, [{page:DIGEST_A, host:DIGEST_C}]);
    assert.equal(loader.state.getSnapshot().revision, DIGEST_A);
    assert.equal(commits.length, 1);

    // A transport mismatch does not tell us the Host revision.
    const stop2 = loader.startLiveObservation(
      {
        ...fakeMux,
        subscribe(_p, _pl, h) {
          h.onError(new MuxCallError("api", "API failure: protocol_mismatch", { code: "protocol_mismatch" }));
          return () => {};
        },
      },
      offer => offers.push(offer),
    );
    assert.deepEqual(offers[1], {page:DIGEST_A, host:null});
    stop();
    stop2();
  } finally {
    globalThis.document = origDoc;
  }
});

test("Host core and style changes ask before importing or validating a different module ABI", async () => {
  const loader = new GovernedModuleLoader({slots:new SlotRegistry()}, {
    importer:async () => assert.fail("a replacement core must load in a fresh document"),
  });
  await loader.applyBootManifest(makeManifest(DIGEST_A, []));
  const offers = [];
  for (const changes of [{core_sha256:CORE_2}, {trusted_inline_styles:true}]) {
    await loader.applyBootManifest(makeManifest(DIGEST_B, [{id:"new", abi:"unknown"}], changes),
      offer => offers.push(offer));
  }
  assert.deepEqual(offers, Array(2).fill({page:DIGEST_A, host:DIGEST_B}));
  assert.equal(loader.state.getSnapshot().revision, DIGEST_A);
  assert.equal(loader.state.getSnapshot().reloadRequired, true);
});

test("boot progress names only modules entering activation and rollback keeps the original error", async () => {
  const progress = [];
  const disposed = [];
  const loader = new GovernedModuleLoader({slots:new SlotRegistry()},{
    importer:async url => ({activate() {
      if (url === "/missing.js") throw Error("missing service");
      return () => disposed.push(url);
    }}),
  });
  const mods = ["first","second","third"].map((id,index)=>({
    id,abi:"rsi-esm-v1",entry_url:index === 1 ? "/missing.js" : "/" + id + ".js",
    module_digest:DIGEST_A,style_urls:[],
  }));
  await assert.rejects(loader.applyBootManifest(makeManifest(DIGEST_A,mods),undefined,
    (...entry) => progress.push(entry)),/missing service/);
  assert.deepEqual(progress,[["first",0,3],["second",1,3]]);
  assert.deepEqual(disposed,["/first.js"]);
});

test("ScopedPluginClientContext converges to typed facade and auto-aborts subscriptions on generation disposal", async () => {
  const slots = new SlotRegistry();
  let unsubMuxCount = 0;
  let unsubSessionCount = 0;
  let capturedCtx = null;
  let sessionListener = null;
  let receivedEvents = 0;
  let receivedSessions = 0;

  const fakeMux = {
    async call(path, body, signal) {
      return { host_generation: "gen-1", result: { path, body, aborted: signal?.aborted ?? false } };
    },
    subscribe(_path, _body, handlers) {
      handlers.onItem({ host_generation: "gen-1", event: { seq: 1 } });
      return () => {
        unsubMuxCount += 1;
      };
    },
  };

  const loader = new GovernedModuleLoader(
    {
      slots,
      mux: fakeMux,
      sessions: {
        activeSessionId: () => "sess-A",
        subscribe(fn) {
          sessionListener = fn;
          return () => {
            unsubSessionCount += 1;
          };
        },
      },
      panels: {
        isRightDockOpen: () => true,
        openRightDock() {},
        closeRightDock() {},
      },
    },
    {
      importer: async () => ({
        async activate(ctx) {
          capturedCtx = ctx;
          assert.ok(Object.isFrozen(ctx));
          assert.deepEqual(
            Object.keys(ctx).sort(),
            ["deviceInfo", "hostRpc", "panels", "pluginGenerationId", "pluginId", "pluginNavigation",
              "schemaForm", "sessions", "settingsNavigation", "signal", "slots"],
          );
          const reply = await ctx.hostRpc.query("catalog/list", { q: "demo" });
          assert.equal(reply.host_generation, "gen-1");
          ctx.hostRpc.observe("events/live", {
            onEvent() { receivedEvents += 1; },
          });
          ctx.sessions.subscribe(() => { receivedSessions += 1; });
        },
      }),
    },
  );

  await loader.applyBootManifest(
    makeManifest(DIGEST_A, [
      {
        id: "demo.ext",
        abi: "rsi-esm-v1",
        entry_url: "/demo/entry.js",
        entry_sha256: DIGEST_A,
        module_digest: DIGEST_A,
        style_urls: [],
      },
    ]),
  );

  assert.equal(receivedEvents, 1);
  assert.equal(capturedCtx.signal.aborted, false);
  sessionListener("sess-B");
  assert.equal(receivedSessions, 1);

  // Removing the module automatically aborts its signal and disposes all tracked subscriptions!
  await loader.applyBootManifest(makeManifest(DIGEST_B, []));
  assert.equal(capturedCtx.signal.aborted, true);
  assert.equal(unsubMuxCount, 1);
  assert.equal(unsubSessionCount, 1);
  sessionListener("sess-C");
  assert.equal(receivedSessions, 1, "retired generation listener must never fire after disposal");
  await assert.rejects(() => capturedCtx.hostRpc.query("catalog/list"), /retired/i);
});

test("navigation and device descriptions expire with a replaced renderer", async () => {
  const navigation = [];
  const contexts = [];
  const loader = new GovernedModuleLoader({
    slots:new SlotRegistry(),
    openSettings: id => navigation.push(id),
    openPlugins: (target, signal) => navigation.push([target, signal]),
  }, {importer: async () => ({activate(ctx) { contexts.push(ctx); }})});
  const replace = digest => loader.applyBootManifest(makeManifest(digest, [{
    id:"settings", abi:"rsi-esm-v1", entry_url:"/settings.js", entry_sha256:digest,
    module_digest:digest, style_urls:[],
  }]));
  await replace(DIGEST_A);
  const first = contexts[0];
  first.settingsNavigation.open({section:"models"});
  first.pluginNavigation.openSection("books", "reader");
  first.pluginNavigation.openBundle("paper");
  first.pluginNavigation.openItem("shell");
  assert.equal(first.deviceInfo.getClientInfo().source, "browser");
  assert.deepEqual(navigation, ["models",
    [{kind:"section", sectionId:"books", entryId:"reader"}, first.signal],
    [{kind:"bundle", packageName:"paper"}, first.signal],
    [{kind:"item", id:"shell"}, first.signal]]);
  await replace(DIGEST_B);
  first.settingsNavigation.open({section:"remote-connection"});
  first.pluginNavigation.openList();
  assert.ok(navigation[1][1].aborted);
  assert.equal(first.deviceInfo.getClientInfo(), undefined);
  assert.equal(navigation.length, 4);
  contexts[1].pluginNavigation.openList();
  assert.deepEqual(navigation[4], [{kind:"list"}, contexts[1].signal]);
});
