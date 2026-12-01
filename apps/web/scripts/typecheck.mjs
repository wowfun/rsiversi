import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { readdir, readFile } from "node:fs/promises";
import { stripTypeScriptTypes } from "node:module";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const scriptsDir = dirname(fileURLToPath(import.meta.url));
const webDir = resolve(scriptsDir, "..");
const repoRoot = resolve(webDir, "../..");

async function collectTsFiles(dir) {
  const out = [];
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...(await collectTsFiles(full)));
    } else if (entry.isFile() && entry.name.endsWith(".ts")) {
      out.push(full);
    }
  }
  return out.sort();
}

for (const jsFile of ["app.js", "build.mjs", "wire-descriptors.mjs"]) {
  const res = spawnSync(process.execPath, ["--check", join(webDir, jsFile)], { encoding: "utf8" });
  if (res.status !== 0) {
    process.stderr.write(res.stderr || `Syntax check failed for ${jsFile}\n`);
    process.exit(1);
  }
}

const candidateTscPaths = [
  ...(process.env.TSC_BIN ? [resolve(process.env.TSC_BIN)] : []),
  join(webDir, "node_modules/typescript/bin/tsc"),
  join(repoRoot, "fixtures/rsi/web-product/node_modules/typescript/bin/tsc"),
  join(repoRoot, "node_modules/typescript/bin/tsc"),
];

const foundTsc = candidateTscPaths.find(p => existsSync(p));
if (!foundTsc) {
  process.stderr.write(
    "TypeScript compiler (tsc) not found. Install fixture packages (`npm ci` in fixtures/rsi/web-product) or set TSC_BIN.\n",
  );
  process.exit(1);
}

const tscRes = spawnSync(
  process.execPath,
  [foundTsc, "--noEmit", "--project", join(webDir, "tsconfig.json")],
  { encoding: "utf8" },
);
if (tscRes.status !== 0) {
  process.stderr.write(tscRes.stdout || "");
  process.stderr.write(tscRes.stderr || "tsc --noEmit failed\n");
  process.exit(1);
}

// Verify every TypeScript source strips cleanly into valid ESM under Node's built-in parser.
const tsFiles = await collectTsFiles(join(webDir, "src"));
for (const tsFile of tsFiles) {
  const source = await readFile(tsFile, "utf8");
  const js = stripTypeScriptTypes(source, { mode: "strip" });
  if (typeof js !== "string" || js.length === 0) {
    throw new Error(`Empty stripped output for ${tsFile}`);
  }
}
