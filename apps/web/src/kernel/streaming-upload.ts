/**
 * Streaming single-pass file publication over `POST /api/v2/media/publish-file`.
 * Matches `crates/rsi-api/http/src/streaming_upload.rs` and returns exact `FileRef`
 * (`crates/rsi-media/protocol/src/files.rs`).
 */
export const MAXIMUM_STREAMING_FILE_BYTES = 32 * 1024 * 1024;

export interface PublishedFileRef {
  id: string;
  name: string;
  bytes: number;
}

const utf8Encoder = new TextEncoder();

function sanitizeLeafUploadName(rawName?: string): string {
  const leaf = (rawName ?? "")
    .split(/[\\/]/)
    .pop()
    ?.replace(/[\x00-\x1f\x7f]/g, "")
    .trim();
  if (!leaf || leaf === "." || leaf === "..") {
    return "attachment.bin";
  }
  if (utf8Encoder.encode(leaf).byteLength <= 255) {
    return leaf;
  }
  let out = "";
  for (const ch of leaf) {
    if (utf8Encoder.encode(out + ch).byteLength > 255) break;
    out += ch;
  }
  return out || "attachment.bin";
}

export async function publishFileAttachment(
  file: Blob & { name?: string },
  hostEpoch: string,
  sessionId?: string | null,
  signal?: AbortSignal,
): Promise<PublishedFileRef> {
  if (!hostEpoch) {
    throw new Error("Missing host_epoch for /api/v2/media/publish-file");
  }
  if (file.size <= 0) {
    throw new Error("Attachment must not be empty");
  }
  if (file.size > MAXIMUM_STREAMING_FILE_BYTES) {
    throw new Error(
      `Attachment exceeds 32 MiB limit (${file.size} bytes > ${MAXIMUM_STREAMING_FILE_BYTES} bytes)`,
    );
  }
  const uploadName = sanitizeLeafUploadName(file.name);
  const headers: Record<string, string> = {
    "x-rsi-csrf": "1",
    "x-rsi-wire-version": "2",
    "x-rsi-host-epoch": hostEpoch,
    "x-rsi-upload-name": encodeURIComponent(uploadName),
    "content-type": "application/octet-stream",
  };
  if (sessionId) {
    headers["x-rsi-session-id"] = sessionId;
  }

  const response = await fetch("/api/v2/media/publish-file", {
    method: "POST",
    credentials: "same-origin",
    headers,
    body: file,
    signal,
  });

  const text = await response.text();
  if (!response.ok) {
    throw new Error(`Upload failed (${response.status}): ${text.slice(0, 256)}`);
  }
  const parsed = JSON.parse(text) as Record<string, unknown>;
  const id = String(parsed.id ?? "");
  const name = String(parsed.name ?? uploadName);
  const bytes = Number(parsed.bytes ?? file.size);
  if (!id || !Number.isFinite(bytes) || bytes <= 0) {
    throw new Error("Invalid FileRef returned by /api/v2/media/publish-file");
  }
  return { id, name, bytes };
}
