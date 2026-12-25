import { t } from "./i18n.ts";
import { utf8Prefix } from "./utf8.ts";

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

function boundedLeafName(name: string): string {
  return utf8Prefix(name, 255).replace(/[. ]+$/u, "");
}

function sanitizeLeafUploadName(rawName = ""): string {
  const start = Math.max(rawName.lastIndexOf("/"), rawName.lastIndexOf("\\")) + 1;
  const name = boundedLeafName(rawName.slice(start).replace(/[\x00-\x1f\x7f]/g, "").replace(/[<>:"|?*]/g, "_").trim());
  if (/^(?:con|prn|aux|nul|(?:com|lpt)[1-9¹²³]) *(?:\.|$)/iu.test(name)) return boundedLeafName("_" + name);
  return name || "attachment.bin";
}

export class AttachmentRefused extends Error {}

const INITIAL_NATIVE_FETCH =
  typeof fetch === "function" && Function.prototype.toString.call(fetch).includes("[native code]")
    ? fetch
    : undefined;
const INITIAL_NATIVE_XHR =
  typeof XMLHttpRequest === "function" && Function.prototype.toString.call(XMLHttpRequest).includes("[native code]")
    ? XMLHttpRequest
    : undefined;

export async function publishFileAttachment(
  file: Blob & { name?: string },
  {hostEpoch, deviceId}: {hostEpoch: string; deviceId: string},
  sessionId?: string | null,
  signal?: AbortSignal,
  progress?: (loaded: number) => void,
): Promise<PublishedFileRef> {
  if (file.size > MAXIMUM_STREAMING_FILE_BYTES) {
    throw new AttachmentRefused(t("composer.uploadLimit"));
  }
  const uploadName = sanitizeLeafUploadName(file.name);
  const headers: Record<string, string> = {
    "x-rsi-csrf": "1",
    "x-rsi-wire-version": "2",
    "x-rsi-host-epoch": hostEpoch,
    "x-rsi-expected-device": deviceId,
    "x-rsi-upload-name": encodeURIComponent(uploadName),
    "content-type": "application/octet-stream",
  };
  if (sessionId) {
    headers["x-rsi-session-id"] = sessionId;
  }

  signal?.throwIfAborted();
  const useFastFetch =
    file.size <= 256 * 1024 &&
    INITIAL_NATIVE_FETCH !== undefined &&
    INITIAL_NATIVE_XHR !== undefined &&
    fetch === INITIAL_NATIVE_FETCH &&
    XMLHttpRequest === INITIAL_NATIVE_XHR;
  const ref = useFastFetch
    ? await (async () => {
        let response: Response;
        try {
          response = await fetch("/api/v2/media/publish-file", {
            method: "POST",
            headers,
            body: file,
            credentials: "same-origin",
            signal,
          });
        } catch (error) {
          if (signal?.aborted) throw signal.reason ?? error;
          throw new Error(t("composer.uploadFailed"));
        }
        const code = response.status;
        if (code >= 200 && code < 300) {
          progress?.(file.size);
          return (await response.json().catch(() => null)) as Partial<PublishedFileRef> | null;
        }
        if ([400, 413, 415, 422].includes(code)) {
          throw new AttachmentRefused(t("composer.uploadRefused", { code }));
        }
        throw new Error(t("composer.uploadFailed") + " (HTTP " + code + ")");
      })()
    : await new Promise<Partial<PublishedFileRef> | null>((resolve, reject) => {
        const request = new XMLHttpRequest();
        request.open("POST", "/api/v2/media/publish-file");
        request.responseType = "json";
        for (const [key, value] of Object.entries(headers)) request.setRequestHeader(key, value);
        const cancel = () => request.abort();
        signal?.addEventListener("abort", cancel, {once:true});
        request.onloadend = () => signal?.removeEventListener("abort", cancel);
        request.onabort = () => reject(signal?.reason);
        request.onerror = () => reject(new Error(t("composer.uploadFailed")));
        request.onload = () => {
          const code = request.status;
          if (code >= 200 && code < 300) resolve(request.response);
          else if ([400, 413, 415, 422].includes(code)) reject(new AttachmentRefused(t("composer.uploadRefused", {code})));
          else reject(new Error(t("composer.uploadFailed") + " (HTTP " + code + ")"));
        };
        if (progress) request.upload.onprogress = event => progress(event.loaded);
        request.send(file);
      });
  if (typeof ref?.id !== "string" || !/^[0-9a-f]{64}$/.test(ref.id) ||
      ref.name !== uploadName || ref.bytes !== file.size) {
    throw new Error("Invalid FileRef returned by /api/v2/media/publish-file");
  }
  return { id: ref.id, name: ref.name, bytes: ref.bytes };
}
