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
