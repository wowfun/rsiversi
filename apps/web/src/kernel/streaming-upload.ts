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

function boundedLeafName(name: string): string {
  // Each UTF-16 code unit needs at most three UTF-8 bytes.
  if (name.length * 3 > 255) {
    const {read} = utf8Encoder.encodeInto(name, new Uint8Array(255));
    name = name.slice(0, read);
  }
  return name.replace(/[. ]+$/u, "");
}

function sanitizeLeafUploadName(rawName = ""): string {
  const start = Math.max(rawName.lastIndexOf("/"), rawName.lastIndexOf("\\")) + 1;
  const name = boundedLeafName(rawName.slice(start).replace(/[\x00-\x1f\x7f]/g, "").replace(/[<>:"|?*]/g, "_").trim());
  if (/^(?:con|prn|aux|nul|(?:com|lpt)[1-9¹²³]) *(?:\.|$)/iu.test(name)) return boundedLeafName("_" + name);
  return name || "attachment.bin";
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

  if (!response.ok) {
    const text = await response.text();
    throw new Error(`Upload failed (${response.status}): ${text.slice(0, 256)}`);
  }
  const ref: Partial<PublishedFileRef> | null = await response.json();
  if (typeof ref?.id !== "string" || !/^[0-9a-f]{64}$/.test(ref.id) ||
      ref.name !== uploadName || ref.bytes !== file.size) {
    throw new Error("Invalid FileRef returned by /api/v2/media/publish-file");
  }
  return { id: ref.id, name: ref.name, bytes: ref.bytes };
}
