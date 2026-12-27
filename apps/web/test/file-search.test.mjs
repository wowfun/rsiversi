import test from "node:test";
import assert from "node:assert/strict";
import {buildSearchTree,defaultSearch,exclusion,matchSpans,readSearch,searchOptions,searchOverrides} from "../src/features/files/file-search.ts";
import {completeWorkspacePaths} from "../src/models/workspace-files.ts";

test("literal names and root-relative exclusions normalize without interpreting globs",()=>{
  assert.equal(exclusion(" .\\repo///more docs/ "),"repo/more docs");
  for (const invalid of ["","..","../x","x/./y","~/x","./ /etc","C:cache","/*","!a","x\0","**/generated","a[0]","a?"]) {
    assert.equal(exclusion(invalid),undefined,invalid);
  }
});

test("restore stores nothing and malformed workspace rules never become active",()=>{
  assert.equal(searchOverrides(readSearch(null)),undefined);
  assert.equal(searchOverrides(readSearch("bad json")),undefined);
  const changed = readSearch('{"hidden":true,"rules":[{"path":"x","enabled":false},{"path":"x","enabled":true},{"path":"../","enabled":true},null]}');
  assert.deepEqual(changed.rules,[{path:"x",enabled:false}]);
  assert.deepEqual(readSearch(searchOverrides(changed)),changed);
  assert.deepEqual(searchOptions(changed),{include_hidden:true,respect_gitignore:true,excluded_paths:[]});
  const mine = defaultSearch();
  mine.ignore = false;
  assert.equal(searchOverrides(mine),'{"ignore":false}');
  assert.deepEqual(readSearch(JSON.stringify({rules:Array(129).fill(null)})),defaultSearch());
});

test("basename wins over parent text, ordered hits preserve Unicode and contiguous runs",()=>{
  const hits = (path,query)=>matchSpans(path,query).map(([a,b])=>path.slice(a,b));
  assert.deepEqual(hits("Docs/docs.md","DOC"),["doc"]);
  assert.deepEqual(hits("Docs/日程.md","d日.M"),["D","日",".m"]);
  assert.deepEqual(hits("İstanbul/🦊ui.ts","i🦊T"),["İ","🦊","t"]);
  assert.deepEqual(hits("İstanbul/🦊ui.ts","ui"),["ui"]);
  assert.deepEqual(hits("Docs/file","dz"),[]);
  assert.deepEqual(hits("docs/path/child.md","path/child"),["path/child"]);
});

test("composer and search select different visibility on the same endpoint",async()=>{
  const calls = [];
  const mux = {call(route,body){calls.push([route,JSON.parse(JSON.stringify(body.input))]);}};
  const search = searchOptions(defaultSearch());
  await completeWorkspacePaths(mux,"s","a");
  await completeWorkspacePaths(mux,"s","a",undefined,search);
  assert.deepEqual(calls.map(call=>call[1]),[{query:"a"},{query:"a",search}]);
  assert.equal(calls[0][0],calls[1][0]);
  assert.match(calls[0][0],/files\/complete-reference\/2\/read$/);
});

test("search groups exact byte paths under open folders in the first match order",()=>{
  const tree = buildSearchTree([
    {display_path:"A/B/a",path:"412f422f61",kind:"file"},
    {display_path:"A/B",path:"412f42",kind:"directory"},
    {display_path:"A/�",path:"412fff",kind:"file"},
    {display_path:"A/�",path:"412ffe",kind:"file"},
    {display_path:"empty",path:"656d707479",kind:"directory"},
  ]);
  assert.deepEqual([...tree.keys()],["41","656d707479"]);
  assert.equal(tree.get("656d707479").children.size,0);
  const children = tree.get("41").children;
  assert.deepEqual([...children.keys()],["412f42","412fff","412ffe"]);
  assert.equal(children.get("412f42").children.get("412f422f61").display,"A/B/a");
});
