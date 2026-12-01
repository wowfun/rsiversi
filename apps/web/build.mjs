import { writeOwnedWorkbenchToDirectory } from "./scripts/build-workbench.mjs";
import { desktopBridgeDescriptor } from "./wire-descriptors.mjs";
import { spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { copyFile, mkdir, readdir, unlink, writeFile } from "node:fs/promises";
import { dirname, isAbsolute, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const source = dirname(fileURLToPath(import.meta.url));
const root = resolve(source, "../..");
const output = process.argv[2];
const family = process.env.RSI_WEB_BUNDLE_ID ?? randomBytes(32).toString("hex");
if (!/^[a-f0-9]{64}$/.test(family)) throw new Error("Invalid Web bundle identity");
process.env.RSI_WEB_BUNDLE_ID = family;
process.env.RSI_BUILD_FAMILY_SHA256 = family;
const target = resolve(root, process.env.CARGO_TARGET_DIR || "target");

if (!output || !isAbsolute(output)) {
  throw new Error("Provide an absolute empty output directory");
}
const options = process.argv.slice(3);
if (options.length > 1 || options.some(option => option !== "--dev")) {
  throw new Error("Usage: build.mjs /absolute/empty/directory [--dev]");
}
const profile = options.length ? "debug" : "release";

await mkdir(output, { recursive: true });
if ((await readdir(output)).length) {
  throw new Error("Output directory must be empty");
}

function run(command, args) {
  const result = spawnSync(command, args, { cwd: root, stdio: "inherit" });
  if (result.status !== 0) {
    throw result.error ?? new Error(`${command} failed: ${result.status}`);
  }
}

await copyFile(join(source, "index.html"), join(output, "index.html"));
await copyFile(join(source, "app.js"), join(output, "app.js"));
await copyFile(join(source, "launcher.css"), join(output, "launcher.css"));
await copyFile(join(source, "public/logo.svg"), join(output, "logo.svg"));

const documentFiles = ["app.js", "index.html", "launcher.css", "logo.svg"];
const produced = (await readdir(output)).sort();
if (JSON.stringify(produced) !== JSON.stringify(documentFiles)) {
  throw new Error("Bundle outputs differ from the compiled asset contract");
}

const compiler = spawnSync("rustc", ["--print", "host-tuple"], { cwd: root, encoding: "utf8" });
if (compiler.status !== 0) throw compiler.error ?? new Error("rustc host lookup failed");
const host = compiler.stdout.trim();
if (!host) throw new Error("rustc did not report its native host");

const bridge = await desktopBridgeDescriptor();
const documentInput = join(dirname(output), `.rsi-document-${randomBytes(12).toString("hex")}.json`);
await writeFile(
  documentInput,
  JSON.stringify({ files: documentFiles, trusted_inline_styles: false }),
  { flag: "wx" },
);

try {
  run("cargo", [
    "run",
    "--locked",
    "-p",
    "rsi-web-assets",
    "--example",
    "check_bundle",
    "--target-dir",
    target,
    "--target",
    host,
    ...(profile === "release" ? ["--release"] : []),
    "--",
    output,
    "--write-pairing",
    family,
    JSON.stringify(bridge),
    "--application-document",
    documentInput,
  ]);
} finally {
  await unlink(documentInput);
}

const wbReport = await writeOwnedWorkbenchToDirectory(output, { minify: profile === "release" });

console.log(
  JSON.stringify({
    event: "web-built",
    directory: output,
    profile,
    workbenchBytes: wbReport.uncompressedBytes,
    workbenchGzipBytes: wbReport.gzipBytes,
  }),
);
