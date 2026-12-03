import { t } from "../kernel/i18n.ts";
import type { MuxClient } from "../kernel/mux-client.ts";

import { FILES_API } from "../models/session-store.ts";

interface TreeEntry {
  name: string;
  path: string;
  kind: "file" | "directory";
}

interface TreePage {
  entries: TreeEntry[];
  total: number;
  truncated: boolean;
}

export function mountWorkspaceFiles(
  content: HTMLElement, mux: MuxClient, target: { session_id: string; header_key: string },
): () => void {
  const doc = content.ownerDocument;
  const lifetime = new AbortController();
  const tree = doc.createElement("div");
  const preview = doc.createElement("section");
  preview.className = "rsi-file-preview";
  preview.hidden = true;
  content.append(tree, preview);
  let read: AbortController | undefined;

  function button(label: string) {
    const node = doc.createElement("button");
    node.type = "button";
    node.className = "rsi-btn-ghost";
    node.textContent = label;
    return node;
  }

  async function open(entry: TreeEntry, opener: HTMLButtonElement) {
    read?.abort();
    const request = new AbortController();
    read = request;
    tree.hidden = true;
    preview.hidden = false;
    const back = button(t("files.close"));
    back.addEventListener("click", () => {
      request.abort();
      preview.replaceChildren();
      preview.hidden = true;
      tree.hidden = false;
      opener.focus();
    });
    const heading = doc.createElement("strong");
    heading.textContent = entry.name;
    const status = doc.createElement("p");
    status.setAttribute("role", "status");
    status.textContent = t("files.loading");
    preview.replaceChildren(back, heading, status);
    back.focus();
    try {
      const endpoint = /\.(?:png|jpe?g|gif|webp|bmp|ico|svg)$/i.test(entry.name) ? "image" : "document";
      const { jsonBytes, binaryBytes } = await mux.callRaw(
        `/api/v2/${FILES_API}/files/${endpoint}/2/read`, { target, input: entry.path }, request.signal,
      );
      if (request.signal.aborted) return;
      const mime: string = JSON.parse(new TextDecoder().decode(jsonBytes));
      const frame = doc.createElement("iframe");
      frame.title = entry.name;
      frame.setAttribute("sandbox", "allow-scripts");
      frame.addEventListener("load", () => {
        frame.contentWindow?.postMessage({
          name: entry.name, mime, bytes: binaryBytes, theme: doc.documentElement.dataset.theme,
        }, "*", [binaryBytes.buffer as ArrayBuffer]);
      }, { once: true });
      frame.src = "/preview-local.html";
      status.replaceWith(frame);
    } catch (error) {
      if (!request.signal.aborted) status.textContent = `${t("files.previewFailed")} ${error instanceof Error ? error.message : error}`;
    }
  }

  function directory(container: HTMLElement, path: string) {
    const list = doc.createElement("ul");
    list.className = "rsi-file-list";
    const status = doc.createElement("p");
    status.setAttribute("role", "status");
    const more = button(t("files.more"));
    container.append(list, status, more);
    let offset = 0;
    async function load() {
      more.disabled = true;
      more.hidden = true;
      status.textContent = t("files.loading");
      try {
        const { body } = await mux.call<{ body: TreePage }>(
          `/api/v2/${FILES_API}/files/tree/1/read`,
          { target, input: { path, offset, maximum: 200 } }, lifetime.signal,
        );
        if (lifetime.signal.aborted) return;
        for (const entry of body.entries) {
          const row = doc.createElement("li");
          if (entry.kind === "directory") {
            const details = doc.createElement("details");
            const summary = doc.createElement("summary");
            summary.textContent = entry.name;
            details.append(summary);
            details.addEventListener("toggle", function expand() {
              if (!details.open) return;
              details.removeEventListener("toggle", expand);
              directory(details, entry.path);
            });
            row.append(details);
          } else {
            const file = button(entry.name);
            file.addEventListener("click", () => void open(entry, file));
            row.append(file);
          }
          list.append(row);
        }
        offset += body.entries.length;
        more.hidden = offset >= body.total || !body.entries.length;
        more.textContent = t("files.more");
        status.textContent = body.truncated ? t("files.truncated") : body.total ? "" : t("files.empty");
      } catch (error) {
        if (lifetime.signal.aborted) return;
        status.textContent = error instanceof Error ? error.message : String(error);
        more.textContent = t("files.retry");
        more.hidden = false;
      } finally {
        more.disabled = false;
      }
    }
    more.addEventListener("click", () => void load());
    void load();
  }
  directory(tree, "");
  return () => {
    lifetime.abort();
    read?.abort();
  };
}
