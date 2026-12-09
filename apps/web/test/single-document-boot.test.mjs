import assert from "node:assert/strict";
import test from "node:test";
import { MuxClient } from "../src/kernel/mux-client.ts";

test("MuxClient.seedIdentity skips connection/describe and connection/caller on initial connect and renegotiates on reconnect", async () => {
  const originalFetch = globalThis.fetch;
  const originalWebSocket = globalThis.WebSocket;
  const originalLocation = globalThis.location;

  const fetchCalls = [];
  const wsSubprotocols = [];
  const sockets = [];

  class FakeWebSocket {
    static OPEN = 1;
    readyState = 0;
    binaryType = "";
    #listeners = new Map();
    constructor(url, protocols) {
      this.url = url;
      wsSubprotocols.push(protocols);
      sockets.push(this);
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
  const jsonResponse = payload => {
    const bytes = new TextEncoder().encode(JSON.stringify(payload));
    return {
      ok: true,
      status: 200,
      headers: new Headers({ "content-type": "application/json" }),
      arrayBuffer: async () => bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength),
      json: async () => payload,
    };
  };
  globalThis.fetch = async url => {
    fetchCalls.push(String(url));
    if (String(url).includes("connection/describe")) {
      return jsonResponse({ endpoint_id: "ep_1", host_epoch: "epoch_rotated_2" });
    }
    if (String(url).includes("connection/caller")) {
      return jsonResponse({ principal: { kind: "device", id: "dev_renegotiated" } });
    }
    throw new Error(`Unexpected fetch: ${url}`);
  };

  const mux = new MuxClient();
  try {
    mux.seedIdentity({ deviceId: "dev_seeded_1", hostEpoch: "epoch_seeded_1" });
    await mux.connect();

    assert.deepEqual(fetchCalls, [], "seeded connect must make zero pre-mux discovery POSTs");
    assert.deepEqual(wsSubprotocols, [["rsi-mux-v2.dev_seeded_1.epoch_seeded_1"]]);

    // Simulate disconnect + explicit reconnect: seeded identity is consumed once, so reconnect renegotiates.
    mux.close();
    await mux.connect();
    assert.equal(fetchCalls.length, 2, "reconnect after close must renegotiate host_epoch and caller");
    assert.match(fetchCalls[0], /connection\/describe/);
    assert.match(fetchCalls[1], /connection\/caller/);
    assert.deepEqual(wsSubprotocols[1], ["rsi-mux-v2.dev_renegotiated.epoch_rotated_2"]);
  } finally {
    mux.close();
    globalThis.fetch = originalFetch;
    globalThis.WebSocket = originalWebSocket;
    globalThis.location = originalLocation;
  }
});
