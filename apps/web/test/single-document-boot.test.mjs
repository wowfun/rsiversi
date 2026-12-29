import assert from "node:assert/strict";
import test from "node:test";
import {getEventListeners} from "node:events";
import { WorkbenchController } from "../src/models/session-store.ts";
import { MuxClient } from "../src/kernel/mux-client.ts";
import { observeSession } from "../src/models/session-observations.ts";

function sockets(t, accept = () => true) {
  const originalWebSocket = globalThis.WebSocket;
  const originalLocation = globalThis.location;
  const originalWindow = globalThis.window;
  const network = globalThis.window = new EventTarget();
  const opened = [];
  globalThis.WebSocket = class extends EventTarget {
    static CONNECTING = 0;
    static OPEN = 1;
    readyState = 1;
    sent = [];
    constructor(_url, protocols) {
      super();
      this.protocols = protocols;
      opened.push(this);
      queueMicrotask(() => {
        if (this.readyState === 1) this.dispatchEvent(new Event(accept() ? "open" : "error"));
      });
    }
    send(frame) { this.sent.push(frame); }
    receive(data) { this.dispatchEvent(new MessageEvent("message", {data})); }
    close() { this.readyState = 3; }
  };
  globalThis.location = { protocol: "http:", host: "127.0.0.1:8787" };
  const mux = new MuxClient();
  t.after(() => {
    mux.close();
    globalThis.WebSocket = originalWebSocket;
    globalThis.location = originalLocation;
    if (originalWindow === undefined) delete globalThis.window;
    else globalThis.window = originalWindow;
  });
  return {mux, opened, network};
}

async function seeded(t) {
  const {mux, opened, network} = sockets(t);
  mux.bootstrapIdentity = async () => ({deviceId:"1".repeat(32),hostEpoch:"a".repeat(32)});
  await mux.connect();
  return {mux, opened, network};
}

test("an open launcher socket sends workspace and model reads before mounting", async t => {
  const {mux, opened} = sockets(t);
  const controller = new WorkbenchController(mux);
  const deviceId = "1".repeat(32), hostEpoch = "a".repeat(32);
  mux.seedIdentity({deviceId, hostEpoch});
  const subprotocol = `rsi-mux-v2.${deviceId}.${hostEpoch}`;
  const socket = new WebSocket("ws://localhost/api/v2/mux", [subprotocol]);
  const ready = controller.initialize({socket, subprotocol});
  try {
    assert.equal(opened.length, 1);
    for (const route of ["/workspace/observe/", "/models/list/"]) {
      assert.equal(socket.sent.filter(frame => frame.includes(route)).length, 1, route);
    }
  } finally {
    controller.dispose();
  }
  await ready;
});

test("without WebSocket the workbench can still read the catalog over HTTP", async t => {
  const {mux} = sockets(t);
  globalThis.WebSocket = undefined;
  mux.seedIdentity({deviceId:"1".repeat(32),hostEpoch:"a".repeat(32)});
  const controller = new WorkbenchController(mux);
  t.after(() => controller.dispose());
  const paths = [];
  t.mock.method(globalThis, "fetch", async path => {
    paths.push(path);
    if (path.includes("/workspace/list/")) return Response.json({records:[], next:null});
    if (path.includes("/navigation/query/")) return Response.json({entries:[], next:null});
    if (path.includes("/models/list/")) return Response.json({models:[], has_more:false});
    return Response.json(null);
  });
  await controller.initialize();
  assert.equal(mux.connected, false);
  assert.ok(paths.some(path => path.includes("/workspace/list/")));
  assert.equal(controller.setup.store.getSnapshot().catalogLoaded, true);
});

test("closing during connection setup does not start fallback catalog reads", async t => {
  const {mux} = sockets(t);
  const controller = new WorkbenchController(mux);
  const reads = [];
  mux.connect = async () => { throw Error("socket unavailable"); };
  mux.call = async path => { reads.push(path); throw Error(path); };
  const ready = controller.initialize();
  controller.dispose();
  await ready;
  assert.deepEqual(reads, []);
});

for (const state of [0, 1]) {
  test(`the workbench adopts the ${state ? "open" : "opening"} launch socket once`, async t => {
    const {mux, opened} = sockets(t);
    const deviceId = "1".repeat(32), hostEpoch = "a".repeat(32);
    mux.seedIdentity({deviceId, hostEpoch});
    const subprotocol = `rsi-mux-v2.${deviceId}.${hostEpoch}`;
    const socket = new WebSocket("ws://localhost/api/v2/mux", [subprotocol]);
    socket.readyState = state;
    const ready = mux.connect({subprotocol, socket});
    if (!state) {
      await new Promise(setImmediate);
      assert.equal(mux.connected, false);
      socket.readyState = 1;
      socket.dispatchEvent(new Event("open"));
    }
    await ready;
    assert.equal(opened.length, 1);
    assert.equal(mux.connected, true);
    assert.equal(getEventListeners(socket, "open").length, 0);
    mux.close();
    assert.equal(socket.readyState, 3);
    await mux.connect();
    assert.equal(opened.length, 2);
    assert.deepEqual(opened[1].protocols, [subprotocol]);
  });
}

test("close releases an opening socket immediately and a new connection owns its own handshake", async t => {
  const {mux, opened, network} = sockets(t);
  const deviceId = "1".repeat(32), hostEpoch = "a".repeat(32);
  mux.seedIdentity({deviceId, hostEpoch});
  const subprotocol = `rsi-mux-v2.${deviceId}.${hostEpoch}`;
  const socket = new WebSocket("ws://localhost/api/v2/mux", [subprotocol]);
  socket.readyState = 0;
  const state = [];
  mux.onStatusChange(connected => state.push(connected));
  const first = mux.connect({subprotocol, socket});
  const joined = mux.connect();
  mux.close();
  assert.equal(socket.readyState, 3);
  for (const name of ["open", "error"]) assert.equal(getEventListeners(socket, name).length, 0);
  const next = mux.connect();
  socket.dispatchEvent(new Event("open"));
  socket.dispatchEvent(new Event("error"));
  await Promise.all([first, joined, next]);
  assert.equal(opened.length, 2);
  assert.deepEqual(state, [true]);
  assert.equal(mux.connected, true);
  assert.equal(mux.hostEpoch, hostEpoch);
  assert.equal(getEventListeners(network, "online").length, 0);
});

test("close cancels an in-flight identity read without starting a socket or retry", async t => {
  const {mux, opened, network} = sockets(t);
  let pending;
  t.mock.method(globalThis, "fetch", (_url, {signal}) => {
    pending = signal;
    return new Promise((_resolve, reject) => {
      signal?.addEventListener("abort", () => reject(signal.reason));
    });
  });
  const first = mux.connect();
  mux.close();
  assert.equal(pending?.aborted, true);
  await first;
  assert.equal(opened.length, 0);
  assert.equal(getEventListeners(network, "online").length, 0);
});

test("a stale launch socket is closed and a failed one is replaced", async t => {
  const {mux, opened} = sockets(t);
  const deviceId = "1".repeat(32), hostEpoch = "a".repeat(32);
  mux.seedIdentity({deviceId, hostEpoch});
  const expected = `rsi-mux-v2.${deviceId}.${hostEpoch}`;
  const stale = `rsi-mux-v2.${deviceId}.${"b".repeat(32)}`;
  const socket = new WebSocket("ws://localhost/api/v2/mux", [stale]);
  await mux.connect({subprotocol:stale, socket});
  assert.equal(socket.readyState, 3);
  assert.deepEqual(opened[1].protocols, [expected]);
  mux.close();
  await mux.connect({subprotocol:expected, socket:opened[1]});
  assert.deepEqual(opened[2].protocols, [expected]);
});

test("the local connection time belongs to the current open socket only", async t => {
  let clock = 20_000;
  t.mock.method(Date, "now", () => clock);
  const {mux, opened} = await seeded(t);
  assert.equal(mux.connectedSince, clock);
  clock += 15_000;
  opened[0].readyState = 2;
  assert.equal(mux.connectedSince, undefined);
  await mux.connect();
  assert.equal(mux.connectedSince, clock);
  opened[0].dispatchEvent(new Event("close"));
  assert.equal(mux.connectedSince, clock);
  mux.close();
  assert.equal(mux.connectedSince, undefined);
});

test("a delayed socket close and buffered messages cannot reach operations after reconnect", async t => {
  const {mux, opened} = await seeded(t);
  const [old] = opened;
  const events = [];
  const mutation = mux.call("/save/mutation").catch(error => error.kind);
  const read = mux.call("/read").catch(error => error.kind);
  old.readyState = 2;
  await mux.connect();
  const current = mux.call("/read").catch(error => error.kind);
  const stop = mux.subscribe("/observe", {}, {
    onItem: item => { events.push(item); },
    onError: error => { events.push(error.kind); },
  });
  const pending = mux.call("/read").catch(error => error.kind);
  old.receive('81:3\n"stale"');
  old.receive('85:4\n"stale"');
  old.dispatchEvent(new Event("close"));
  opened[1].receive('81:3\n"current"');
  opened[1].receive('85:4\n"current"');
  opened[1].receive('81:5\n"survived"');
  stop();
  assert.deepEqual(await Promise.all([mutation, read, current, pending]),
    ["outcome_unknown", "disconnected", "current", "survived"]);
  assert.deepEqual(events, ["current"]);
  assert.deepEqual(opened[1].sent.slice(3), ["07:4\n"]);
});

test("misrouted Session projections, jobs, terminal openings and stops retire only their own stream", async t => {
  const {mux, opened:[ws]} = await seeded(t);
  const received = [];
  const controller = {
    mux,
    observeCommandRevision(id) { received.push(id); },
    observeAgentTerminals(id) { received.push(id); },
  };
  const active = observeSession(controller, "active");
  active.setScope("published");
  const sample = {source:"projections", body:{cursor:{kind:"durable", control_seq:7, fact_seq:3}, entries:[]}};
  const emit = (id, frame) => ws.receive(`85:${id}\n${JSON.stringify(frame)}`);
  const frames = [
    sample,
    {source:"background_jobs", body:[{status:"running", id:"foreign"}]},
    {source:"agent_terminals", body:[{key:"foreign"}]},
    {source:"projections", stopped:true},
  ];
  for (const [i, frame] of frames.entries()) {
    const other = observeSession(controller, "other");
    other.setScope("published");
    emit(i+2, {target:"active", ...frame});
    assert.equal(ws.sent.at(-1), `07:${i+2}\n`);
    assert.match(other.jobs.getSnapshot()?.error, /target mismatch/);
    other.dispose();
  }
  emit(1, {target:"active", ...sample});
  assert.deepEqual(received, ["active"]);
  active.dispose();
});

test("failed sends leave no abort listener, operation or subscription", async t => {
  const {mux, opened:[ws]} = await seeded(t);
  const signal = new AbortController().signal;
  let notified = 0;
  const cycle = {};
  cycle.self = cycle;
  await assert.rejects(mux.call("/read", cycle, signal), TypeError);
  ws.send = () => { throw Error("send failed"); };
  assert.throws(() => mux.subscribe("/observe", {}, {
    onItem: () => {}, onError: () => { notified++; },
  }), /send failed/);
  const listeners = getEventListeners(signal, "abort").length;
  ws.dispatchEvent(new Event("close"));
  assert.deepEqual({listeners, notified}, {listeners:0, notified:0});
});

test("late fragments allocate no attachment for an aborted call or stopped stream", async t => {
  const {mux, opened:[ws]} = await seeded(t);
  const controller = new AbortController();
  const call = mux.callRaw("/read", {}, controller.signal);
  ws.receive('81:1:65537\n"file"');
  controller.abort();
  await assert.rejects(call, /aborted/);
  const stop = mux.subscribe("/observe", {}, {onItem: () => assert.fail("stopped")});
  ws.receive('90:85:2:65537\n{"page":');
  stop();
  const Bytes = Uint8Array;
  let large = 0;
  globalThis.Uint8Array = new Proxy(Bytes, {
    construct(target, args) {
      if (args[0] === 65537) large++;
      return Reflect.construct(target, args);
    },
  });
  try {
    ws.receive('92:2\n1}');
    for (const id of [1, 2]) ws.receive(Bytes.of(0x8a, 0, 0, 0, id, 42).buffer);
  } finally {
    globalThis.Uint8Array = Bytes;
  }
  assert.equal(large, 0);
});

test("a slow sink gets ordered binary items and one end after the last sink completes", async t => {
  const {mux, opened:[ws]} = await seeded(t);
  const first = Promise.withResolvers();
  const trace = [];
  mux.subscribe("/output", {}, {
    onItem(i, bytes) {
      trace.push([i, ...bytes]);
      if (i === 1) return first.promise;
    },
    onEnd() { trace.push("end"); },
  });
  ws.receive("84:1\n");
  ws.receive("85:1:2\n1");
  ws.receive(Uint8Array.of(0x8a, 0, 0, 0, 1, 17, 33).buffer);
  ws.receive("85:1:1\n2");
  ws.receive(Uint8Array.of(0x8a, 0, 0, 0, 1, 255).buffer);
  ws.receive("88:1\n");
  assert.deepEqual(trace, [[1, 17, 33]]);
  first.resolve();
  await new Promise(setImmediate);
  assert.deepEqual(trace, [[1, 17, 33], [2, 255], "end"]);
});

test("a stopped or failed sink discards queued data without delivering another terminal callback", async t => {
  const {mux, opened:[ws]} = await seeded(t);
  for (const mode of ["stop", "fail", "domain"]) {
    const trace = [];
    const first = Promise.withResolvers();
    const stop = mux.subscribe("/stream", {}, {
      onItem(i) { trace.push(i); if (i === 1) return first.promise; },
      onEnd() { trace.push("end"); },
      onError(error) { trace.push(error.kind); },
    });
    const id = ws.sent.at(-1).split(":")[1];
    ws.receive("85:" + id + "\n1");
    ws.receive("85:" + id + "\n2");
    if (mode === "stop") stop();
    else ws.receive("86:" + id + "\n{}");
    assert.deepEqual(trace, [1]);
    if (mode === "fail") first.reject(Error("sink failed"));
    else first.resolve();
    await new Promise(setImmediate);
    assert.deepEqual(trace, mode === "stop" ? [1] : mode === "fail" ? [1, "api"] : [1, 2, "domain"]);
  }
  assert.equal(ws.sent.filter(frame => frame.startsWith("07:")).length, 1);
});

test("end-handler errors reach the sink once, including after a delayed item", async t => {
  const {mux, opened:[ws]} = await seeded(t);
  for (const delayed of [false, true]) {
    const failures = [];
    mux.subscribe("/stream", {}, {
      onItem() { if (delayed) return Promise.resolve(); },
      onEnd() { if (delayed) return Promise.reject(Error("end")); throw Error("end"); },
      onError(error) { failures.push(error.message); },
    });
    const id = ws.sent.at(-1).split(":")[1];
    ws.receive("85:" + id + "\n{}");
    ws.receive("88:" + id + "\n");
    await new Promise(setImmediate);
    assert.deepEqual(failures, ["end"]);
  }
});

test("network return wakes one pending retry and cannot reopen a closed mux", async t => {
  t.mock.timers.enable({apis:["setTimeout"]});
  const {mux, opened, network} = await seeded(t);
  const drop = () => {
    const ws = opened.at(-1);
    ws.close();
    ws.dispatchEvent(new Event("close"));
  };
  const online = () => network.dispatchEvent(new Event("online"));
  assert.equal(getEventListeners(network, "online").length, 0);
  drop();
  online();
  await new Promise(setImmediate);
  assert.equal(opened.length, 2);
  assert.equal(getEventListeners(network, "online").length, 0);
  t.mock.timers.tick(1_000);
  assert.equal(opened.length, 2);

  drop();
  t.mock.timers.tick(500);
  await new Promise(setImmediate);
  assert.equal(opened.length, 3);
  assert.equal(getEventListeners(network, "online").length, 0);

  drop();
  mux.close();
  online();
  t.mock.timers.tick(30_000);
  await new Promise(setImmediate);
  assert.equal(opened.length, 3);
  assert.equal(getEventListeners(network, "online").length, 0);
});

test("a reconnect reuses the document device and refreshes only a rejected epoch", async t => {
  const {mux, opened} = sockets(t, () => opened.length !== 3);
  const deviceId = "1".repeat(32);
  const hostEpoch = "a".repeat(32);
  const next = "b".repeat(32);
  const calls = [];
  t.mock.method(globalThis, "fetch", async (url, {headers}) => {
    calls.push([url, headers["x-rsi-expected-device"]]);
    return Response.json({wire_version:2, host_epoch:next});
  });
  mux.seedIdentity({deviceId, hostEpoch});
  await mux.connect();
  mux.close();
  await mux.connect();
  mux.close();
  await assert.rejects(mux.connect(), /handshake/);
  assert.deepEqual(calls, []);
  assert.deepEqual(opened.map(ws => ws.protocols[0]), Array(3).fill(`rsi-mux-v2.${deviceId}.${hostEpoch}`));
  await mux.connect();
  assert.deepEqual(calls, [["/api/v2/rsi-api-protocol/6/connection/describe/1/read", deviceId]]);
  assert.deepEqual(opened.at(-1).protocols, [`rsi-mux-v2.${deviceId}.${next}`]);
});

test("a replaced cookie cannot rebind the workbench on fallback, epoch refresh or retry", async t => {
  t.mock.timers.enable({apis:["setTimeout"]});
  const {mux, opened, network} = sockets(t, () => false);
  const deviceId = "1".repeat(32);
  const hostEpoch = "a".repeat(32);
  mux.seedIdentity({deviceId, hostEpoch});
  const calls = [];
  const status = [];
  mux.onStatusChange((...args) => status.push(args));
  t.mock.method(globalThis, "fetch", async (url, {headers}) => {
    calls.push([url, headers["x-rsi-expected-device"]]);
    return Response.json({code:"unauthorized"}, {status:401});
  });
  await assert.rejects(mux.call("/setup/mutation"), {kind:"unauthorized"});
  await assert.rejects(mux.connect(), /handshake/);
  await assert.rejects(mux.connect(), {kind:"unauthorized"});
  assert.equal(getEventListeners(network, "online").length, 0);
  t.mock.timers.tick(30_000);
  assert.deepEqual(status, [[false, true]]);
  assert.equal(opened.length, 1);
  assert.equal(mux.deviceId, deviceId);
  assert.deepEqual(calls, [
    ["/setup/mutation", deviceId],
    ["/api/v2/rsi-api-protocol/6/connection/describe/1/read", deviceId],
  ]);
});

test("the caller retry supplies the accepted epoch even if the Host changed after discovery", async t => {
  const device = "f".repeat(32);
  const epochs = ["a".repeat(32), "b".repeat(32)];
  const mux = new MuxClient();
  const seen = [];
  t.mock.method(globalThis, "fetch", async (url, init) => {
    if (url.includes("describe")) return Response.json({wire_version:2,endpoint_id:device,host_epoch:epochs[seen.length]});
    const epoch = init.headers["x-rsi-host-epoch"];
    seen.push(epoch);
    if (epoch === epochs[0]) return Response.json({code:"epoch_stale"}, {status:409});
    return Response.json({kind:"device", device_id:device});
  });
  assert.deepEqual(await mux.bootstrapIdentity(), {deviceId:device, hostEpoch:epochs[1]});
  assert.deepEqual(seen, epochs);
});

test("the mux never negotiates an alias, local caller or malformed connection identity", async () => {
  const id = "c".repeat(32);
  const valid = {wire_version:2, endpoint_id:id, host_epoch:id};
  for (const caller of [
    {id}, {principal:{kind:"device",id}}, {caller:{kind:"device",device_id:id}},
    {kind:"local",device_id:id}, {kind:"device",device_id:[id]}, {kind:"device",device_id:"bad"},
  ]) {
    const mux = new MuxClient();
    mux.httpCall = async path => path.includes("describe") ? valid : caller;
    await assert.rejects(mux.bootstrapIdentity(), /device/);
    assert.equal(mux.deviceId, null);
  }
  for (const desc of [{...valid,wire_version:1}, {...valid,host_epoch:[id]}, {...valid,host_epoch:""}]) {
    const mux = new MuxClient();
    mux.httpCall = async () => desc;
    await assert.rejects(mux.ensureHostEpoch(), /host_epoch/);
  }
});
