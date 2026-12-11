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

export interface NumberedDiffLine {
  readonly line: ParsedDiffLine;
  readonly oldLine: number | null;
  readonly newLine: number | null;
}

export interface SplitDiffRow {
  readonly left: NumberedDiffLine | null;
  readonly right: NumberedDiffLine | null;
}

export function parseHunkLineStarts(header: string): { oldStart: number; newStart: number } {
  const match = /^@@\s+-(\d+)(?:,\d+)?\s+\+(\d+)(?:,\d+)?\s+@@/.exec(header);
  if (!match) return { oldStart: 1, newStart: 1 };
  return { oldStart: Number(match[1]), newStart: Number(match[2]) };
}

export function numberHunkLines(hunk: ParsedDiffHunk): NumberedDiffLine[] {
  let { oldStart, newStart } = parseHunkLineStarts(hunk.header);
  const out: NumberedDiffLine[] = [];
  for (const line of hunk.lines) {
    if (line.kind === "context") {
      out.push({ line, oldLine: oldStart++, newLine: newStart++ });
    } else if (line.kind === "del") {
      out.push({ line, oldLine: oldStart++, newLine: null });
    } else if (line.kind === "add") {
      out.push({ line, oldLine: null, newLine: newStart++ });
    } else {
      out.push({ line, oldLine: null, newLine: null });
    }
  }
  return out;
}

export function pairSplitRows(lines: readonly NumberedDiffLine[]): SplitDiffRow[] {
  const rows: SplitDiffRow[] = [];
  let i = 0;
  while (i < lines.length) {
    const cur = lines[i]!;
    if (cur.line.kind === "del") {
      const dels: NumberedDiffLine[] = [];
      while (i < lines.length && lines[i]!.line.kind === "del") dels.push(lines[i++]!);
      const adds: NumberedDiffLine[] = [];
      while (i < lines.length && lines[i]!.line.kind === "add") adds.push(lines[i++]!);
      const count = Math.max(dels.length, adds.length);
      for (let k = 0; k < count; k++) {
        rows.push({ left: dels[k] ?? null, right: adds[k] ?? null });
      }
    } else if (cur.line.kind === "add") {
      rows.push({ left: null, right: cur });
      i++;
    } else {
      rows.push({ left: cur, right: cur });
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

    for (let index = firstHunk; index < hunks.length && left > 0; index++) {
      const hunk = hunks[index]!;
      const take = Math.min(left, rowCount(hunk) - skip);
      const section = doc.createElement("section");
      section.className = "rsi-diff-hunk";
      const header = doc.createElement("div");
      header.className = "rsi-diff-header";
      header.textContent = hunk.header;
      section.append(header);
      if (hunk.truncation === "line_too_long") {
        const warning = doc.createElement("div");
        warning.className = "rsi-diff-warn";
        warning.textContent = t("review.truncatedLine");
        section.append(warning);
      }
      const numbered = numberHunkLines(hunk);
      const slice = numbered.slice(skip, Math.min(skip + take, numbered.length));
      const pre = doc.createElement("pre");
      pre.className = mode === "split" ? "rsi-diff-lines is-split" : "rsi-diff-lines";

      if (mode === "unified") {
        for (const entry of slice) {
          const { line } = entry;
          const row = doc.createElement("div");
          row.className = `rsi-diff-line rsi-diff-${line.kind}`;
          const ln = entry.newLine ?? entry.oldLine;
          if (ln !== null) row.dataset.ln = String(ln);
          const prefix =
            line.kind === "add" ? "+" : line.kind === "del" ? "-" : line.kind === "context" ? " " : "";
          const textNode = doc.createTextNode(prefix + line.text);
          row.append(textNode);
          if (lang !== "text" && (line.kind === "add" || line.kind === "del" || line.kind === "context")) {
            highlightTargets.push({ textNode, text: line.text, offset: prefix.length });
          }
          pre.append(row);
        }
      } else {
        const splitRows = pairSplitRows(slice);
        for (const pair of splitRows) {
          const row = doc.createElement("div");
          row.className = "rsi-diff-split-row";

          const leftCell = doc.createElement("div");
          if (pair.left) {
            leftCell.className = `rsi-diff-line rsi-diff-cell rsi-diff-${pair.left.line.kind}`;
            if (pair.left.oldLine !== null) leftCell.dataset.ln = String(pair.left.oldLine);
            const pfx = pair.left.line.kind === "del" ? "-" : pair.left.line.kind === "context" ? " " : "";
            const tn = doc.createTextNode(pfx + pair.left.line.text);
            leftCell.append(tn);
            if (
              lang !== "text" &&
              (pair.left.line.kind === "del" || pair.left.line.kind === "context")
            ) {
              highlightTargets.push({ textNode: tn, text: pair.left.line.text, offset: pfx.length });
            }
          } else {
            leftCell.className = "rsi-diff-cell rsi-diff-empty";
          }

          const rightCell = doc.createElement("div");
          if (pair.right) {
            rightCell.className = `rsi-diff-line rsi-diff-cell rsi-diff-${pair.right.line.kind}`;
            if (pair.right.newLine !== null) rightCell.dataset.ln = String(pair.right.newLine);
            const pfx = pair.right.line.kind === "add" ? "+" : pair.right.line.kind === "context" ? " " : "";
            const tn = doc.createTextNode(pfx + pair.right.line.text);
            rightCell.append(tn);
            if (
              lang !== "text" &&
              (pair.right.line.kind === "add" || pair.right.line.kind === "context")
            ) {
              highlightTargets.push({ textNode: tn, text: pair.right.line.text, offset: pfx.length });
            }
          } else {
            rightCell.className = "rsi-diff-cell rsi-diff-empty";
          }

          row.append(leftCell, rightCell);
          pre.append(row);
        }
      }

      section.append(pre);
      contents.append(section);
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
