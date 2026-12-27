import { FILES_API } from "../../kernel/wire-contracts.ts";
import type { SessionViewController } from "../../models/session-store.ts";
import type { MarkdownFiles } from "../../plugins/markdown.ts";
import { icon } from "../../primitives/icon.ts";
import { pathMentions } from "../composer/mentions.ts";
import { fileLocation, workspacePathHex, workspaceRelative } from "../files/file-path.ts";
import type { RenderRun } from "../secret-mask/user-message.ts";

type Presence = "file" | "directory" | "absent" | "unavailable";
interface Occurrence { raw:Text; folder:boolean; line?:number }
type View = Pick<SessionViewController, "mux" | "signal" | "targetSessionId">;

/** One cache per observed Session. Inconclusive lookups retry on the next mount. */
export function createUserPathRuns({mux, signal, targetSessionId:target}:View, files:MarkdownFiles) {
  const known = new Map<string, Presence>();
  const pending = new Map<string, Occurrence[]>();
  signal.addEventListener("abort", () => { known.clear(); pending.clear(); }, {once:true});

  function show(path:string, {raw, folder, line}:Occurrence, kind:Presence) {
    if (kind !== (folder ? "directory" : "file")) return;
    const doc = raw.ownerDocument;
    const chip = doc.createElement(folder ? "span" : "button");
    chip.dataset.refChip = folder ? "folder" : "file";
    chip.title = raw.data;
    const name = path.slice(path.lastIndexOf("/") + 1);
    chip.append(icon(doc, folder ? "folder" : "file"), line ? name + "#L" + line : name);
    if (!folder) {
      chip.setAttribute("type", "button");
      chip.setAttribute("aria-label", raw.data);
      chip.onclick = event => {
        if (signal.aborted || event.detail > 1 || event.detail && doc.getSelection()?.isCollapsed === false) return;
        files.open(path, line);
      };
    }
    raw.replaceWith(chip);
  }

  async function flush() {
    // Keep in-flight names in the queue so new occurrences share the same read.
    while (pending.size && !signal.aborted) {
      const batch:string[] = [];
      const input:string[] = [];
      let hexLength = 0;
      for (const [path, nodes] of pending) {
        if (!nodes.some(item => item.raw.isConnected)) {
          pending.delete(path);
          continue;
        }
        const hex = workspacePathHex(path);
        if (hex.length > 32768) {
          pending.delete(path);
          continue;
        }
        if (hexLength + hex.length > 32768) break;
        hexLength += hex.length;
        input.push(hex);
        batch.push(path);
        if (batch.length === 256) break;
      }
      if (!input.length) return;
      const reply = await mux.call<{body:Presence[]}>(
        `/api/v2/${FILES_API}/files/presence/1/read`, {target, input}, signal,
      ).catch(() => undefined);
      if (signal.aborted) return;
      const result = reply?.body;
      for (const [index,path] of batch.entries()) {
        const nodes = pending.get(path)!;
        pending.delete(path);
        const kind = result?.length === batch.length && result[index];
        if (kind !== "file" && kind !== "directory" && kind !== "absent") continue;
        known.set(path, kind);
        for (const node of nodes) if (node.raw.isConnected) show(path, node, kind);
      }
    }
  }

  const run:RenderRun = (host, kind, text, offset, source) => {
    if (kind === "secret") return;
    let cursor = 0;
    for (const {label, start, end} of pathMentions(text)) {
      // Reject partial names on either side of a masked range.
      if (!start && offset || end === text.length && offset + end !== source.length) continue;
      const folder = label.endsWith("/");
      const file = fileLocation(folder ? label.slice(1, -1) : label.slice(1));
      const path = workspaceRelative(file.path, files.root);
      if (!path) continue;
      const state = known.get(path);
      if (state === "absent") continue;
      const raw = host.ownerDocument.createTextNode(text.slice(start,end));
      host.append(text.slice(cursor,start), raw);
      cursor = end;
      const node = {raw, folder, line:file.line};
      if (state) show(path,node,state);
      else {
        const waiting = pending.get(path);
        if (waiting) waiting.push(node);
        else {
          if (!pending.size) queueMicrotask(flush);
          pending.set(path,[node]);
        }
      }
    }
    if (cursor < text.length) host.append(text.slice(cursor));
  };
  return {signal, run};
}
