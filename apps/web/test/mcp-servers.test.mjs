import assert from "node:assert/strict";
import test from "node:test";
import { MuxCallError } from "../src/kernel/mux-client.ts";
import { connectorCredential, probeServer, refreshServers, saveServers } from "../src/models/mcp-servers.ts";

const version = {scope_id:"scope",revision:1};
const change = {action:"upsert", server:{id:"saved"}, secrets:{bearer:"private marker"}};
const saved = {version:{scope_id:"scope",revision:2},servers:[{id:"saved"}]};
const signal = new AbortController().signal;

test("an unconfirmed connector removal never reports success or replays the request", async () => {
  const reference = {owner:"rsi.mcp",slot:"notes"};
  const target = {server:"notes",reference};
  const server = {id:target.server,transport:{credential:reference}};
  const calls = [];
  const remove = reply => connectorCredential({async call(path,body) {
    calls.push(body);
    assert.match(path,/\/credential-unset\/1\/mutation$/);
    return reply;
  }}, "credential-unset", server, signal);
  for (const reply of [
    {target, removed:null}, {target:{...target,server:"other"},removed:true},
    {target:{...target,reference:{...reference,owner:"other"}},removed:true},
  ]) await assert.rejects(remove(reply), {kind:"outcome_unknown"});
  assert.equal((await remove({target,removed:false})).removed,false);
  assert.deepEqual(calls,Array(4).fill(target));
});

test("probe and refresh use only the requested connection's verified tool list", async () => {
  const credential = {owner:"rsi.mcp",slot:"notes"};
  const server = {id:"notes", transport:{kind:"streamable_http",credential}};
  const observed = {id:"notes",transport:"http",credential,enabled:true,ready:true,tools:[{name:"draft"}]};
  const status = {settings_pending:false,servers:[{...observed,id:"other"}, observed]};
  const response = {server:"notes",error:null,status};
  const refresh = reply => refreshServers({async call(path,request) {
    assert.match(path,/\/refresh\/2\/mutation$/);
    assert.deepEqual(request, {server:"notes"});
    return reply;
  }}, server, version, signal);
  const probe = result => probeServer({async call(path,request) {
    assert.match(path,/\/probe\/1\/mutation$/);
    assert.deepEqual(request,{id:server.id,expected:version});
    return {state:"passed",server:result};
  }}, server, version, signal);
  assert.deepEqual(await probe(observed),observed);
  assert.deepEqual(await refresh(response), {status,observed});
  for (const patch of [{server:"other"}, {error:"failed"}, {status:{servers:[]}}]) {
    assert.equal(await refresh({...response,...patch}),undefined);
  }
  for (const patch of [{id:"other"},{enabled:false},{ready:false},{transport:"stdio"},
    {credential:null},{credential:{...credential,slot:"another"}},{tools:null}]) {
    assert.equal(await probe({...observed,...patch}),undefined);
    assert.equal(await refresh({...response,status:{...status,servers:[{...observed,...patch}]}}),undefined);
  }
  const list = {async call(path,request) {
    assert.deepEqual(request,{server:null});
    return {...response,server:null};
  }};
  assert.deepEqual(await refreshServers(list,null,version,signal),{status});
});

test("refresh of a reviewed command carries the version and reports a changed catalog without retry", async () => {
  const requests = [];
  const mux = {async call(path,body) {
    requests.push(body);
    return {server:body.server,error:"catalog_changed"};
  }};
  const target = {id:"notes",transport:{kind:"stdio"}};
  const result = await refreshServers(mux,target,version,signal);
  assert.deepEqual(requests,[{server:target.id,expected:version}]);
  assert.equal(result,"changed");
});

test("a lost MCP credential save reconciles by one authorized read without resending the secret", async ()=>{
  const calls = [];
  const mux = {async call(path,body) {
    calls.push([path,body]);
    if (path.endsWith("/save/1/mutation")) throw new MuxCallError("outcome_unknown","lost");
    return saved;
  }};
  assert.deepEqual(await saveServers(mux,version,change,signal),{state:"reconciled",saved,retained:false});
  assert.equal(calls.length,2);
  assert.deepEqual(calls[0][1],{expected:version,change});
  assert.match(calls[1][0],/mcp-configuration\/read\/1\/read$/);
  assert.deepEqual(calls[1][1],{});
});

test("a conflict preserves the draft, while pending reload adopts the saved definitions", async ()=>{
  const error = new MuxCallError("domain","conflict");
  let calls = 0;
  const mux = {async call() {
    if (++calls === 1) throw error;
    return {saved, credentials_retained:true, convergence:{state:"pending_reload"}};
  }};
  await assert.rejects(saveServers(mux,version,change,signal),error);
  assert.equal(calls,1);
  assert.deepEqual(await saveServers(mux,version,change,signal),{state:"pending_reload",saved,retained:true});
});

test("a lost reviewed import is reconciled once and never duplicates selected servers", async () => {
  const calls = [];
  const servers = [{ id:"codex-tools", enabled:false, tools:[] }];
  const mux = { async call(path, body) {
    calls.push({path,body});
    if (path.endsWith("/save/1/mutation")) throw new MuxCallError("outcome_unknown", "lost");
    return {...saved, servers};
  }};
  const result = await saveServers(mux,version,{action:"import",servers},signal);
  assert.equal(result.state,"reconciled");
  assert.deepEqual(result.saved.servers,servers);
  assert.equal(calls.length,2);
  assert.deepEqual(calls[0].body,{expected:version,change:{action:"import",servers}});
  assert.match(calls[1].path,/mcp-configuration\/read\/1\/read$/);
});
