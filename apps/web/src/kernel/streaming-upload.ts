/**
 * Streaming single-pass file publication over `POST /api/v2/media/publish-file`.
 * Enforces the 32 MiB per-file ceiling upfront before streaming bytes to `rsi-media`.
 */
export const MAXIMUM_STREAMING_FILE_BYTES = 32 * 1024 * 1024;

export interface PublishedMediaAttachment {
  media_id: string;
  sha256: string;
  bytes: number;
  media_type: string;
  filename: string;
}

export async function publishFileAttachment(
  file: Blob & { name?: string },
  signal?: AbortSignal,
): Promise<PublishedMediaAttachment> {
  if (file.size > MAXIMUM_STREAMING_FILE_BYTES) {
    throw new Error(
      `Attachment exceeds 32 MiB limit (${file.size} bytes > ${MAXIMUM_STREAMING_FILE_BYTES} bytes)`,
    );
  }
  const filename = file.name && file.name.trim() ? file.name.trim() : "attachment.bin";
  const contentType = file.type && file.type.trim() ? file.type.trim() : "application/octet-stream";

  const response = await fetch("/api/v2/media/publish-file", {
    method: "POST",
    credentials: "same-origin",
    headers: {
      "x-rsi-csrf": "1",
      "x-rsi-wire-version": "2",
      "content-type": contentType,
      "x-rsi-filename": encodeURIComponent(filename),
    },
    body: file,
    signal,
  });

  const text = await response.text();
  if (!response.ok) {
    throw new Error(`Upload failed (${response.status}): ${text.slice(0, 256)}`);
  }
  const parsed = JSON.parse(text) as Record<string, unknown>;
  return {
    media_id: String(parsed.media_id ?? parsed.id ?? ""),
    sha256: String(parsed.sha256 ?? ""),
    bytes: Number(parsed.bytes ?? file.size),
    media_type: String(parsed.media_type ?? contentType),
    filename,
  };
}
