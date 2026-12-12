import { t } from "../kernel/i18n.ts";
import {
  applyCssHighlights,
  languageFromPath,
  type HighlightTarget,
} from "../primitives/syntax-highlight.ts";
import type { ParsedDiffHunk, ParsedDiffLine } from "../models/review-diff.ts";

const pageSize = 48;
const rowCount = (hunk: ParsedDiffHunk) => Math.max(1, hunk.lines.length);

export type DiffViewMode = "unified" | "split";

let lastDiffViewMode: DiffViewMode = "unified";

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
  filePath?: string,
  initialMode: DiffViewMode = lastDiffViewMode,
): void {
  const doc = container.ownerDocument;
  const lang = languageFromPath(filePath);
  const body = doc.createElement("div");
  const total = hunks.reduce((rows, hunk) => rows + rowCount(hunk), 0);
  const pages = Math.ceil(total / pageSize);
  let mode: DiffViewMode = initialMode;
  let current = 1;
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
    unifiedBtn.className = mode === "unified" ? "rsi-btn is-active" : "rsi-btn-ghost";
    splitBtn.className = mode === "split" ? "rsi-btn is-active" : "rsi-btn-ghost";
    unifiedBtn.setAttribute("aria-pressed", String(mode === "unified"));
    splitBtn.setAttribute("aria-pressed", String(mode === "split"));
    body.dataset.diffView = mode;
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
      if (mode === "split") el.classList.add("rsi-diff-cell");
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
      if (mode === "unified") {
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

  unifiedBtn.addEventListener("click", () => {
    if (mode === "unified") return;
    mode = "unified";
    lastDiffViewMode = mode;
    syncModeButtons();
    paint(current);
  });
  splitBtn.addEventListener("click", () => {
    if (mode === "split") return;
    mode = "split";
    lastDiffViewMode = mode;
    syncModeButtons();
    paint(current);
  });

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
    field.value = "1";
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
    previous.disabled = true;
    function show(page: number): void {
      page = Number.isInteger(page) ? Math.min(pages, Math.max(1, page)) : current;
      field.value = String(page);
      if (page === current) return;
      current = page;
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
    previous.onclick = () => show(current - 1);
    next.onclick = () => show(current + 1);
    pager.append(previous, label, next);
    container.append(pager);
  }
  syncModeButtons();
  paint(1);
  container.append(body);
}
