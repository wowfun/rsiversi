import test from "node:test";
import assert from "node:assert/strict";
import {setLocale} from "../src/kernel/i18n.ts";
import {WorkbenchController} from "../src/models/session-store.ts";
import {branchable} from "../src/models/usage.ts";
import {assembleConversationTurns,projectFoldedChatItems} from "../src/features/conversation/process-folding.ts";
import {failureCopy} from "../src/features/conversation/failure-copy.ts";

test("Branch and active and inactive sidebar forks agree for all eight turn states", async t => {
  const allowed = ["completed","cancelled","failed","partial_failed","max_tokens","blocked"];
  let snapshot;
  let forks = 0;
  const controller = new WorkbenchController({
    connected:true, onStatusChange:() => () => {}, close() {}, subscribe:() => () => {},
    async call(path,{target}) {
      if (path.includes("/conversation-history/")) return {target,body:snapshot};
      return {body:[]};
    },
  });
  t.after(() => controller.dispose());
  controller.createSession = async (_, fork) => {
    forks++;
    assert.deepEqual(fork.point,{kind:"through_turn",turn_id:"latest"});
    return "child";
  };
  for (const status of [undefined,"interrupted",...allowed]) {
    const end = status && {status,code:"provider.timeout",at_ms:25};
    const expected = allowed.includes(status);
    assert.equal(branchable(end),expected);
    snapshot = {entries:[], running:!end, durable_control_seq:2, durable_seq:3,
      last_terminal_turn:end && "latest", turn_usage:{latest:{end,started:1,settled:1}}};
    const item = {sessionId:"s-"+status,workspaceId:"w"};
    const result = expected ? "child" : null;
    assert.equal(await controller.forkLatestTurn(item), result, "inactive "+status);
    await controller.selectSession(item.sessionId);
    assert.equal(await controller.forkLatestTurn(), result, "active "+status);
    assert.equal(await controller.forkThroughTurn("latest"), result, "footer "+status);
  }
  assert.equal(forks, 18);
});

test("only the settled footer owns the answer when work follows it", () => {
  const turnId = "test";
  const answer = {id:"last",role:"assistant",turnId,factSeq:3,text:"Summary",timestampMs:4500};
  const turns = assembleConversationTurns([
    {id:"prompt",role:"user",turnId,factSeq:1,text:"Go"},
    {id:"first",role:"assistant",turnId,factSeq:2,text:"Starting"},
    answer,
    {id:"tool",role:"tool",turnId,factSeq:4,toolName:"read",text:"Done"},
  ]);
  const items = running => projectFoldedChatItems(turns,
    {viewMode:"verbose",collapseTiming:"completion",foldedReplies:"all"},new Map(),
    {turnControls:true,lastTurnRunning:running});
  assert(!items(true).some(row => row.tail));
  assert.equal(items(false).at(-1).kind, "turn-tail");
  assert.deepEqual(items(false).filter(item => item.tail).map(item => item.tail.answer),[answer]);
});

test("provider failures and retries offer localized guidance without exposing unknown codes", async t => {
  t.after(() => setLocale("en"));
  for (const locale of ["en","zh-CN"]) {
    await setLocale(locale);
    const cases = "MISSING_CREDENTIAL INVALID_CREDENTIAL AUTH ACCOUNT_TOKEN_INVALID QUOTA TRANSPORT TIMEOUT STREAM_CLOSED RATE_LIMIT SERVER EMPTY_RESPONSE INVALID_TOOL_ARGUMENTS MALFORMED_RESPONSE INVALID_RESPONSE PI_AI_ERROR NO_ADAPTER UNKNOWN_MODEL MODEL_UNSUPPORTED CLIENT_UPGRADE_REQUIRED UNSUPPORTED_REASONING_EFFORT INVALID_CONFIG CONTEXT_WINDOW_EXCEEDED MODEL_SWITCH_COMPACTION_FAILED CONTENT_REFUSED UNSUPPORTED_CONTENT FILES_API IMAGE_OFFLOAD_REQUIRED INVALID_REQUEST provider.permission provider.rate_limited provider.context_limit provider.dispatch_uncertain provider.remote_expired tool.not_admitted tool.execution workspace.admission provider.output_validation HTTP_504".split(" ");
    for (const code of cases) {
      const message = failureCopy(code);
      const cause = failureCopy(code,true);
      assert(message.startsWith(cause) && message.length > cause.length, code);
      assert.notEqual(message,failureCopy("custom.unknown"),code);
      assert.doesNotMatch(message,/failure\.|Continue|继续按钮|\{\w+\}/);
      if (locale !== "en") assert.match(cause,/\p{Script=Han}/u);
    }
    const settings = locale === "en" ? /Settings\s→\sModels/ : /设置\s→\s模型/;
    for (const code of ["provider.authentication", "HTTP_401", "MISSING_CREDENTIAL", "INVALID_CREDENTIAL"]) {
      assert.match(failureCopy(code), settings);
      assert.doesNotMatch(failureCopy(code,true), settings);
    }
    assert.match(failureCopy("HTTP_401"), /401/);
    assert.match(failureCopy("HTTP_401"), locale === "en" ? /API key and base URL/ : /密钥和 API 地址/);
    assert.match(failureCopy("HTTP_504"), /504/);
    assert.doesNotMatch(failureCopy("ext.private"), /ext\.private/);
    assert.equal(failureCopy("provider.rate_limited",true),failureCopy("rate_limited",true));
  }
});
