import { createHash } from "node:crypto";
import { mkdir, readdir, readFile, writeFile } from "node:fs/promises";
import { stripTypeScriptTypes } from "node:module";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";

const scriptsDir = dirname(fileURLToPath(import.meta.url));
const webDir = resolve(scriptsDir, "..");

export const MAXIMUM_WORKBENCH_TREE_BYTES = 4 * 1024 * 1024;
export const MAXIMUM_WORKBENCH_GZIP_BYTES = Math.floor(1.2 * 1024 * 1024);

function sha256Hex(bytes) {
  return createHash("sha256").update(bytes).digest("hex");
}

async function collectTsModules(srcRoot) {
  const map = new Map();
  async function walk(dir) {
    const entries = (await readdir(dir, { withFileTypes: true })).sort((a, b) =>
      a.name.localeCompare(b.name),
    );
    for (const entry of entries) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) {
        await walk(full);
      } else if (entry.isFile() && entry.name.endsWith(".ts")) {
        const rel = relative(srcRoot, full).split("\\").join("/");
        map.set(rel, await readFile(full, "utf8"));
      }
    }
  }
  await walk(srcRoot);
  return map;
}

/**
 * Zero-dependency deterministic ESM builder using Node's built-in TypeScript stripper,
 * emitting identical module topology regardless of local operator caches.
 */
async function buildWithNativeStrip(srcRoot) {
  const rawModules = await collectTsModules(srcRoot);
  const outputFiles = new Map();
  for (const [rel, tsSource] of rawModules) {
    const js = stripTypeScriptTypes(tsSource, { mode: "strip" });
    const jsRel = rel.replace(/\.ts$/, ".js");
    const rewritten = js.replace(
      /(from\s+["']|import\s+["'])(\.\.?\/[^"']+?)\.ts(["'])/g,
      "$1$2.js$3",
    );
    outputFiles.set(`assets/${jsRel}`, Buffer.from(rewritten, "utf8"));
  }
  return {
    entryPath: "assets/main.js",
    files: outputFiles,
  };
}

export async function compileOwnedWorkbenchAssets(_options = {}) {
  const srcRoot = join(webDir, "src");
  const cssRaw = await readFile(join(srcRoot, "workbench.css"));
  const cssHash = sha256Hex(cssRaw).slice(0, 12);
  const cssRelPath = `assets/workbench-${cssHash}.css`;

  const files = new Map();
  files.set(cssRelPath, cssRaw);

  const stripped = await buildWithNativeStrip(srcRoot);
  const entryRelPath = stripped.entryPath;
  for (const [rel, buf] of stripped.files) {
    files.set(rel, buf);
  }

  const indexHtml = [
    "<!doctype html>",
    '<html lang="en">',
    "<head>",
    '  <meta charset="utf-8">',
    '  <meta name="viewport" content="width=device-width, initial-scale=1">',
    '  <meta name="color-scheme" content="light dark">',
    "  <title>RSIversi</title>",
    '  <link rel="icon" type="image/svg+xml" href="/logo.svg">',
    `  <link rel="stylesheet" href="/document/${cssRelPath}">`,
    `  <script type="module" src="/document/${entryRelPath}"></script>`,
    "</head>",
    "<body>",
    '  <div id="root"></div>',
    "</body>",
    "</html>",
    "",
  ].join("\n");
  files.set("index.html", Buffer.from(indexHtml, "utf8"));

  return files;
}

export function packWorkbenchTree(fileMap) {
  const sortedPaths = [...fileMap.keys()].sort((a, b) => a.localeCompare(b));
  const headerEntries = [];
  const payloadChunks = [];
  let totalPayloadBytes = 0;

  for (const path of sortedPaths) {
    const bytes = fileMap.get(path);
    headerEntries.push({
      path,
      bytes: bytes.byteLength,
      digest: sha256Hex(bytes),
      executable: false,
    });
    payloadChunks.push(bytes);
    totalPayloadBytes += bytes.byteLength;
  }

  const headerJson = Buffer.from(JSON.stringify({ format: 1, files: headerEntries }), "utf8");
  const prefix = Buffer.alloc(12);
  prefix.write("RSITREE1", 0, 8, "ascii");
  prefix.writeUInt32LE(headerJson.byteLength, 8);

  const tree = Buffer.concat([prefix, headerJson, ...payloadChunks]);
  const gz = gzipSync(tree, { level: 9 });

  if (tree.byteLength > MAXIMUM_WORKBENCH_TREE_BYTES) {
    throw new Error(
      `workbench.tree exceeds 4.0 MiB budget (${tree.byteLength} > ${MAXIMUM_WORKBENCH_TREE_BYTES})`,
    );
  }
  if (gz.byteLength > MAXIMUM_WORKBENCH_GZIP_BYTES) {
    throw new Error(
      `workbench.tree.gz exceeds 1.2 MiB budget (${gz.byteLength} > ${MAXIMUM_WORKBENCH_GZIP_BYTES})`,
    );
  }

  return {
    tree,
    gzipBytes: gz.byteLength,
    uncompressedBytes: tree.byteLength,
    totalPayloadBytes,
    indexDigest: sha256Hex(tree.subarray(0, 12 + headerJson.byteLength)),
    fileCount: sortedPaths.length,
  };
}

export async function writeOwnedWorkbenchToDirectory(destination, options = {}) {
  const files = await compileOwnedWorkbenchAssets(options);
  const packed = packWorkbenchTree(files);
  await mkdir(destination, { recursive: true });
  await writeFile(join(destination, "workbench.tree"), packed.tree, { mode: 0o600 });
  return packed;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const outDir = process.argv[2];
  if (!outDir) {
    throw new Error("Usage: node scripts/build-workbench.mjs <output-dir> [--dev]");
  }
  const report = await writeOwnedWorkbenchToDirectory(resolve(outDir));
  process.stdout.write(
    `${JSON.stringify({
      event: "owned-workbench-built",
      uncompressedBytes: report.uncompressedBytes,
      gzipBytes: report.gzipBytes,
      fileCount: report.fileCount,
      indexDigest: report.indexDigest,
    })}\n`,
  );
}
