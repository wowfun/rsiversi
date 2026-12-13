import { t } from "../kernel/i18n.ts";
import {
  applyCssHighlights,
  languageFromPath,
  type HighlightTarget,
} from "../primitives/syntax-highlight.ts";
import type { ParsedDiffHunk, ParsedDiffLine } from "../models/review-diff.ts";

const pageSize = 48;

export interface ReviewView {
  mode: "unified" | "split";
  page: number;
  unifiedPages?: number;
  split?: { pages: number; layouts: (SplitLayout | undefined)[] };
}

interface Replacement {
  row: number;
  removed: number;
  added: number;
  end: number;
}

interface SplitLayout {
  rows: number;
  replacements: Replacement[];
}

// One range per replacement. A page can begin in the middle of either
// side, so its own slice of the unified lines cannot establish alignment.
export function splitLayout({lines, oldLines, newLines}: ParsedDiffHunk): SplitLayout | undefined {
  if (!oldLines || !newLines) return;
  let replacements: Replacement[] | undefined;
  let paired = 0;
  for (let i = 0; i < lines.length;) {
    const removed = i;
    if (lines[i++]!.kind !== "del") continue;
    while (i < lines.length && lines[i]!.kind === "del") i++;
    const added = i;
    while (i < lines.length && lines[i]!.kind === "add") i++;
    if (i === added) continue;
    replacements ??= [];
    replacements.push({row: removed - paired, removed, added, end: i});
    paired += Math.min(added - removed, i - added);
  }
  if (replacements) return {rows: lines.length - paired, replacements};
}

export function visitSplitRows(
  lines: readonly ParsedDiffLine[], layout: SplitLayout | undefined, start: number, end: number,
  emit: (left: ParsedDiffLine | null, right: ParsedDiffLine | null) => void,
): void {
  let skip = 0;
  function singleLines(until: number) {
    while (start < until) {
      const line = lines[start++ + skip]!;
      emit(line.kind === "add" ? null : line, line.kind === "del" ? null : line);
    }
  }
  if (layout) {
    const runs = layout.replacements;
    let first = 0;
    if (start) {
      // Start with the last replacement at or before this page. Its source
      // offset already accounts for every pair collapsed on earlier pages.
      let high = runs.length;
      while (first + 1 < high) {
        const mid = Math.floor((first + high) / 2);
        if (runs[mid]!.row <= start) first = mid;
        else high = mid;
      }
      skip = runs[first]!.removed - runs[first]!.row;
    }
    for (let i = first; i < runs.length; i++) {
      const run = runs[i]!;
      if (run.row >= end) break;
      singleLines(run.row);
      const deleted = run.added - run.removed;
      const inserted = run.end - run.added;
      const limit = Math.min(end, run.row + Math.max(deleted, inserted));
      while (start < limit) {
        const offset = start++ - run.row;
        emit(
          offset < deleted ? lines[run.removed + offset]! : null,
          offset < inserted ? lines[run.added + offset]! : null,
        );
      }
      skip += Math.min(deleted, inserted);
    }
  }
  singleLines(end);
}

export function renderReviewLines(
  container: HTMLElement,
  hunks: ParsedDiffHunk[],
  view: ReviewView,
  filePath?: string,
): void {
  const doc = container.ownerDocument;
  const lang = languageFromPath(filePath);
  const body = doc.createElement("div");
  const unifiedPages = view.unifiedPages ??= Math.ceil(
    hunks.reduce((total, hunk) => total + Math.max(1, hunk.lines.length), 0) / pageSize,
  );
  let split: ReviewView["split"];
  let pages: number;
  let updatePager: (() => void) | undefined;
  const rowCount = (index: number) => Math.max(1, split?.layouts[index]?.rows ?? hunks[index]!.lines.length);

  function alignHunks() {
    let count = 0;
    const layouts = hunks.map(hunk => {
      const layout = splitLayout(hunk);
      count += Math.max(1, layout?.rows ?? hunk.lines.length);
      return layout;
    });
    return {pages: Math.ceil(count / pageSize), layouts};
  }

  let firstHunk = 0;
  let firstRow = 0;

  const toolbar = doc.createElement("div");
  toolbar.className = "rsi-diff-toolbar";
  toolbar.setAttribute("role", "group");
  toolbar.setAttribute("aria-label", t("review.viewMode"));
  const unifiedBtn = doc.createElement("button");
  const splitBtn = doc.createElement("button");
  unifiedBtn.type = splitBtn.type = "button";
  unifiedBtn.dataset.diffMode = "unified";
  splitBtn.dataset.diffMode = "split";
  unifiedBtn.textContent = t("review.unified");
  splitBtn.textContent = t("review.split");
  toolbar.append(unifiedBtn, splitBtn);
  container.append(toolbar);

  function syncMode() {
    split = view.mode === "split" ? view.split ??= alignHunks() : undefined;
    pages = split?.pages ?? unifiedPages;
    view.page = Math.min(view.page, pages);
    firstHunk = firstRow = 0;
    updatePager?.();
    unifiedBtn.className = view.mode === "unified" ? "rsi-btn is-active" : "rsi-btn-ghost";
    splitBtn.className = view.mode === "split" ? "rsi-btn is-active" : "rsi-btn-ghost";
    unifiedBtn.setAttribute("aria-pressed", String(view.mode === "unified"));
    splitBtn.setAttribute("aria-pressed", String(view.mode === "split"));
    body.dataset.diffView = view.mode;
  }

  function paint(page: number): void {
    const start = (page - 1) * pageSize;
    while (start < firstRow) {
      firstHunk--;
      firstRow -= rowCount(firstHunk);
    }
    while (firstHunk + 1 < hunks.length && start >= firstRow + rowCount(firstHunk)) {
      firstRow += rowCount(firstHunk);
      firstHunk++;
    }
    let skip = start - firstRow;
    let left = pageSize;
    const contents = doc.createDocumentFragment();
    const highlightTargets: HighlightTarget[] = [];

    function cell(line: ParsedDiffLine | null, number: number | null) {
      const el = doc.createElement("div");
      if (!line) {
        el.className = "rsi-diff-cell rsi-diff-empty";
        return el;
      }
      el.className = `rsi-diff-line rsi-diff-${line.kind}`;
      if (view.mode === "split") el.classList.add("rsi-diff-cell");
      if (number !== null) el.dataset.ln = String(number);
      const prefix = line.kind === "add" ? "+" : line.kind === "del" ? "-" : line.kind === "context" ? " " : "";
      const textNode = doc.createTextNode(prefix + line.text);
      el.append(textNode);
      if (lang !== "text" && line.kind !== "meta") {
        highlightTargets.push({textNode, text:line.text, offset:prefix.length});
      }
      return el;
    }

    for (let index = firstHunk; index < hunks.length && left > 0; index++) {
      const hunk = hunks[index]!;
      const take = Math.min(left, rowCount(index) - skip);
      const header = doc.createElement("div");
      header.className = "rsi-diff-header";
      header.textContent = hunk.header;
      contents.append(header);
      if (hunk.truncation === "line_too_long") {
        const warning = doc.createElement("div");
        warning.className = "rsi-diff-warn";
        warning.textContent = t("review.truncatedLine");
        contents.append(warning);
      }
      const end = hunk.lines.length ? skip + take : 0;
      const pre = doc.createElement("pre");
      pre.className = "rsi-diff-lines";
      if (!split) {
        for (let i = skip; i < end; i++) {
          const line = hunk.lines[i]!;
          pre.append(cell(line, line.newLine ?? line.oldLine));
        }
      } else {
        visitSplitRows(hunk.lines, split.layouts[index], skip, end, (left, right) => {
          const row = doc.createElement("div");
          row.className = "rsi-diff-split-row";
          row.append(cell(left, left?.oldLine ?? null), cell(right, right?.newLine ?? null));
          pre.append(row);
        });
      }
      contents.append(pre);
      left -= take;
      skip = 0;
    }
    body.replaceChildren(contents);
    applyCssHighlights(highlightTargets, lang);
  }

  function choose(mode: ReviewView["mode"]) {
    if (mode === view.mode) return;
    view.mode = mode;
    syncMode();
    paint(view.page);
  }
  unifiedBtn.onclick = () => choose("unified");
  splitBtn.onclick = () => choose("split");

  if (unifiedPages > 1) {
    const pager = doc.createElement("div");
    pager.className = "rsi-diff-pager";
    const label = doc.createElement("label");
    const field = doc.createElement("input");
    field.type = "number";
    field.className = "rsi-input";
    field.inputMode = "numeric";
    field.min = "1";
    field.setAttribute("aria-label", t("review.diffPage"));
    const total = doc.createTextNode("");
    label.append(t("review.diffPage"), field, total);
    const previous = doc.createElement("button");
    const next = doc.createElement("button");
    previous.type = next.type = "button";
    previous.className = next.className = "rsi-btn";
    previous.textContent = "‹";
    next.textContent = "›";
    previous.setAttribute("aria-label", previous.title = t("page.previous"));
    next.setAttribute("aria-label", next.title = t("page.next"));
    updatePager = () => {
      pager.hidden = pages === 1;
      field.max = String(pages);
      field.value = String(view.page);
      total.data = ` / ${pages}`;
      previous.disabled = view.page === 1;
      next.disabled = view.page === pages;
    };
    function show(page: number): void {
      page = Number.isInteger(page) ? Math.min(pages, Math.max(1, page)) : view.page;
      field.value = String(page);
      if (page === view.page) return;
      view.page = page;
      paint(page);
      if ((page === 1 && doc.activeElement === previous) || (page === pages && doc.activeElement === next)) {
        field.focus({ preventScroll: true });
      }
      previous.disabled = page === 1;
      next.disabled = page === pages;
    }
    field.onchange = () => show(field.valueAsNumber);
    field.onkeydown = event => {
      if (event.key === "Enter" && !event.isComposing) show(field.valueAsNumber);
    };
    previous.onclick = () => show(view.page - 1);
    next.onclick = () => show(view.page + 1);
    pager.append(previous, label, next);
    container.append(pager);
  }
  syncMode();
  paint(view.page);
  container.append(body);
}
