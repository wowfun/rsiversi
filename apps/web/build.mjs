import { localPreviewDocument, pluginSandboxDocument, writeOwnedWorkbenchToDirectory } from "./scripts/build-workbench.mjs";
import { verifyDesktopDocument, verifyWebWireContracts } from "../devtools/wire-descriptors.mjs";
import { webRequirements } from "../devtools/packages.mjs";
import { copyFile, mkdir, readFile, readdir, writeFile } from "node:fs/promises";
import { dirname, isAbsolute, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const source = dirname(fileURLToPath(import.meta.url));
const output = process.argv[2];

if (!output || !isAbsolute(output)) {
  throw new Error("Provide an absolute empty output directory");
}
const options = process.argv.slice(3);
if (options.length > 1 || options.some(option => option !== "--dev")) {
  throw new Error("Usage: build.mjs /absolute/empty/directory [--dev]");
}
const profile = options.length ? "debug" : "release";

verifyWebWireContracts(join(source, "src"), webRequirements());

await mkdir(output, { recursive: true });
if ((await readdir(output)).length) {
  throw new Error("Output directory must be empty");
}

const document = await readFile(join(source, "index.html"), "utf8");
verifyDesktopDocument(document);
await writeFile(join(output, "index.html"), document);
await writeFile(join(output, "plugin-sandbox.html"), await pluginSandboxDocument());
await writeFile(join(output, "preview-local.html"), await localPreviewDocument());
await copyFile(join(source, "app.js"), join(output, "app.js"));
await copyFile(join(source, "launcher.css"), join(output, "launcher.css"));
await copyFile(join(source, "public/logo.svg"), join(output, "logo.svg"));

const wbReport = await writeOwnedWorkbenchToDirectory(output, {
  minify: profile === "release", releaseVersion: process.env.RSI_RELEASE_VERSION,
});

console.log(
  JSON.stringify({
    event: "web-built",
    directory: output,
    profile,
    workbenchBytes: wbReport.uncompressedBytes,
    fileCount: wbReport.fileCount,
  }),
);
