import { t } from "../kernel/i18n.ts";
import type { ParsedDiffHunk } from "../models/review-diff.ts";

const pageSize = 48;
const rowCount = (hunk: ParsedDiffHunk) => Math.max(1, hunk.lines.length);

export function renderReviewLines(
  container: HTMLElement,
  hunks: ParsedDiffHunk[],
  _filePath?: string,
): void {
  const doc = container.ownerDocument;
  const body = doc.createElement("div");
  const total = hunks.reduce((rows, hunk) => rows + rowCount(hunk), 0);
  const pages = Math.ceil(total / pageSize);
  let firstHunk = 0;
  let firstRow = 0;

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
      const pre = doc.createElement("pre");
      pre.className = "rsi-diff-lines";
      const end = Math.min(skip + take, hunk.lines.length);
      for (let lineIndex = skip; lineIndex < end; lineIndex++) {
        const line = hunk.lines[lineIndex]!;
        const row = doc.createElement("div");
        row.className = `rsi-diff-line rsi-diff-${line.kind}`;
        const prefix = line.kind === "add" ? "+" : line.kind === "del" ? "-" : line.kind === "context" ? " " : "";
        row.textContent = prefix + line.text;
        pre.append(row);
      }
      section.append(pre);
      contents.append(section);
      left -= take;
      skip = 0;
    }
    body.replaceChildren(contents);
  }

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
    let current = 1;
    function show(page: number): void {
      page = Number.isInteger(page) ? Math.min(pages, Math.max(1, page)) : current;
      field.value = String(page);
      if (page === current) return;
      current = page;
      paint(page);
      if ((page === 1 && doc.activeElement === previous) || (page === pages && doc.activeElement === next)) {
        field.focus({preventScroll:true});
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
  paint(1);
  container.append(body);
}
