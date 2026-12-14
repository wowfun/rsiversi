import assert from "node:assert/strict";
import test from "node:test";

let output;
globalThis.self = {postMessage: result => { output = result; }};
await import("../workers/mcp-import.js");

const toml = text => new File([text], "config.toml");
const json = data => new File([JSON.stringify(data)], ".claude.json");
const url = "https://tools.example/mcp";
const remote = {type: "streamable-http", url, headers: {Authorization: "private"}};

async function review(...files) {
  output = undefined;
  await self.onmessage({data: files});
  return output;
}

test("MCP files expose only remote fields and selection hints to the review", async () => {
  assert.deepEqual(await review(toml([
    "[mcp_servers.build]",
    'url = "' + url + '"',
    'bearer_token_env_var = "private"',
    "enabled = false",
    "[mcp_servers.build.http_headers]",
    'Authorization = "private"',
    "[mcp_servers.cloud]",
    'environment_id = "other"',
    'url = "' + url + '"',
    "[mcp_servers.local]",
    'command = "private"',
    'url = "' + url + '"',
  ].join("\n")), json({
    mcpServers: {Build: remote, local: {command:"private"}, legacy:{type:"sse",url}, missing:{url}},
    projects: {"/private/path":{mcpServers:{build:remote},disabledMcpServers:["build"]}},
  })), {
    candidates: [
      {id:"build",url,codex:true,disabled:true,project:false},
      {id:"Build",url,codex:false,disabled:false,project:false},
      {id:"build",url,codex:false,disabled:true,project:true},
    ],
    skipped:true,unreadable:false,
  });
});

test("MCP rejects unsafe addresses and identities, retaining good entries and distinguishing invalid files", async () => {
  const mcpServers = {"a b":remote,["a".repeat(65)]:remote};
  for (const [index, value] of [url+"#", "file:///etc", "https://id:pw@example/", "bad",
    url+"/\x24{TOKEN}", url+"\\path",url+"漢".repeat(1360),url+"a".repeat(4096)].entries()) {
    mcpServers[index] = {...remote, url:value};
  }
  const empty = {candidates:[],skipped:false,unreadable:false};
  assert.deepEqual(await review(json({}),toml("")),empty);
  assert.deepEqual(await review(json({mcpServers})), {...empty,skipped:true});
  const result = await review(toml("[private"),new File([Uint8Array.of(255)],"a.json"),
    json({mcpServers:{discard:remote}, projects:{bad:null}}),json({mcpServers:{ok:remote}}));
  assert.deepEqual(result,{...empty,unreadable:true,candidates:[
    {id:"ok",url,codex:false,disabled:false,project:false},
  ]});
});

test("MCP rejects a large selection before reads and never returns a partial oversized review", async () => {
  const full = {error:"limit"};
  assert.deepEqual(await review(...Array(65).fill(json({}))),full);
  assert.deepEqual(await review({size:16*1024*1024},json({})),full);
  const many = json({mcpServers:Object.fromEntries(Array.from({length:1024},(_,i) => ["s"+i,remote]))});
  assert.equal((await review(many)).candidates.length,1024);
  assert.deepEqual(await review(json({mcpServers:{first:remote}}),many),full);
});
