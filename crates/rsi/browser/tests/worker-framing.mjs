import {test} from 'node:test';
import assert from 'node:assert/strict';
import {FrameReader} from '../runtime/frame-reader.mjs';
test('fragmented maximum frame, multiple delimiters and owned response bytes',()=>{
 const maximum=8*1024*1024,reader=new FrameReader(maximum,0),frames=[];
 const receive=frame=>frames.push(frame);
 const fragment=Buffer.alloc(65536,97);
 for(let i=0;i<128;i++)reader.push(fragment,receive);
 assert.equal(frames.length,0);
 reader.push(Buffer.from([0,98,0,99]),receive);
 assert.equal(frames[0].length,maximum);assert.equal(frames[0][0],97);assert.equal(frames[0][maximum-1],97);
 assert.equal(frames[1].toString(),'b');
 reader.push(Buffer.from([100,0]),receive);assert.equal(frames[2].toString(),'cd');
 assert.equal(frames[0][0],97,'later frames cannot overwrite published response bytes');
 const tooLarge=new FrameReader(3,0);tooLarge.push(Buffer.from('abc'),()=>{});
 assert.throws(()=>tooLarge.push(Buffer.from('d'),()=>{}),/bound/);
});

test('whole and split MCP lines retain byte identity at every boundary', () => {
  const first = Buffer.from('{"name":"\u{1F3A8}","value":"one\\ntwo"}');
  const source = Buffer.concat([first, Buffer.from('\nnull\n{}')]);
  for (let at = 0; at <= source.length; ++at) {
    const reader = new FrameReader(first.length, 10);
    const frames = [];
    for (const piece of [source.subarray(0, at), source.subarray(at), Buffer.from('\n')])
      reader.push(piece, frame => frames.push(frame));
    assert.deepEqual(frames, [first, Buffer.from('null'), Buffer.from('{}')]);
  }
  const reader = new FrameReader(first.length, 10);
  const frames = [];
  reader.push(first, frame => frames.push(frame));
  assert.throws(() => reader.push(Buffer.from('x\n'), frame => frames.push(frame)), /bound/);
  assert.deepEqual(frames, []);
});
