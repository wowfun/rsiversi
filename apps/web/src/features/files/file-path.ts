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
