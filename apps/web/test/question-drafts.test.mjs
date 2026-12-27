import assert from "node:assert/strict";
import test from "node:test";
import {questionDrafts} from "../src/models/question-drafts.ts";

test("ordinary question drafts survive reload, expire with their Host and never return after sign out", () => {
  const before = Object.getOwnPropertyDescriptor(globalThis,"sessionStorage");
  const data = new Map();
  Object.defineProperty(globalThis,"sessionStorage",{configurable:true,value:{
    get length(){ return data.size; },key:i=>[...data.keys()][i],
    getItem:k=>data.get(k),setItem:(k,v)=>data.set(k,v),removeItem:k=>data.delete(k),
  }});
  try {
    const mux = {deviceId:"one",hostEpoch:"epoch"};
    const a = questionDrafts(mux);
    const q = {id:"id",turn_id:"turn",questions:[{},{}]};
    const review = {...q,review:{binding:"sensitive"}};
    a.reconcile("a",[q]);
    a.save("a",review,0,["closed",""]);
    assert.equal(data.size,0);
    a.save("a",q,0,["",""],[[0,2],[]]);
    assert.deepEqual(questionDrafts(mux).restore("a",q).selected,[[0,2],[]]);
    const forged = JSON.parse(data.get("rsi.questions.v1/a"));
    forged.drafts[0].selected[0] = "0,1";
    data.set("rsi.questions.v1/a",JSON.stringify(forged));
    assert.equal(questionDrafts(mux).restore("a",q),undefined);
    a.save("a",q,1,["Teal","  Quiet · 柔和  "]);
    const b = questionDrafts(mux);
    assert.equal(b.restore("a",q).page,1);
    assert.deepEqual(b.restore("a",q).answers,["Teal","  Quiet · 柔和  "]);
    assert.equal(b.restore("b",q),undefined);
    assert.equal(b.restore("a",review),undefined);
    b.save("b",q,0,["Blue",""]);
    a.reconcile("a",[]);
    assert.equal(b.restore("a",q),undefined);
    assert.equal(b.restore("b",q).answers[0],"Blue");
    b.save("b",q,0,["",""]);
    assert.equal(data.size,0);
    a.save("a",q,0,["Red",""]);
    assert.equal(questionDrafts({...mux,hostEpoch:"new"}).restore("a",q),undefined);
    assert.equal(data.size,0);
    const next = {...q,turn_id:"next"};
    a.save("a",next,0,["Fresh",""]);
    a.settled("a",q);
    assert.equal(a.restore("a",next).answers[0],"Fresh");
    a.signOut();
    a.save("a",q,0,["late pagehide",""]);
    assert.equal(data.size,0);
  } finally {
    if (before) Object.defineProperty(globalThis,"sessionStorage",before);
    else delete globalThis.sessionStorage;
  }
});
