import { t } from "../kernel/i18n.ts";
import {
  applyCssHighlights,
  languageFromPath,
  type HighlightTarget,
} from "../primitives/syntax-highlight.ts";
import type { ParsedDiffHunk, ParsedDiffLine } from "../models/review-diff.ts";

const pageSize = 48;
const rowCount = (hunk: ParsedDiffHunk) => Math.max(1, hunk.lines.length);

export interface ReviewView {
  mode: "unified" | "split";
  page: number;
  pages?: number;
}

interface SplitDiffRow {
  readonly left: ParsedDiffLine | null;
  readonly right: ParsedDiffLine | null;
}

export function pairSplitRows(lines: readonly ParsedDiffLine[], start: number, end: number): SplitDiffRow[] {
  const rows: SplitDiffRow[] = [];
  let i = start;
  while (i < end) {
    const line = lines[i]!;
    if (line.kind === "del") {
      let del = i;
      while (i < end && lines[i]!.kind === "del") i++;
      const addStart = i;
      while (i < end && lines[i]!.kind === "add") i++;
      for (let add = addStart; del < addStart || add < i; del++, add++) {
        rows.push({ left: del < addStart ? lines[del]! : null, right: add < i ? lines[add]! : null });
      }
    } else {
      rows.push({left: line.kind === "add" ? null : line, right: line});
      i++;
    }
  }
  return rows;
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
  const pages = view.pages ??= Math.ceil(hunks.reduce((rows, hunk) => rows + rowCount(hunk), 0) / pageSize);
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

  function syncModeButtons() {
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
      firstRow -= rowCount(hunks[firstHunk]!);
    }
    while (firstHunk + 1 < hunks.length && start >= firstRow + rowCount(hunks[firstHunk]!)) {
      firstRow += rowCount(hunks[firstHunk]!);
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
      const take = Math.min(left, rowCount(hunk) - skip);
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
      const end = Math.min(skip + take, hunk.lines.length);
      const pre = doc.createElement("pre");
      pre.className = "rsi-diff-lines";
      if (view.mode === "unified") {
        for (let i = skip; i < end; i++) {
          const line = hunk.lines[i]!;
          pre.append(cell(line, line.newLine ?? line.oldLine));
        }
      } else {
        for (const {left, right} of pairSplitRows(hunk.lines, skip, end)) {
          const row = doc.createElement("div");
          row.className = "rsi-diff-split-row";
          row.append(cell(left, left?.oldLine ?? null), cell(right, right?.newLine ?? null));
          pre.append(row);
        }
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
    syncModeButtons();
    paint(view.page);
  }
  unifiedBtn.onclick = () => choose("unified");
  splitBtn.onclick = () => choose("split");

  if (pages > 1) {
    const pager = doc.createElement("div");
    pager.className = "rsi-diff-pager";
    const label = doc.createElement("label");
    const field = doc.createElement("input");
    field.type = "number";
    field.className = "rsi-input";
    field.inputMode = "numeric";
    field.min = "1";
    field.max = String(pages);
    field.value = String(view.page);
    field.setAttribute("aria-label", t("review.diffPage"));
    label.append(t("review.diffPage"), field, ` / ${pages}`);
    const previous = doc.createElement("button");
    const next = doc.createElement("button");
    previous.type = next.type = "button";
    previous.className = next.className = "rsi-btn";
    previous.textContent = "‹";
    next.textContent = "›";
    previous.setAttribute("aria-label", previous.title = t("page.previous"));
    next.setAttribute("aria-label", next.title = t("page.next"));
    previous.disabled = view.page === 1;
    next.disabled = view.page === pages;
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
  syncModeButtons();
  paint(view.page);
  container.append(body);
}
