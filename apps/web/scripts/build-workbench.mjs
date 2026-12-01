import { createHash } from "node:crypto";
import { existsSync } from "node:fs";
import { mkdir, readdir, readFile, writeFile } from "node:fs/promises";
import { createRequire, stripTypeScriptTypes } from "node:module";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";

const scriptsDir = dirname(fileURLToPath(import.meta.url));
const webDir = resolve(scriptsDir, "..");
const repoRoot = resolve(webDir, "../..");

export const MAXIMUM_WORKBENCH_TREE_BYTES = 4 * 1024 * 1024;
export const MAXIMUM_WORKBENCH_GZIP_BYTES = Math.floor(1.2 * 1024 * 1024);

function sha256Hex(bytes) {
  return createHash("sha256").update(bytes).digest("hex");
}

function resolveOptionalEsbuild() {
  const searchBases = [
    join(webDir, "package.json"),
    join(repoRoot, ".references/rsi/deepseek-harness/node_modules/.pnpm/esbuild@0.28.2/node_modules/esbuild/package.json"),
    join(repoRoot, ".references/rsiversi-dsh/package.json"),
  ];
  const out = [];
  for (const base of searchBases) {
    if (!existsSync(base)) continue;
    try {
      const req = createRequire(base);
      out.push(req("esbuild"));
    } catch {
      // Ignore unavailable candidate.
    }
  }
  return out;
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
 * Zero-dependency deterministic ESM bundler used when `esbuild` is not installed in CI,
 * rewriting relative `.ts` imports to content-hashed `.js` chunks inside `/document/`.
 */
async function buildWithNativeStrip(srcRoot) {
  const rawModules = await collectTsModules(srcRoot);
  const strippedByRel = new Map();
  for (const [rel, tsSource] of rawModules) {
    const js = stripTypeScriptTypes(tsSource, { mode: "strip" });
    strippedByRel.set(rel, js);
  }

  // Rewrite `.ts` relative specifiers to `.js` preserving exact relative module topology.
  const outputFiles = new Map();
  for (const [rel, jsSource] of strippedByRel) {
    const jsRel = rel.replace(/\.ts$/, ".js");
    const rewritten = jsSource.replace(
      /(from\s+["'])(\.\.?\/[^"']+?)\.ts(["'])/g,
      "$1$2.js$3",
    );
    outputFiles.set(`assets/${jsRel}`, Buffer.from(rewritten, "utf8"));
  }
  return {
    entryPath: "assets/main.js",
    files: outputFiles,
  };
}

export async function compileOwnedWorkbenchAssets(options = {}) {
  const minify = options.minify ?? true;
  const srcRoot = join(webDir, "src");
  const cssRaw = await readFile(join(srcRoot, "workbench.css"));
  const cssHash = sha256Hex(cssRaw).slice(0, 12);
  const cssRelPath = `assets/workbench-${cssHash}.css`;

  const files = new Map();
  files.set(cssRelPath, cssRaw);

  const candidates = resolveOptionalEsbuild();
  let entryRelPath = null;
  for (const esbuild of candidates) {
    try {
      const result = await esbuild.build({
        entryPoints: [join(srcRoot, "main.ts")],
        bundle: true,
        format: "esm",
        platform: "browser",
        target: ["es2022"],
        minify,
        write: false,
        sourcemap: false,
      });
      const jsBytes = Buffer.from(result.outputFiles[0].contents);
      const jsHash = sha256Hex(jsBytes).slice(0, 12);
      entryRelPath = `assets/main-${jsHash}.js`;
      files.set(entryRelPath, jsBytes);
      break;
    } catch {
      // Cross-mounted Windows/WSL node_modules may hold the opposite OS's native esbuild binary; try next or fallback.
    }
  }
  if (!entryRelPath) {
    const stripped = await buildWithNativeStrip(srcRoot);
    entryRelPath = stripped.entryPath;
    for (const [rel, buf] of stripped.files) {
      files.set(rel, buf);
    }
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
  for (const [rel, buf] of files) {
    const outPath = join(destination, "workbench", ...rel.split("/"));
    await mkdir(dirname(outPath), { recursive: true });
    await writeFile(outPath, buf, { mode: 0o600 });
  }
  return packed;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const outDir = process.argv[2];
  if (!outDir) {
    throw new Error("Usage: node scripts/build-workbench.mjs <output-dir> [--dev]");
  }
  const dev = process.argv.includes("--dev");
  const report = await writeOwnedWorkbenchToDirectory(resolve(outDir), { minify: !dev });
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
