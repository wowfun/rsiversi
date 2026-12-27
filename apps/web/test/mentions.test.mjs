import assert from "node:assert/strict";
import test from "node:test";
import {inlineMentions, pathMentions} from "../src/features/composer/mentions.ts";

test("sent path references preserve quoted spelling, line selectors and punctuation", () => {
  const input = 'mail@host (@src/a.ts#L9), @"notes/file one.md"#L12-L14！ @docs/。 @Makefile @src/a.ts#L9 $demo';
  const found = [...pathMentions(input)];
  assert.deepEqual(found.map(m => input.slice(m.start,m.end)), [
    '@src/a.ts#L9','@"notes/file one.md"#L12-L14','@docs/','@Makefile','@src/a.ts#L9',
  ]);
  assert.deepEqual([...inlineMentions(input)].map(m => m.label), [
    '@src/a.ts#L9','@notes/file one.md#L12-L14','@docs/','$demo',
  ]);
  assert.deepEqual([...pathMentions('x@y.org @"" @"unfinished @ $skill')], []);
});
