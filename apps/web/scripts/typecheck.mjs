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
  join(webDir, "node_modules/typescript/bin/tsc"),
  join(repoRoot, "node_modules/typescript/bin/tsc"),
  join(repoRoot, ".references/rsi/deepseek-harness/node_modules/typescript/bin/tsc"),
];

const foundTsc = candidateTscPaths.find(p => existsSync(p));
if (foundTsc) {
  const res = spawnSync(
    process.execPath,
    [foundTsc, "--noEmit", "--project", join(webDir, "tsconfig.json")],
    { encoding: "utf8" },
  );
  if (res.status !== 0) {
    process.stderr.write(res.stdout || "");
    process.stderr.write(res.stderr || "tsc --noEmit failed\n");
    process.exit(1);
  }
}

// Always verify every TypeScript source strips cleanly into valid ESM under Node's built-in parser.
const tsFiles = await collectTsFiles(join(webDir, "src"));
for (const tsFile of tsFiles) {
  const source = await readFile(tsFile, "utf8");
  const js = stripTypeScriptTypes(source, { mode: "strip" });
  if (typeof js !== "string" || js.length === 0) {
    throw new Error(`Empty stripped output for ${tsFile}`);
  }
}
