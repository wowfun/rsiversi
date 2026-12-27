const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

export function workspacePathHex(text: string): string {
  return encoder.encode(text).toHex();
}

/** Text-only actions cannot address a path containing non-UTF-8 filename bytes. */
export function workspacePathText(hex: string): string | null {
  try {
    return decoder.decode(Uint8Array.fromHex(hex));
  } catch {
    return null;
  }
}

/** Only canonical, exact workspace paths can cross the text-only app boundary. */
export function localFileTarget(root: string | undefined, path: string | null): string | null {
  if (!root || !path || /(?:^|\/)\.{0,2}(?:\/|$)|\0/.test(path)) return null;
  const windows = !root.startsWith("/");
  if (windows && /[\\:]/.test(path)) return null;
  const separator = root.endsWith("/") || (windows && root.endsWith("\\")) ? "" : "/";
  return root + separator + path;
}

/** Interpret a Markdown destination within the current workspace only. */
export function workspaceLink(href: string, root?: string) {
  let path: string;
  try { path = decodeURIComponent(href); }
  catch { return; }
  const file = fileLocation(path);
  const relative = workspaceRelative(file.path, root);
  if (relative) return {path:relative, line:file.line};
}

/** Raw file labels and Markdown destinations share one-based source location suffixes. */
export function fileLocation(path:string) {
  const suffix = /(?:#L|:)(\d+)(?:(?:C|:)\d+)?(?:-L?\d+)?$/.exec(path);
  if (!suffix) return {path};
  const line = Number(suffix[1]);
  return {path:path.slice(0,suffix.index), line:line && Number.isSafeInteger(line) ? line : undefined};
}

export function workspaceRelative(path:string, root?:string) {
  if (/^file:\/\/\//i.test(path)) path = path.slice(7).replace(/^\/(?=[A-Za-z]:[\\/])/, "");
  if (/^[a-z]:[\\/]/i.test(path) || root?.includes("\\")) path = path.replaceAll("\\", "/");
  if (path.startsWith("/") || /^[a-z]:\//i.test(path)) {
    const prefix = root?.replaceAll("\\", "/").replace(/\/?$/, "/");
    if (!prefix || !path.startsWith(prefix)) return;
    path = path.slice(prefix.length);
  }
  path = path.replace(/^(?:\.\/)+/, "");
  if (!path || /(?:^|\/)\.{0,2}(?:\/|$)|[\\:#?\0\r\n]/.test(path)) return;
  return path;
}

/** Decode a document-relative link once, allowing parents only within the workspace. */
export function relativeAsset(documentPath:string, reference:string):string | undefined {
  const end = reference.search(/[?#]/);
  let path:string;
  try { path = decodeURIComponent(end < 0 ? reference : reference.slice(0,end)); }
  catch { return; }
  if (!path || path.startsWith("/") || /[\\:\0\r\n]/.test(path)) return;
  const parts = documentPath.split("/");
  parts.pop();
  for (const part of path.split("/")) {
    if (part === "..") {
      if (!parts.length) return;
      parts.pop();
    } else if (part && part !== ".") parts.push(part);
  }
  return parts.length ? parts.join("/") : undefined;
}
