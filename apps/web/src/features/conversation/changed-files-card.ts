import { t } from "../../kernel/i18n.ts";
import type { createPanelDetails } from "./panel-activity.ts";
import type { ConversationEntry, ReviewChangedFile, WorkbenchController, WorkbenchModelState } from "../../models/session-store.ts";
import { createFileTypeIcon } from "../../primitives/file-type-icon.ts";
import { workspaceRelative } from "../files/file-path.ts";

type Edit = "written" | "created" | "edited" | "deleted";
export type Edits = Map<string, Edit>;

/** Only committed effects contribute. Patch failure can follow successful operations. */
export function collectEdits(entry:ConversationEntry, edits?:Edits) {
  const value = entry.toolResult?.value as {
    path?:string; replacements?:number; bytes_written?:number;
    effects?:{kind:string; path:string}[];
  } | undefined;
  if (!value) return edits;
  if (entry.toolName === "apply_patch" && Array.isArray(value.effects)) {
    for (const effect of value.effects) {
      if (!effect?.path || typeof effect.path !== "string") continue;
      const kind = effect.kind;
      const change = kind === "update" ? "edited" : kind === "add" || kind === "move_write" ? "created"
        : kind === "delete" || kind === "move_delete" ? "deleted" : undefined;
      if (change) (edits ??= new Map()).set(effect.path, change);
    }
  } else if (!entry.isError && !entry.toolResult?.is_error && typeof value.path === "string" && value.path) {
    if (entry.toolName === "write" && typeof value.bytes_written === "number") {
      (edits ??= new Map()).set(value.path, "written");
    } else if (entry.toolName === "edit" && value.replacements && value.replacements > 0) {
      (edits ??= new Map()).set(value.path, "edited");
    }
  }
  return edits;
}

export function changedFilesCard(doc: Document, turn:string, edits:Edits, workspace:string | undefined,
  open:(path:string) => void, review:(path?:string) => void, snapshot:() => WorkbenchModelState,
  hover?:ReturnType<typeof createPanelDetails>, preview?:WorkbenchController["previewWorkspaceChange"]) {
  const region = doc.createElement("section");
  region.className = "rsi-changed-files";
  region.dataset.turnId = turn;
  region.dataset.changedFiles = "";
  const single = edits.size === 1;
  if (single) region.dataset.single = "true";
  region.setAttribute("aria-label", t("changes.title"));
  const list = doc.createElement("div");
  region.append(list);
  if (edits.size > 1) {
    const header = doc.createElement("button");
    header.type = "button";
    header.textContent = t("changes.title") + " · " + edits.size;
    header.onclick = () => review();
    region.prepend(header);
  }
  function append(path:string, action:Edit, host:HTMLElement) {
    const target = workspaceRelative(path, workspace);
    const row = doc.createElement("button");
    row.type = "button";
    row.className = "rsi-edited-file";
    if (!target || !hover) row.title = path;
    if (target) row.dataset.path = target;
    if (single) {
      const base = (target ?? path).slice((target ?? path).lastIndexOf("/") + 1);
      const tile = doc.createElement("span");
      tile.className = "rsi-changed-tile";
      tile.append(createFileTypeIcon(doc, {path, size:20}));
      const titles = doc.createElement("span");
      titles.className = "rsi-changed-titles";
      const name = doc.createElement("bdi");
      const key = action === "created" ? "changes.singleCreated"
        : action === "written" ? "changes.singleWritten"
        : action === "deleted" ? "changes.singleDeleted" : "changes.singleEdited";
      name.textContent = t(key, {name: base});
      const label = doc.createElement("small");
      label.textContent = t("changes." + action);
      titles.append(name, label);
      row.append(tile, titles);
      row.onclick = () => review(target);
    } else {
      const name = doc.createElement("bdi");
      name.textContent = target ?? path;
      const label = doc.createElement("small");
      label.textContent = t("changes." + action);
      row.append(createFileTypeIcon(doc,{path, size:16}), name, label);
      row.onclick = () => target && action !== "deleted" ? open(target) : review(target);
    }
    if (target && preview && hover) {
      row.addEventListener("click",()=>hover.close(row));
      hover.bind(row, card => {
        card.dataset.changesHoverPreview = "";
        const heading = doc.createElement("bdi");
        heading.dataset.changesPreviewPath = "";
        heading.textContent = target;
        const message = doc.createElement("p");
        message.textContent = t("review.loading");
        card.append(heading,message);
        const read = new AbortController();
        void preview(turn,target,read.signal).then(result=>{
          if (read.signal.aborted || !row.isConnected) return;
          if (!result) { message.textContent = t("review.none"); return; }
          displayCounts(region,result.files);
          if (!result.hunks.length) { message.textContent = t("review.noHunks"); return; }
          message.remove();
          let left = 16;
          for (const hunk of result.hunks) {
            for (const line of hunk.lines) {
              if (!left--) return;
              const part = doc.createElement("div");
              part.className = "rsi-diff-line rsi-diff-" + line.kind;
              part.dataset.diffLine = line.kind;
              part.textContent = (line.kind === "add" ? "+" : line.kind === "del" ? "-" : " ") + line.text;
              card.append(part);
            }
          }
        }).catch(()=>{ if (!read.signal.aborted) message.textContent = t("review.none"); });
        return () => read.abort();
      });
    }
    host.append(row);
  }
  let i = 0;
  for (const [path, action] of edits) {
    if (i++ === 4) break;
    append(path, action, list);
  }
  if (edits.size > 4) {
    const rest = doc.createElement("details");
    const title = doc.createElement("summary");
    const more = t("changes.more", {count:edits.size - 4});
    title.textContent = more;
    rest.append(title);
    rest.ontoggle = () => {
      title.textContent = rest.open ? t("changes.fewer") : more;
      if (!rest.open || rest.childElementCount > 1) return;
      let i = 0;
      for (const [path, action] of edits) if (++i > 4) append(path, action, rest);
      showComparisonCounts(region, snapshot());
    };
    region.append(rest);
  }
  showComparisonCounts(region, snapshot());
  return region;
}

export function showComparisonCounts(region:HTMLElement, state:WorkbenchModelState) {
  const active = state.reviewPage?.turn === region.dataset.turnId && state.reviewPage?.phase === "complete";
  if (active) displayCounts(region,state.reviewFiles);
}

function displayCounts(region:HTMLElement, files:ReviewChangedFile[]) {
  for (const row of region.querySelectorAll<HTMLElement>(".rsi-edited-file")) {
    const file = files.find(file => row.dataset.path === file.path);
    if (file) showTotals(row, file.added, file.removed);
  }
}

export function showTotals(row:HTMLElement, added:number, removed:number) {
  let counts = row.querySelector(".rsi-turn-totals");
  if (!counts) {
    const doc = row.ownerDocument;
    counts = doc.createElement("span");
    counts.className = "rsi-turn-totals";
    counts.append(doc.createElement("span"), doc.createElement("span"));
    (row.querySelector(".rsi-changed-titles") ?? row).append(counts);
  }
  counts.firstElementChild!.textContent = "+" + added;
  counts.lastElementChild!.textContent = "−" + removed;
}
