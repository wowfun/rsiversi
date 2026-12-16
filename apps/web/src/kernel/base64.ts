export function decodeBase64Strict(b64: string): Uint8Array<ArrayBuffer> {
  if (/\s/.test(b64)) throw new Error("Whitespace in canonical base64 string");
  if (typeof Uint8Array.fromBase64 === "function") {
    return Uint8Array.fromBase64(b64, { lastChunkHandling: "strict" });
  }
  if (b64.length % 4 !== 0) {
    throw new Error("Invalid canonical base64 string");
  }
  const pad = b64.endsWith("==") ? 2 : b64.endsWith("=") ? 1 : 0;
  if (pad) {
    const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    const last = alphabet.indexOf(b64[b64.length - pad - 1]!);
    if ((last & (pad === 2 ? 15 : 3)) !== 0) {
      throw new Error("Noncanonical base64 trailing bits");
    }
  }
  const binary = atob(b64);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}
