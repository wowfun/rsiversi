import assert from "node:assert/strict";
import test from "node:test";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { webRequirements } from "../../devtools/packages.mjs";
import { verifyWebWireContracts } from "../../devtools/wire-descriptors.mjs";
import { WIRE_CONTRACTS } from "../src/kernel/wire-contracts.ts";

const webSrc = join(dirname(fileURLToPath(import.meta.url)), "..", "src");

test("Web client wire contracts match every crate wire-contract.json and packages.mjs webRequirements()", () => {
  const expected = verifyWebWireContracts(webSrc, webRequirements());
  assert.deepEqual([...WIRE_CONTRACTS].sort(), expected);
});
