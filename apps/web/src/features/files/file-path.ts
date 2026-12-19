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
  const suffix = /(?:#L|:)(\d+)(?:(?:C|:)\d+)?(?:-L?\d+)?$/.exec(path);
  if (suffix) path = path.slice(0, suffix.index);
  const relative = workspaceRelative(path, root);
  if (!relative) return;
  const line = suffix && Number(suffix[1]);
  return {path:relative, line:line && Number.isSafeInteger(line) ? line : undefined};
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
