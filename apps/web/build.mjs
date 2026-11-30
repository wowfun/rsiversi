import { desktopBridgeDescriptor } from "./wire-descriptors.mjs";
import { spawnSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { copyFile, mkdir, readFile, readdir, unlink, writeFile } from "node:fs/promises";
import { dirname, isAbsolute, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { gunzipSync } from "node:zlib";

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

function sha256Hex(buffer) {
  return createHash("sha256").update(buffer).digest("hex");
}

function run(command, args) {
  const result = spawnSync(command, args, { cwd: root, stdio: "inherit" });
  if (result.status !== 0) {
    throw result.error ?? new Error(`${command} failed: ${result.status}`);
  }
}

async function unpackVerifiedWorkbench(destination) {
  const vendorDir = join(source, "vendor/dsh");
  const provenance = JSON.parse(await readFile(join(vendorDir, "provenance.json"), "utf8"));
  const compressed = await readFile(join(vendorDir, "workbench.tree.gz"));
  if (sha256Hex(compressed) !== provenance.archive_sha256) {
    throw new Error("Vendored DSH workbench archive SHA-256 mismatch");
  }
  const tree = gunzipSync(compressed);
  if (tree.length !== provenance.uncompressed_bytes || sha256Hex(tree) !== provenance.tree_sha256) {
    throw new Error("Vendored DSH workbench payload tree SHA-256 mismatch");
  }
  if (tree.length < 12 || tree.subarray(0, 8).toString("ascii") !== "RSITREE1") {
    throw new Error("Vendored DSH workbench payload magic mismatch");
  }
  const headerLen = tree.readUInt32LE(8);
  const indexEnd = 12 + headerLen;
  if (indexEnd > tree.length) {
    throw new Error("Vendored DSH workbench payload header truncated");
  }
  if (sha256Hex(tree.subarray(0, indexEnd)) !== provenance.index_digest) {
    throw new Error("Vendored DSH workbench index digest mismatch");
  }
  const header = JSON.parse(tree.subarray(12, indexEnd).toString("utf8"));
  if (header.format !== 1 || !Array.isArray(header.files) || header.files.length !== provenance.file_count) {
    throw new Error("Vendored DSH workbench header metadata mismatch");
  }
  const dshRoot = join(destination, "dsh");
  let offset = indexEnd;
  for (const file of header.files) {
    const slice = tree.subarray(offset, offset + file.bytes);
    if (slice.length !== file.bytes || sha256Hex(slice) !== file.digest) {
      throw new Error(`Vendored DSH workbench file digest mismatch: ${file.path}`);
    }
    offset += file.bytes;
    const targetPath = join(dshRoot, ...file.path.split("/"));
    await mkdir(dirname(targetPath), { recursive: true });
    await writeFile(targetPath, slice, { mode: 0o600 });
  }
  if (offset !== tree.length) {
    throw new Error("Vendored DSH workbench trailing bytes");
  }
  await writeFile(join(destination, "workbench.tree"), tree, { flag: "wx", mode: 0o600 });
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

await unpackVerifiedWorkbench(output);

console.log(JSON.stringify({ event: "web-built", directory: output, profile }));
