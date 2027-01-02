import test from "node:test";
import assert from "node:assert/strict";
import {sendMuxChunks, decodeMuxFrame, MuxFrameKind as Kind} from "../src/kernel/mux-client.ts";

test("chunked calls have a single dispatch point and exact framed lengths", () => {
  for (const size of [0,128,96*1024,16*1024*1024]) {
    const bytes = new Uint8Array(size).fill(42);
    let length = 0;
    let dispatched = 0;
    const receive = frame => {
      assert.ok(frame.length <= 65536);
      const {kind, muxId, jsonBytes, binaryBytes} = decodeMuxFrame(frame);
      assert.equal(muxId,7);
      if (kind === Kind.BeginCall) {
        assert.deepEqual(JSON.parse(new TextDecoder().decode(jsonBytes)), {path:"/mutation",content_length:size});
      } else if (kind === Kind.CallData) {
        assert.deepEqual(binaryBytes,bytes.subarray(length,length+binaryBytes.length));
        length += binaryBytes.length;
      } else {
        assert.equal(kind, Kind.CallFinish);
        assert.equal(length,size);
        dispatched++;
      }
    };
    assert.throws(() => sendMuxChunks(frame => {
      if (frame[0] === Kind.CallFinish) throw Error("dropped");
      receive(frame);
    },7,"/mutation",bytes), /dropped/);
    assert.equal(dispatched,0);
    length = 0;
    sendMuxChunks(receive,7,"/mutation",bytes);
    assert.equal(dispatched,1);
  }
});

test("lost sockets before and after CallFinish distinguish admission without replay",async t=>{
  const {MuxClient}=await import("../src/kernel/mux-client.ts");
  const old={WebSocket:globalThis.WebSocket,fetch:globalThis.fetch,location:globalThis.location};
  t.after(()=>Object.assign(globalThis,old));
  let writes=0,disconnect;
  globalThis.location={protocol:"http:",host:"localhost"};
  globalThis.fetch=async url=>{
    assert(!String(url).endsWith("/mutation"),"unexpected HTTP replay");
    return Response.json(String(url).includes("describe") ?
      {wire_version:2,host_epoch:"1".repeat(32),endpoint_id:"b".repeat(32)} :
      {kind:"device",device_id:"a".repeat(32)});
  };
  globalThis.WebSocket=class extends EventTarget {
    static OPEN=1;
    readyState=1;
    constructor(){super();queueMicrotask(()=>this.dispatchEvent(new Event("open")));}
    close(){this.readyState=3;}
    send(frame){
      if(frame[0]===Kind.CallFinish) writes++;
      if(frame[0]===disconnect){
        this.close();
        queueMicrotask(()=>this.dispatchEvent(new Event("close")));
      }
    }
  };
  for(const [when,reason] of [[Kind.CallData,"disconnected"],[Kind.CallFinish,"outcome_unknown"]]){
    disconnect=when;
    const client=new MuxClient();
    try {
      await client.connect();
      await assert.rejects(client.callRaw("/mutation",new Uint8Array(96*1024)),e=>e.kind===reason);
      assert.equal(writes,when===Kind.CallFinish?1:0);
    } finally {client.close();}
  }
});

test("deletion queries the exact pending id after a lost reply and never replays",async()=>{
  const {deleteConversation}=await import("../src/models/navigation.ts");
  for(const kind of ["not_admitted","confirmed_refusal","retired_cleanup_pending","completed"]){
    const calls=[];
    const mux={async call(path,body){
      assert.deepEqual(body,{session:"root",operation_id:"op"});
      calls.push(path.split("/").at(-1));
      if(calls.length===1)throw Error("connection lost");
      return calls.length===2 && kind==="completed"?{kind:"in_progress"}:{kind,reason:"busy"};
    }};
    const pending=deleteConversation(mux,"root","op",()=>false);
    if(kind==="not_admitted" || kind==="confirmed_refusal")await assert.rejects(pending);
    else assert.equal(await pending,true);
    assert.deepEqual(calls,kind==="completed"?["mutation","read","read"]:["mutation","read"]);
  }
});
