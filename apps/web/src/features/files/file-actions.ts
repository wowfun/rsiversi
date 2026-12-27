/** Both Session export and Files open the picker on the activating gesture. */
export function saveFilePicker(doc: Document) {
  const win = doc.defaultView as (Window & {
    showSaveFilePicker?: (options: Record<string, unknown>) => Promise<FileSystemFileHandle>;
  }) | null;
  const picker = win?.showSaveFilePicker;
  if (typeof picker !== "function") return;
  return (options: Record<string, unknown>) => picker.call(win, options).catch((error: unknown) => {
    if (error instanceof DOMException && error.name === "AbortError") return null;
    throw error;
  });
}

export function fileBlob(bytes: Uint8Array<ArrayBuffer>, mime: string): Blob {
  return new Blob([bytes], {type: mime || "application/octet-stream"});
}

export async function saveFile(
  handle: FileSystemFileHandle,
  url: string,
  signal: AbortSignal,
): Promise<void> {
  const response = await fetch(url, {signal, mode:"same-origin", redirect:"error"});
  if (response.status !== 200 || !response.body) throw new Error("File unavailable");
  await response.body.pipeTo(await handle.createWritable(), {signal});
}

async function clipboardPng(blob: Blob, signal: AbortSignal): Promise<Blob> {
  signal.throwIfAborted();
  if (blob.type === "image/png") return blob;
  if (blob.type === "image/svg+xml") throw new Error("Raster image required");
  const bitmap = await createImageBitmap(blob);
  try {
    signal.throwIfAborted();
    const canvas = document.createElement("canvas");
    canvas.width = bitmap.width;
    canvas.height = bitmap.height;
    const context = canvas.getContext("2d");
    if (!context) throw new Error("Image conversion unavailable");
    context.drawImage(bitmap, 0, 0);
    return await new Promise<Blob>((resolve, reject) => canvas.toBlob(value => {
      if (value) resolve(value);
      else reject(new Error("Image conversion failed"));
    }, "image/png"));
  } finally {
    bitmap.close();
  }
}

export async function copyImage(blob: Promise<Blob>, signal: AbortSignal): Promise<void> {
  const png = blob.then(source => clipboardPng(source, signal));
  return navigator.clipboard.write([new ClipboardItem({"image/png": png})]);
}
