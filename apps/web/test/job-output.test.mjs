import assert from "node:assert/strict";
import test from "node:test";
import { observeJobOutput } from "../src/features/conversation/job-output.ts";

const tail = (start, bytes = []) => {
  const data = Buffer.from(bytes);
  return { start, end:start + data.length, base64:data.toString("base64"), truncated:start > 0 };
};

function observe() {
  const doc = new EventTarget();
  const notice = {ownerDocument:doc, textContent:""};
  const calls = [];
  const mux = {
    subscribe(path, input, handlers) {
      assert.match(path,/\/session\/job-output\/2\/stream$/);
      const sub = {handlers, stopped:false};
      calls.push(sub);
      return () => { sub.stopped = true; };
    },
  };
  let result;
  const stop = observeJobOutput(mux,"test",{kind:"background",id:"one",origin:"tool"},
    {update(frame) { result = frame; }},notice);
  assert.equal(calls.length,1,notice.textContent);
  return {
    send(stdout, stdout_keep, stderr = tail(0), stderr_keep = 0, status = "running") {
      calls.at(-1).handlers.onItem({target:"test",body:{stdout_keep, stderr_keep, append:{stdout, stderr, status}}});
      return result;
    },
    visible(value) {
      doc.hidden = !value;
      doc.dispatchEvent(new Event("visibilitychange"));
    },
    notice, calls, stop,
  };
}

test("a job preserves split characters, bounded tails and status-only settlement", () => {
  const {send, notice, visible, calls, stop} = observe();
  const first = send(tail(0,[0xe7]),0,tail(0,"warn"));
  assert.equal(first.stdout,"�");
  assert.equal(first.stderr,"warn");
  assert.deepEqual(send(tail(1,[0x95,0x8c]),1,tail(4),4),
    {stdout:"界",stderr:"warn",running:true});
  assert.equal(notice.textContent,"");
  assert.equal(send(tail(3,"x".repeat(8189)),3).stdout.length,8190);
  assert.equal(send(tail(8192,"end"),8189).stdout, "x".repeat(8189) + "end");
  assert(notice.textContent);
  assert.equal(send(tail(25000,"reset"),0).stdout,"reset");
  visible(false);
  assert(calls[0].stopped);
  visible(true);
  assert.equal(calls.length,2);
  assert.throws(() => send(tail(25005),5),/Output updates stopped/);
  assert.equal(send(tail(25000,"reset"),0).stdout,"reset");
  assert.deepEqual(send(tail(25005),5,tail(0),0,"completed"),
    {stdout:"reset",stderr:"",running:false});
  calls[1].handlers.onEnd();
  visible(false);
  visible(true);
  stop();
  assert.equal(calls.length,2);
  assert.equal(calls[1].stopped,false,"the row must have released the ended subscription");
});

test("job output rejects oversized, discontinuous and malformed ranges before display", () => {
  const {send, stop} = observe();
  send(tail(0,"ok"),0);
  for (const [append, keep] of [
    [tail(3,"!"),2], [tail(2),3], [tail(2),-1], [tail(2),1.5],
    [tail(2,"x".repeat(8191)),2], [tail(0,"x".repeat(8193)),0],
    [{...tail(2),end:4},2], [{...tail(0),base64:"!"},0],
  ]) assert.throws(() => send(append,keep),/Output updates stopped/);
  stop();
});
