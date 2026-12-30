import assert from "node:assert/strict";
import {readFile} from "node:fs/promises";
import test from "node:test";

test("workbench radii adapt to the engine while capsules and inherited corners keep their shape", async () => {
  const css = await readFile(new URL("../src/workbench.css", import.meta.url), "utf8");
  assert.match(css, /--rsi-corner-radius-scale: 1;/);
  assert.match(css, /@supports \(corner-shape: superellipse\(1\.5\)\)\s*\{\s*:root \{ --rsi-corner-radius-scale: 1\.3889;/);
  const bases = [...css.matchAll(/--rsi-radius-\w+: calc\((\d+)px \* var\(--rsi-corner-radius-scale\)\);/g)];
  assert.deepEqual(bases.map(match=>Number(match[1])),[3,6,9,12,14,20]);
  for (const block of css.split("}")) {
    const radius = block.match(/border-radius:\s*(50%|99+px|inherit);/);
    if (radius) assert(block.includes("corner-shape: " + (radius[1] === "inherit" ? "inherit" : "round")),block);
  }
});
