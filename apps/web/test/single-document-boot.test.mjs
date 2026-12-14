import assert from "node:assert/strict";
import test from "node:test";
import { MuxClient } from "../src/kernel/mux-client.ts";

test("MuxClient.seedIdentity skips connection/describe and connection/caller on initial connect and renegotiates on reconnect", async () => {
  const originalFetch = globalThis.fetch;
  const originalWebSocket = globalThis.WebSocket;
  const originalLocation = globalThis.location;

  const fetchCalls = [];
  const wsSubprotocols = [];

  class FakeWebSocket {
    static OPEN = 1;
    readyState = 0;
    binaryType = "";
    #listeners = new Map();
    constructor(url, protocols) {
      this.url = url;
      wsSubprotocols.push(protocols);
      queueMicrotask(() => {
        this.readyState = FakeWebSocket.OPEN;
        this.#emit("open", {});
      });
    }
    addEventListener(type, fn) {
      let set = this.#listeners.get(type);
      if (!set) {
        set = new Set();
        this.#listeners.set(type, set);
      }
      set.add(fn);
    }
    removeEventListener(type, fn) {
      this.#listeners.get(type)?.delete(fn);
    }
    #emit(type, ev) {
      for (const fn of this.#listeners.get(type) ?? []) fn(ev);
    }
    close() {
      this.readyState = 3;
      this.#emit("close", {});
    }
    send() {}
  }

  globalThis.location = { protocol: "http:", host: "127.0.0.1:8787" };
  globalThis.WebSocket = FakeWebSocket;
  const originalEpoch = "a".repeat(32);
  const nextEpoch = "b".repeat(32);
  const seedDevice = "1".repeat(32);
  const actualDevice = "2".repeat(32);
  let current = originalEpoch;
  globalThis.fetch = async (url, init) => {
    const epoch = init.headers["x-rsi-host-epoch"];
    if (String(url).includes("connection/describe")) {
      fetchCalls.push("describe");
      return Response.json({ wire_version:2, endpoint_id:"3".repeat(32), host_epoch:current });
    }
    if (String(url).includes("connection/caller")) {
      fetchCalls.push(epoch === current ? "caller" : "stale");
      if (epoch !== current) return Response.json({code:"epoch_stale"}, {status:409});
      return Response.json({kind:"device", device_id:actualDevice});
    }
    throw new Error(`Unexpected fetch: ${url}`);
  };

  const mux = new MuxClient();
  try {
    mux.seedIdentity({deviceId:seedDevice, hostEpoch:originalEpoch});
    await mux.connect();
    assert.deepEqual(fetchCalls, []);
    assert.deepEqual(wsSubprotocols, [[`rsi-mux-v2.${seedDevice}.${originalEpoch}`]]);

    mux.close();
    await mux.connect();
    assert.deepEqual(fetchCalls.splice(0), ["caller"]);
    assert.deepEqual(wsSubprotocols[1], [`rsi-mux-v2.${actualDevice}.${originalEpoch}`]);

    mux.close();
    current = nextEpoch;
    await mux.connect();
    assert.deepEqual(fetchCalls, ["stale", "describe", "caller"]);
    assert.deepEqual(wsSubprotocols[2], [`rsi-mux-v2.${actualDevice}.${nextEpoch}`]);
  } finally {
    mux.close();
    globalThis.fetch = originalFetch;
    globalThis.WebSocket = originalWebSocket;
    globalThis.location = originalLocation;
  }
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
