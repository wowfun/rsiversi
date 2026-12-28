import test from "node:test";
import assert from "node:assert/strict";
import {AttentionStore, attentionDisplay} from "../src/models/attention-store.ts";
import {MuxCallError} from "../src/kernel/mux-client.ts";

import { NAVIGATION_API } from "../src/kernel/wire-contracts.ts";

const path = `/api/v2/${NAVIGATION_API}/attention/`;
const position = {conversation:{kind:"native", id:"s"}, epoch:"0", sequence:"9"};
const entry = {position, status:"unread", reading:{manual:false, unseen:true, failed:false}, targets:[]};
const page = {host_epoch:"live", entries:[entry], truncated:false};

test("waiting questions, approvals, unread work and running children share precise labels", () => {
  const question = attentionDisplay({...entry, status:"waiting", waiting_kind:"question", running_subagents:2});
  assert.equal(question.label, "Waiting for answer · 2 subagents running · Unread");
  assert.equal(question.pill, "Answer");
  assert.equal(question.dot, "warning");
  const approval = attentionDisplay({...entry, status:"waiting", waiting_kind:"approval"});
  assert.equal(approval.pill, "Approval");
  assert.match(approval.label, /Waiting for approval/);
  assert.match(attentionDisplay({...entry,status:"running",running_subagents:1}).label,/1 subagent running/);
  assert.equal(attentionDisplay({...entry,reading:{...entry.reading, failed:true}}).dot,"error");
});

function harness() {
  const writes = [];
  let handler, stops = 0;
  const mux = {
    connected:true, hostEpoch:"live",
    subscribe(route, payload, callbacks) {
      assert.equal(route, path + "follow/1/stream");
      assert.equal(payload, null);
      handler = callbacks;
      return () => { stops++; };
    },
    async call(route, request) {
      if (route === path + "read/1/read") return page;
      assert.equal(route, path + "mark/1/mutation");
      writes.push(request);
      return request.position;
    },
  };
  const errors = [];
  const attention = new AttentionStore(mux, error => errors.push(error));
  attention.connect();
  return {mux, attention, writes, errors, get stops() { return stops; }, get stream() { return handler; }};
}

test("reading state belongs to full Host replacements and never to a mark receipt", async () => {
  const {attention, stream, writes} = harness();
  assert.equal(attention.action("s"), undefined);
  stream.onItem({...page, entries:[]});
  const unread = attention.action("s");
  assert.deepEqual(unread, {action:"unread", host_epoch:"live", position:{...position, sequence:"0"}});
  await attention.mark(unread);
  assert.equal(attention.get("s"), undefined);
  stream.onItem({...page, entries:[{...entry, reading:{...entry.reading, manual:true}}]});
  assert.equal(attention.action("s").action, "read");
  await attention.acknowledge("s", 8);
  assert.equal(writes.length, 1);
  await attention.acknowledge("s", 9);
  await attention.acknowledge("s", 10);
  assert.equal(attention.get("s").reading.manual, true);
  await attention.mark(attention.action("s"));
  assert.deepEqual(writes.slice(1), ["acknowledge","read"].map(action => ({action,host_epoch:"live",position})));
  stream.onItem({...page, entries:[], truncated:true});
  assert.equal(attention.action("s"), undefined);
  assert.equal(attention.get("s"), undefined);
});

test("host generation, source kind, lossless position and subscription lifetime fence every update", async () => {
  const h = harness();
  const {attention, stream} = h;
  stream.onItem({...page, entries:[{...entry, position:{conversation:{kind:"external",id:"s"}, epoch:"1", sequence:"8"}},entry]});
  const request = attention.action("s");
  assert.deepEqual(request.position, position);
  attention.disconnect();
  attention.disconnect();
  assert.equal(h.stops, 1);
  assert.equal(attention.get("s"), undefined);
  h.mux.hostEpoch = "other";
  attention.connect();
  stream.onItem(page);
  assert.equal(attention.action("s"), undefined);
  await assert.rejects(attention.mark(request), {kind:"api"});
  assert.equal(h.writes.length, 0);
  h.stream.onItem({...page, host_epoch:"other", entries:[{...entry,
    position:{...position, sequence:"18446744073709551615"}}]});
  await attention.acknowledge("s", Number.MAX_SAFE_INTEGER);
  assert.equal(h.writes.length, 0);
  attention.disconnect();
  assert.equal(h.stops, 2);
});

test("identity mismatch, short acknowledgement and interruption never replay a mutation", async () => {
  for (const reply of [
    {...position, conversation:{kind:"native", id:"t"}}, {...position, epoch:"1"},
    {...position, sequence:"8"}, {...position, sequence:"09"}, {...position,sequence:"18446744073709551616"}, null,
    new MuxCallError("disconnected","lost"),
  ]) {
    const h = harness();
    h.stream.onItem(page);
    h.mux.call = async (route, request) => {
      if (route.endsWith("/read")) return page;
      h.writes.push(request);
      if (reply instanceof Error) throw reply;
      return reply;
    };
    await assert.rejects(h.attention.acknowledge("s", 9), {kind:"outcome_unknown"});
    h.attention.disconnect();
    h.attention.connect();
    h.stream.onItem(page);
    await h.attention.acknowledge("s", 9);
    assert.equal(h.writes.length, 1);
    assert.equal(h.attention.action("s").action,"read");
  }
});

test("a rejected write reconciles only from the current subscription", async () => {
  const h = harness();
  h.stream.onItem(page);
  const read = Promise.withResolvers();
  h.mux.call = async route => {
    if (route.endsWith("/read")) return read.promise;
    throw new MuxCallError("api", "future position");
  };
  const write = h.attention.mark(h.attention.action("s"));
  await Promise.resolve();
  h.stream.onItem({...page,entries:[]});
  read.resolve(page);
  await assert.rejects(write, {kind:"api"});
  assert.equal(h.attention.get("s"), undefined);
});

test("missing rows on a truncated page cannot supply positions, and invalid native pages retire the stream", () => {
  const h = harness();
  h.stream.onItem({...page, truncated:true});
  assert.equal(h.attention.action("omitted"), undefined);
  assert.equal(h.attention.action("s").action, "read");
  h.stream.onItem({...page, entries:[entry, entry]});
  assert.equal(h.stops, 1);
  assert.equal(h.attention.action("s"), undefined);
});

test("a replacement carries the first human action and the visible subagent count", () => {
  const {stream, attention, errors} = harness();
  const waiting = {...entry, status:"waiting", waiting_kind:"question", running_subagents:2};
  stream.onItem({...page, entries:[waiting]});
  assert.equal(attention.get("s").waiting_kind, "question");
  assert.equal(attention.get("s").running_subagents, 2);
  stream.onItem({...page, entries:[{...waiting, waiting_kind:"approval"}]});
  assert.equal(attention.get("s").waiting_kind, "approval");
  stream.onItem(page);
  assert.equal(attention.get("s").running_subagents, undefined);
  stream.onItem({...page, entries:[{...waiting, running_subagents:65}]});
  assert.equal(attention.get("s"), undefined);
  assert.equal(errors.length, 1);
});
