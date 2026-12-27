import test from "node:test";
import assert from "node:assert/strict";
import {createDirectoryListing} from "../src/models/directory-listing.ts";

const tick = () => new Promise(resolve => setImmediate(resolve));

test("two navigators reuse one directory watch and one page through an in-flight invalidation", async () => {
  const calls = [];
  const watches = [];
  const mux = {
    connected:true,
    call(path,request,signal) {
      const {promise,resolve} = Promise.withResolvers();
      calls.push({path,request,signal,resolve});
      return promise;
    },
  };
  const files = {
    observeEntry(path,changed) {
      const watch = {path,changed,active:true,stop(){this.active=false;}};
      watches.push(watch);
      return watch;
    },
  };
  const listing = createDirectoryListing(mux,"root","61","a",files);
  const events = [[],[]];
  const [first,second] = events.map(log => listing.subscribe(state => {
    if (!state.loading) log.push(state.entries.map(item => item.path));
  }));
  await tick();
  assert.equal(calls.length,1);
  assert.equal(watches.length,1);
  assert.equal(calls[0].request.input.path,"61");
  calls[0].resolve({body:{entries:[{path:"612f62"}],total:2}});
  await tick();
  const pending = listing.next();
  assert.equal(calls[1].request.input.offset,1);
  watches[0].changed();
  watches[0].changed();
  assert.equal(calls.length,2);
  calls[1].resolve({body:{entries:[{path:"612f63"}],total:2}});
  await pending;
  assert.equal(calls.length,3);
  assert.equal(calls[2].request.input.offset,0);
  assert.equal(first(),false);
  assert.equal(watches[0].active,true);
  assert.equal(calls[2].signal.aborted,false);
  calls[2].resolve({body:{entries:[{path:"612f64"}],total:1}});
  await tick();
  assert.deepEqual(events[0],[["612f62"],["612f62","612f63"]]);
  assert.deepEqual(events[1].at(-1),["612f64"]);
  assert.equal(second(),true);
  assert.equal(watches[0].active,false);
  assert.equal(calls[2].signal.aborted,true);
});

test("SSH listings retry a failed read without opening a Local watch", async () => {
  let attempts = 0;
  const mux = {connected:true,async call(){
    if (++attempts === 1) throw Error("unavailable");
    return {body:{entries:[],total:0}};
  }};
  const listing = createDirectoryListing(mux,"root","",null,{});
  const errors = [];
  const stop = listing.subscribe(state => { if (!state.loading) errors.push(state.error); });
  await tick();
  await listing.next();
  assert.deepEqual(errors,["unavailable",undefined]);
  assert(stop());
});
