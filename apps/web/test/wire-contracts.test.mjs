import assert from "node:assert/strict";
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { webRequirements } from "../../devtools/packages.mjs";
import {
  WEB_WIRE_CONTRACT_BINDINGS,
  verifyWebWireContracts,
} from "../../devtools/wire-descriptors.mjs";
import * as contracts from "../src/kernel/wire-contracts.ts";

const webSrc = join(dirname(fileURLToPath(import.meta.url)), "..", "src");

function withTempWebSrc(mutate, fn) {
  const dir = mkdtempSync(join(tmpdir(), "rsi-wire-contracts-"));
  try {
    cpSync(webSrc, dir, { recursive: true });
    mutate(dir);
    fn(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test("Web client wire contracts match every crate wire-contract.json and named export binding", () => {
  const requirements = webRequirements();
  const expected = verifyWebWireContracts(webSrc, requirements);
  assert.deepEqual([...contracts.WIRE_CONTRACTS].sort(), expected);
  const byName = new Map(requirements.map(({ name, version }) => [name, `${name}/${version}`]));
  for (const [symbol, protocolName] of Object.entries(WEB_WIRE_CONTRACT_BINDINGS)) {
    assert.equal(contracts[symbol], byName.get(protocolName), `live export ${symbol} mismatch`);
  }
});

test("verifyWebWireContracts rejects swapped CONFIG_API and MODELS_API bindings", () => {
  withTempWebSrc(
    dir => {
      const reg = join(dir, "kernel", "wire-contracts.ts");
      const src = readFileSync(reg, "utf8")
        .replace(
          `export const MODELS_API = "${contracts.MODELS_API}";`,
          `export const MODELS_API = "${contracts.CONFIG_API}";`,
        )
        .replace(
          `export const CONFIG_API = "${contracts.CONFIG_API}";`,
          `export const CONFIG_API = "${contracts.MODELS_API}";`,
        );
      writeFileSync(reg, src);
    },
    dir => {
      assert.throws(
        () => verifyWebWireContracts(dir, webRequirements()),
        /MODELS_API expected .*CONFIG_API expected/,
      );
    },
  );
});

test("verifyWebWireContracts rejects stale version and comment-only declarations", () => {
  withTempWebSrc(
    dir => {
      const reg = join(dir, "kernel", "wire-contracts.ts");
      const src = readFileSync(reg, "utf8").replace(
        `export const CONFIG_API = "${contracts.CONFIG_API}";`,
        `// export const CONFIG_API = "${contracts.CONFIG_API}";`,
      );
      writeFileSync(reg, src);
    },
    dir => {
      assert.throws(
        () => verifyWebWireContracts(dir, webRequirements()),
        /CONFIG_API expected .*, found <missing>/,
      );
    },
  );

  withTempWebSrc(
    dir => {
      const reg = join(dir, "kernel", "wire-contracts.ts");
      const src = readFileSync(reg, "utf8").replace(
        `export const CONFIG_API = "${contracts.CONFIG_API}";`,
        `export const CONFIG_API = "rsi-configuration-api/15";`,
      );
      writeFileSync(reg, src);
    },
    dir => {
      assert.throws(
        () => verifyWebWireContracts(dir, webRequirements()),
        /CONFIG_API expected rsi-configuration-api\/16, found rsi-configuration-api\/15/,
      );
    },
  );
});

test("verifyWebWireContracts ignores comments outside registry but catches stray dotted or hyphenated literals", () => {
  withTempWebSrc(
    dir => {
      writeFileSync(
        join(dir, "kernel", "comment-only.ts"),
        `// Documentation mention of rsi-configuration-api/16 and rsi.ssh.helper/1\nexport const ok = true;\n`,
      );
    },
    dir => {
      assert.doesNotThrow(() => verifyWebWireContracts(dir, webRequirements()));
    },
  );

  withTempWebSrc(
    dir => {
      writeFileSync(
        join(dir, "kernel", "stray-dotted.ts"),
        `export const bad = "/api/v2/rsi.ssh.helper/1/read";\n`,
      );
    },
    dir => {
      assert.throws(
        () => verifyWebWireContracts(dir, webRequirements()),
        /Hardcoded wire-contract version\(s\) found.*rsi\.ssh\.helper\/1/,
      );
    },
  );
});
