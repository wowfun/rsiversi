import assert from "node:assert/strict";
import test from "node:test";
import {createDockStore} from "../src/kernel/dockkit.ts";
import {createTabHostPool} from "../src/kernel/tab-host.ts";

const review = {kind:"builtin",tab:"review"};
const files = {kind:"builtin",tab:"files"};
const guide = {kind:"builtin",tab:"guide"};

function storage(t) {
  const before = Object.getOwnPropertyDescriptor(globalThis,"localStorage");
  const writes = [];
  const values = new Map();
  Object.defineProperty(globalThis,"localStorage",{configurable:true,value:{
    getItem:key => values.get(key) ?? null,
    setItem(key,value) { writes.push(key); values.set(key,value); },
    removeItem(key) { writes.push(key); values.delete(key); },
  }});
  t.after(() => {
    if (before) Object.defineProperty(globalThis,"localStorage",before);
    else delete globalThis.localStorage;
  });
  return {writes,values,read:() => values.get("rsi.sidebar-right.v2")?.split("\n").map(row => JSON.parse(row)) ?? []};
}

test("dockkit_undo_redo_is_geometry_only",t => {
  const saved = storage(t);
  const dock = createDockStore();
  const state = dock.store.getSnapshot;
  dock.selectSession("root");
  dock.selectRightTab(files);
  const id = dock.openBrowserTab();
  const tab = state().rightTab;
  dock.openInSplit(review);
  dock.floatTab(tab);
  const first = state().floating[0].rect;
  const writes = saved.writes.length;
  dock.beginGesture();
  for (let x=1; x<=200; x++) dock.setFloatRect(tab,{...first,x});
  assert.equal(saved.writes.length,writes);
  dock.endGesture();
  assert.equal(state().floating[0].rect.x,200);
  dock.navigateBrowserTab(id,{kind:"https",url:"https://example.net/",title:"Private"});
  assert.equal(dock.undo(),true);
  assert.deepEqual(state().floating[0].rect,first);
  assert.equal(state().browserTabs[0].target.title,"Private");
  assert.equal(dock.redo(),true);
  assert.equal(state().floating[0].rect.x,200);
  dock.undo();
  dock.setSplitRatio(0.27);
  assert.equal(dock.redo(),false);
  assert.equal(state().splitRatio,0.27);
  assert(!JSON.stringify(saved.read()).includes("Private"));
});

test("single and bulk close keep independent tabs with the same ID and preserve pane identity", () => {
  const dock = createDockStore();
  const state = dock.store.getSnapshot;
  const id = dock.openBrowserTab();
  const browser = state().rightTab;
  const doc = {id,type:"plan",seq:1};
  dock.openDocument(doc);
  const document = state().rightTab;
  dock.openChatTab({id,title:"Sibling"});
  dock.openChatTab({id:"peer",title:"Peer"});
  const peer = state().rightTab;
  dock.selectRightTab(review);
  const original = state();
  dock.closeTab(review);
  assert.equal(state().documents, original.documents);
  assert.equal(state().browserTabs, original.browserTabs);
  assert.equal(state().chatTabs, original.chatTabs);
  dock.closeChatTabs(id);
  assert.deepEqual(state().openTabs,[browser,document,peer]);
  assert.deepEqual(state().chatTabs.map(chat=>chat.id),["peer"]);
  assert.equal(state().documents, original.documents);
  assert.equal(state().browserTabs, original.browserTabs);
  dock.closeChatTabs(id);
  assert.deepEqual(state().openTabs,[browser,document,peer]);
  dock.closePeerTabs(browser,"right");
  assert.deepEqual(state().openTabs,[browser]);
  assert.equal(state().browserTabs, original.browserTabs);
  assert.deepEqual(state().documents,[]);
  assert.deepEqual(state().chatTabs,[]);
});

test("dockkit_revoked_target_cannot_resurrect",t => {
  const saved = storage(t);
  const dock = createDockStore();
  const state = dock.store.getSnapshot;
  dock.selectSession("root");
  dock.selectRightTab(files);
  const plugin = {kind:"plugin",key:"uninstalled:one"};
  dock.selectRightTab(plugin);
  dock.openChatTab({id:"expired",title:"Work"});
  dock.openInSplit(plugin);
  dock.floatTab(plugin);
  dock.moveTab(files,plugin);
  dock.undo();
  dock.reconcilePluginTabs(new Set());
  dock.closeChatTabs();
  assert.equal(dock.redo(),false);
  assert.equal(dock.undo(),false);
  assert.deepEqual(state().openTabs,[files]);
  assert.equal(state().secondaryTab,null);
  assert.deepEqual(state().floating,[]);
  assert(!JSON.stringify(saved.read()).includes("expired"));
  const reopened = createDockStore();
  reopened.selectSession("root");
  assert.deepEqual(reopened.store.getSnapshot().openTabs,[files]);
});

test("closing tabs to the right leaves the selected prefix and live PTYs",() => {
  const dock = createDockStore();
  const state = dock.store.getSnapshot;
  dock.selectRightTab(files);
  dock.selectRightTab(review);
  dock.syncTerminalTabs(["shell"]);
  dock.openDocument({id:"plan-12",type:"plan",seq:12});
  dock.openChatTab({id:"child",title:"Work"});
  assert.deepEqual(dock.closePeerTabs(review,"right"),["shell"]);
  assert.deepEqual(state().openTabs,[files,review,{kind:"terminal",id:"shell"}]);
  assert.deepEqual(state().documents,[]);
  assert.deepEqual(state().chatTabs,[]);
});

test("bulk close targets the primary strip and only requests its own shell closures",() => {
  for (const mode of ["others","right"]) {
    const dock = createDockStore();
    const state = dock.store.getSnapshot;
    dock.selectRightTab(files);
    dock.selectRightTab(review);
    dock.syncTerminalTabs(["local","secondary","floating"]);
    dock.openInSplit({kind:"terminal",id:"secondary"});
    dock.floatTab({kind:"terminal",id:"floating"});
    dock.openChatTab({id:"child",title:"Notes"},{mode:"background-lazy"});
    const before = state();
    assert.deepEqual(dock.closePeerTabs(before.secondaryTab,mode),[]);
    assert.deepEqual(dock.closePeerTabs(before.floating[0].tab,mode),[]);
    assert.equal(state(),before);
    assert.deepEqual(dock.closePeerTabs(review,mode),["local"]);
    assert.equal(state().floating,before.floating);
    assert.equal(state().secondaryTab,before.secondaryTab);
    assert.deepEqual(state().chatTabs,[]);
    const kept = mode === "right" ? [files,review] : [review];
    assert.deepEqual(state().openTabs,[...kept,...before.openTabs.slice(2,5)]);
  }
});

test("Start closes from a restored split but remains the lone docked tab beside a float", t => {
  storage(t);
  const dock = createDockStore();
  dock.selectSession("main");
  dock.selectRightTab(files);
  dock.openInSplit(guide);
  const split = createDockStore();
  split.selectSession("main");
  split.closeTab(guide);
  assert.deepEqual(split.store.getSnapshot().openTabs,[files]);

  dock.floatTab(files);
  const restored = createDockStore();
  restored.selectSession("main");
  const before = restored.store.getSnapshot();
  assert.equal(before.floating.length,1);
  assert.deepEqual(before.rightTab,guide);
  restored.closeTab(guide);
  assert.equal(restored.store.getSnapshot(),before);
});

test("revealing either visible chat preserves its split and skips redundant updates", t => {
  const saved = storage(t);
  const dock = createDockStore();
  const state = dock.store.getSnapshot;
  dock.selectSession("root");
  const first = {id:"a",title:"Review"};
  const second = {id:"b",title:"Check"};
  dock.openChatTab(first);
  dock.toggleSplit();
  dock.openChatTab(second);
  const before = state();
  assert.deepEqual([before.rightTab.id,before.secondaryTab.id],["a","b"]);
  const writes = saved.writes.length;
  dock.openChatTab({...first});
  dock.openChatTab({...second});
  assert.deepEqual([state().rightTab.id,state().secondaryTab.id],["a","b"]);
  assert.equal(state(),before);
  assert.equal(saved.writes.length,writes);
  dock.openChatTab({...first,title:"Updated"});
  assert.equal(state().chatTabs[0].title,"Updated");
  assert.equal(state().secondaryTab,before.secondaryTab);
  dock.openChatTab(second, {split:false});
  assert.equal(state().rightTab,before.secondaryTab);
  assert.equal(state().secondaryTab,null);
});

test("a new sibling takes the same split or floating slot without checkpointing",t => {
  const saved = storage(t);
  const dock = createDockStore();
  const state = dock.store.getSnapshot;
  dock.selectSession("root");
  dock.selectRightTab(files);
  dock.openChatTab({id:"a",title:"Review"},{split:true});
  dock.selectRightTab(review,{mode:"background-lazy"});
  dock.setSplitRatio(0.35);
  const before = state();
  const writes = saved.writes.length;
  const encode = t.mock.method(JSON,"stringify");
  const changes = [];
  dock.store.subscribe(() => changes.push(state()));
  const second = {id:"b",title:"Check",parentId:"root",readOnly:true};
  dock.switchChatTab("a",second);
  assert.equal(changes.length,1);
  assert.deepEqual(state().openTabs,[files,{kind:"chat",id:"b"},review]);
  assert.deepEqual(state().chatTabs,[second]);
  assert.equal(state().rightTab,before.rightTab);
  assert.equal(state().secondaryTab,state().openTabs[1]);
  assert.equal(state().splitRatio,0.35);
  dock.switchChatTab("a",{id:"late",title:"Retired pane"});
  assert.equal(changes.length,1);
  assert.equal(dock.undo(),false);
  assert.equal(encode.mock.callCount(),0);
  assert.equal(saved.writes.length,writes);

  dock.floatTab(state().secondaryTab);
  const rect = state().floating[0].rect;
  dock.toggleRight();
  encode.mock.resetCalls();
  dock.switchChatTab("b",{id:"c",title:"Build"});
  assert.equal(state().rightOpen,false);
  assert.equal(state().floating[0].rect,rect);
  assert.equal(state().floating[0].tab,state().openTabs[1]);
  assert.equal(state().floating[0].tab.id,"c");
  assert.equal(encode.mock.callCount(),0);
  assert.equal(dock.undo(),false);
});

test("a sibling already in the dock keeps both chats open", () => {
  const dock = createDockStore();
  const state = dock.store.getSnapshot;
  const first = {id:"a",title:"Review"};
  const second = {id:"b",title:"Check"};
  dock.openChatTab(first);
  dock.openChatTab(second,{split:true});
  const split = state();
  dock.switchChatTab("b",first);
  assert.equal(state(),split);
  dock.toggleSplit();
  dock.switchChatTab("a",second);
  assert.equal(state().rightTab,split.secondaryTab);
  assert.equal(state().chatTabs,split.chatTabs);
  assert.equal(state().openTabs,split.openTabs);
});

test("line jumps and chat labels keep geometry undo without serializing a layout",t => {
  storage(t);
  const dock = createDockStore();
  const state = dock.store.getSnapshot;
  dock.selectSession("root");
  dock.selectRightTab(files);
  const file = {id:"notes",type:"file",name:"notes.txt",path:"deadbeef",textPath:null};
  dock.openDocument(file);
  dock.openChatTab({id:"child",title:"Work"},{mode:"background-lazy"});
  dock.openInSplit({kind:"chat",id:"child"});
  const encode = t.mock.method(JSON,"stringify");
  dock.openDocument({...file,line:42});
  dock.openChatTab({id:"child",title:"Updated title"});
  assert.equal(encode.mock.callCount(),0);
  assert.equal(dock.undo(),true);
  assert.equal(state().secondaryTab,null);
  assert.equal(state().documents[0].line,42);
  assert.equal(state().chatTabs[0].title,"Updated title");
});

test("restore keeps the remaining split selection without reopening a transient primary", t => {
  const saved = storage(t);
  const dock = createDockStore();
  dock.selectSession("root");
  dock.openBrowserTab();
  dock.openInSplit(files);
  dock.selectRightTab(review,{mode:"background-lazy"});
  const read = () => {
    const restored = createDockStore();
    restored.selectSession("root");
    return restored.store.getSnapshot();
  };
  const writes = saved.writes.length;
  const state = read();
  assert.equal(state.rightOpen,true);
  assert.deepEqual(state.rightTab,files);
  assert.equal(state.secondaryTab,null);
  assert.deepEqual(state.openTabs,[files,review]);
  assert.deepEqual(state.browserTabs,[]);
  assert.equal(saved.writes.length,writes);
  dock.toggleRight();
  assert.equal(read().rightOpen,false);
});

test("entering a compact drawer keeps the focused split or floating panel in one layout change", () => {
  for (const floating of [false,true]) {
    const dock = createDockStore();
    dock.selectRightTab(review);
    dock.openInSplit(files);
    const target = dock.store.getSnapshot().secondaryTab;
    if (floating) {
      dock.floatTab(target);
      dock.toggleRight();
      assert.equal(dock.store.getSnapshot().rightOpen,false);
    }
    const tabs = dock.store.getSnapshot().openTabs;
    let changes = 0;
    dock.store.subscribe(() => changes++);
    dock.syncViewportWidth(390,844,() => target);
    const state = dock.store.getSnapshot();
    assert.equal(changes,1);
    assert.equal(state.rightTab,target);
    assert.equal(state.rightOpen,true);
    assert.equal(state.openTabs,tabs);
    assert.equal(state.secondaryTab,null);
    assert.deepEqual(state.floating,[]);
  }
});

test("floating-only checkpoints keep their rectangles behind a collapsed Start tab", t => {
  storage(t);
  const dock = createDockStore();
  dock.selectSession("root");
  dock.openBrowserTab();
  dock.openInSplit(files);
  dock.floatTab(files);
  const floating = dock.store.getSnapshot().floating;
  const check = () => {
    const restored = createDockStore();
    restored.selectSession("root");
    const state = restored.store.getSnapshot();
    assert.equal(state.rightOpen,false);
    assert.deepEqual(state.rightTab,guide);
    assert.equal(state.secondaryTab,null);
    assert.deepEqual(state.openTabs,[files,guide]);
    assert.deepEqual(state.floating,floating);
  };
  check();
  dock.selectRightTab(guide,{mode:"background-lazy"});
  dock.floatTab(guide);
  assert.equal(dock.store.getSnapshot().floating.length,2);
  check();
});

test("floating and split Start return to one place when their pane changes", t => {
  const saved = storage(t);
  const key = "rsi.sidebar-right.v2";
  for (const restored of [false,true]) for (const action of ["float","close","replaceFloat","replaceSplit"]) {
    saved.values.delete(key);
    let dock = createDockStore();
    dock.selectSession("root");
    dock.selectRightTab(files);
    dock.openInSplit(guide);
    if (action !== "replaceSplit") dock.floatTab(guide);
    if (restored) {
      dock = createDockStore();
      dock.selectSession("root");
    }
    let browser;
    if (action === "float") dock.floatTab(files);
    else if (action === "close") dock.closeTab(files);
    else browser = {kind:"browser", id:dock.openBrowserTab({replaceGuide:true})};
    const state = dock.store.getSnapshot();
    assert.equal(state.rightOpen,!!browser);
    const inSplit = action === "replaceSplit";
    assert.deepEqual(state.floating.map(frame => frame.tab),action === "float" ? [files] : []);
    assert.deepEqual(state.openTabs,action === "close" ? [guide] : [files,browser ?? guide]);
    assert.equal(state.rightTab,inSplit ? state.openTabs[0] : state.openTabs.at(-1));
    assert.equal(state.secondaryTab,inSplit ? state.openTabs[1] : null);
  }
});

test("secondary Start preserves the primary view, pinned tab and restored split", t => {
  storage(t);
  for (const pinned of [false,true]) {
    const dock = createDockStore();
    const session = pinned ? "pinned" : "unpinned";
    dock.selectSession(session);
    dock.selectRightTab(files);
    dock.openInSplit(guide);
    if (pinned) dock.pinGuide();
    dock.selectRightTab(review,{replaceGuide:true});
    const restored = createDockStore();
    restored.selectSession(session);
    for (const {store} of [dock,restored]) {
      const state = store.getSnapshot();
      assert.deepEqual(state.openTabs,pinned ? [files,guide,review] : [files,review]);
      assert.equal(state.rightTab,state.openTabs[0]);
      assert.equal(state.secondaryTab,state.openTabs.at(-1));
      assert.equal(state.guidePinned,pinned);
    }
    dock.openInSplit(guide);
    dock.selectRightTab(files,{replaceGuide:true});
    const state = dock.store.getSnapshot();
    assert.equal(state.rightTab,state.openTabs[0]);
    assert.deepEqual(state.secondaryTab,pinned ? guide : null);
    assert.deepEqual(state.openTabs,pinned ? [files,guide,review] : [files,review]);
  }
});

test("a peer layout change invalidates only the saved list until the next edit or selection", t => {
  const saved = storage(t);
  const read = t.mock.method(localStorage,"getItem");
  const first = createDockStore();
  const second = createDockStore();
  first.selectSession("first");
  second.selectSession("second");
  first.selectRightTab(files);
  const changed = {key:"rsi.sidebar-right.v2"};
  const live = second.store.getSnapshot();
  second.onStorage(changed);
  second.onStorage(changed);
  assert.equal(second.store.getSnapshot(),live);
  assert.equal(read.mock.callCount(),2);
  assert.equal(saved.writes.length,1);
  second.selectRightTab(review);
  assert.deepEqual(saved.read().map(row=>row[0]),["first","second"]);
  second.onStorage({key:"unrelated"});
  second.toggleRight();
  assert.equal(read.mock.callCount(),3);

  first.onStorage(changed);
  first.selectSession("second");
  assert.deepEqual(first.store.getSnapshot().rightTab,review);
  assert.equal(first.store.getSnapshot().rightOpen,false);
  saved.values.clear();
  first.onStorage({key:null});
  first.toggleRight();
  assert.deepEqual(saved.read().map(row=>row[0]),["second"]);
});

test("opening an unpinned Start page alone cannot remove another window's saved tab", t => {
  const saved = storage(t);
  const local = createDockStore();
  local.selectSession("shared");
  const peer = createDockStore();
  peer.selectSession("shared");
  peer.selectRightTab(review);
  local.onStorage({key:"rsi.sidebar-right.v2"});
  local.toggleRight();
  local.toggleRight();
  assert.equal(saved.writes.length,1);
  assert.deepEqual(saved.read()[0][3],["review"]);
  local.selectRightTab(files);
  local.closeTab(files);
  assert.deepEqual(saved.read(),[],"closing the last saved tab returns to the default");
});

test("temporary panes leave a peer's edit to the same Session intact", t => {
  const saved = storage(t);
  const local = createDockStore();
  local.selectSession("shared");
  local.selectRightTab(files);
  local.openBrowserTab();
  assert.equal(saved.read()[0][4],-1,"the selected Files tab is no longer visible");
  const peer = createDockStore();
  peer.selectSession("shared");
  peer.selectRightTab(review);
  const before = saved.read();
  const writes = saved.writes.length;
  local.onStorage({key:"rsi.sidebar-right.v2"});

  const read = t.mock.method(localStorage,"getItem");
  const encode = t.mock.method(JSON,"stringify");
  local.openDocument({type:"file",id:"file",path:"61",textPath:"a",name:"a"});
  const document = local.store.getSnapshot().rightTab;
  local.openChatTab({id:"chat",title:"Draft"});
  local.syncTerminalTabs(["term"],"term");
  const browser = {kind:"browser",id:local.openBrowserTab()};
  local.moveTab(browser,files);
  local.floatTab(document);
  local.closeTab(document);
  local.toggleRight();
  local.toggleRight();
  assert.equal(read.mock.callCount(),0);
  assert.equal(encode.mock.callCount(),0);
  assert.equal(saved.writes.length,writes);
  assert.deepEqual(saved.read(),before);

  local.openDocument({type:"plan",id:"current",seq:12});
  assert.equal(saved.writes.length,writes+1);
  const restored = createDockStore();
  restored.selectSession("shared");
  assert.equal(restored.store.getSnapshot().rightTab.id,"plan-12");
});

test("restore reads only the selected layout and keeps a malformed neighbor isolated", t => {
  const saved = storage(t);
  const first = JSON.stringify(["root-1",true,false,["files"],0,-1,0.5,[]]);
  const second = JSON.stringify(["other:2",true,false,["review"],0,-1,0.5,[]]);
  const broken = '["bad",';
  saved.values.set("rsi.sidebar-right.v2",[broken,first,second].join("\n"));
  const dock = createDockStore();
  const parse = t.mock.method(JSON,"parse");
  const encode = t.mock.method(JSON,"stringify");
  dock.selectSession("none");
  dock.selectSession("root-1");
  assert.equal(encode.mock.callCount(),0);
  assert.deepEqual(parse.mock.calls.map(call=>call.arguments[0]),[first]);
  assert.deepEqual(dock.store.getSnapshot().rightTab,files);
  dock.selectSession("bad");
  assert.deepEqual(dock.store.getSnapshot().rightTab,guide);
  dock.selectSession("other:2");
  assert.deepEqual(dock.store.getSnapshot().rightTab,review);
  assert.deepEqual(parse.mock.calls.map(call=>call.arguments[0]),[first,broken,second]);
  assert.equal(saved.writes.length,0);
});

test("the layout limit counts raw bytes per row and bounds the entire list", t => {
  const saved = storage(t);
  const baseline = JSON.stringify(["root",true,false,["files"],0,-1,0.5,[]]);
  const peer = JSON.stringify(["peer",true,false,["review"],0,-1,0.5,[]]);
  for (const [row,valid] of [
    [baseline.padEnd(4096),true],
    [baseline.padEnd(4097),false],
    [baseline + "\n".repeat(31),false],
  ]) {
    saved.values.set("rsi.sidebar-right.v2",row + "\n" + peer);
    const dock = createDockStore();
    dock.selectSession("root");
    assert.deepEqual(dock.store.getSnapshot().rightTab, valid ? files : guide);
    dock.selectSession("peer");
    assert.deepEqual(dock.store.getSnapshot().rightTab, row.includes("\n") ? guide : review);
  }
});

test("duplicate Session rows cannot select a layout or discard a neighboring Session", t => {
  const saved = storage(t);
  const row = ["root",true,false,["files"],0,-1,0.5,[]];
  saved.values.set("rsi.sidebar-right.v2",[row,["peer",...row.slice(1)],row,row].map(line => JSON.stringify(line)).join("\n"));
  const dock = createDockStore();
  dock.selectSession("root");
  assert.deepEqual(dock.store.getSnapshot().openTabs,[guide]);
  dock.selectSession("peer");
  assert.deepEqual(dock.store.getSnapshot().openTabs,[files]);
  assert.equal(saved.writes.length,0);
});

test("inspector checkpoints contain only bounded, non-authorizing layout keys",t => {
  const saved = storage(t);
  const dock = createDockStore();
  dock.selectSession("root");
  dock.syncViewportWidth(1100);
  assert.equal(saved.writes.length,0);
  dock.toggleRight();
  dock.pinGuide();
  dock.selectRightTab(files);
  dock.openDocument({id:"sensitive",type:"file",name:"private.txt",path:"61632f707269766174652e747874",textPath:"ac/private.txt"});
  dock.openDocument({id:"pending-plan-9",type:"pending_plan",text:"Ephemeral review text"});
  dock.openDocument({id:"new",type:"plan",seq:17});
  dock.openInSplit(review);
  dock.setSplitRatio(0.62);
  dock.floatTab(files);
  const before = saved.writes.length;
  const restored = createDockStore();
  restored.selectSession("root");
  const state = restored.store.getSnapshot();
  assert.equal(state.guidePinned,true);
  assert.deepEqual(state.documents,[{type:"plan",seq:17,id:"plan-17"}]);
  assert.equal(state.openTabs.length,4);
  assert.equal(state.splitRatio,0.62);
  assert.deepEqual(state.secondaryTab,review);
  assert.deepEqual(state.floating[0].tab,files);
  assert.equal(saved.writes.length,before);
  assert.doesNotMatch(JSON.stringify(saved.read()),/61632f707269766174652e747874|private\.txt|pending-plan|Ephemeral review/u);
  for (let index=0; index<32; index++) {
    dock.selectSession("s"+index);
    dock.selectRightTab(files);
  }
  assert.equal(saved.read().length,32);
  assert.equal(saved.read()[0][0],"s0");
  for (let i=0; i<500; i++) dock.openDocument({id:"p"+i,type:"plan",seq:i+1});
  assert(saved.read().every(row => Buffer.byteLength(JSON.stringify(row)) <= 4096));
  for (const entry of [
    ["root",true,false,["plugin:evil"],0,-1,0.5,[]],
    ["root",true,false,["plan-17","plan-17"],0,-1,0.5,[]],
    ["root",true,false,["files"],0,-1,0.5,[[0,10,10,400,300]]],
    ["root",true,false,["files","review"],0,0,0.5,[]],
    ["root",true,false,["files","review"],0,1,0.5,[[1,10,10,400,300]]],
    ["root",false,false,["files","review"],0,-1,0.5,[[1,10,10,400,300],[1,20,20,400,300]]],
    ["root",false,false,["files"],-2,-1,0.5,[]],
    ["root",false,false,["files"],0,1,0.5,[]],
    ["root",true,false,["files"],-1,-1,0.5,[]],
    ["root",true,false,["files"],0,-1,0.5,[["9".repeat(5000)]]],
  ]) {
    saved.values.set("rsi.sidebar-right.v2",JSON.stringify(entry));
    const clean = createDockStore();
    clean.selectSession("root");
    assert.deepEqual(clean.store.getSnapshot().openTabs,[guide]);
    assert.equal(clean.store.getSnapshot().rightOpen,false);
  }
});

test("foreground, eager and lazy opens retain the same host while limiting hidden slots",() => {
  const dock = createDockStore();
  const state = dock.store.getSnapshot;
  let mounted = 0;
  const released = [];
  const visibility = [];
  const pool = createTabHostPool(tab => ({
    setVisible(shown) { visibility.push([tab,shown,this.element.hidden]); },
    element:{hidden:false,remove(){}},id:++mounted,transient:false,
    dispose() { released.push(tab); },
  }));
  dock.store.subscribe(() => pool.sync(state()));
  dock.selectRightTab(files);
  const first = pool.get(state().rightTab);
  dock.selectRightTab(review,{mode:"background-lazy"});
  assert.equal(mounted,1);
  assert.deepEqual(visibility,[[files,true,false]]);
  dock.openDocument({type:"plan",seq:10,id:"plan"},{mode:"background-eager"});
  assert.equal(mounted,2);
  assert.equal(first.element.hidden,false);
  const plan = state().openTabs.find(tab=>tab.kind==="document");
  dock.selectRightTab(plan);
  dock.selectRightTab(plan);
  dock.selectRightTab(files);
  assert.deepEqual(visibility,[
    [files,true,false],[plan,false,true],
    [files,false,false],[plan,true,false],[plan,false,false],[files,true,false],
  ]);
  dock.openInSplit(review);
  assert.equal(mounted,3);
  dock.floatTab(files);
  assert.equal(Array.from(pool.entries()).find(([tab]) => tab.tab === "files")[1],first);
  dock.dockTab(files);
  assert.equal(pool.get(state().rightTab),first);
  dock.toggleSplit();
  for (let i=0; i<10; i++) dock.openChatTab({id:"chat-"+i,title:String(i)});
  assert.equal([...pool.entries()].filter(([,host]) => host.element.hidden).length,6);
  assert(released.some(tab => tab.tab === "files"));
  const selected = state().rightTab;
  dock.closeTab(selected);
  assert.equal(pool.get(selected),undefined);
  pool.clear();
  assert.equal([...pool.entries()].length,0);
});
