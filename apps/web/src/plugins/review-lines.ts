import { t } from "../kernel/i18n.ts";
import { icon } from "../primitives/icon.ts";
import {
  applyCssHighlights,
  languageFromPath,
  type HighlightTarget,
} from "../primitives/syntax-highlight.ts";
import { StreamingDiffParser, type ParsedDiffHunk } from "../models/review-diff.ts";

const pageRows = 5000;
const pageHunks = 48;
const pageEdits = 512;

interface Edit {
  hunk: number;
  start: number;
  middle: number;
  end: number;
}

interface Cursor extends Edit {
  offset: number;
  groups: number;
}

export interface ReviewView {
  mode: "unified" | "split";
  wrap?: boolean;
  page: number;
  pages?: {unified: Cursor[]; split: Cursor[]};
}

// Keep adjacent deletions and insertions in one edit. A cursor carries
// both boundaries so resuming within a replacement skips earlier lines.
function* edits(hunks: ParsedDiffHunk[], first?: Cursor): Generator<Edit> {
  if (first) yield first;
  for (let hunk = first?.hunk ?? 0; hunk < hunks.length; hunk++) {
    const lines = hunks[hunk]!.lines;
    if (!lines.length && hunk !== first?.hunk) yield {hunk, start:0, middle:0, end:0};
    for (let i = hunk === first?.hunk ? first.end : 0; i < lines.length;) {
      const start = i;
      const kind = lines[i++]!.kind;
      while (i < lines.length && lines[i]!.kind === kind) i++;
      const middle = i;
      if (kind === "del") while (i < lines.length && lines[i]!.kind === "add") i++;
      yield {hunk, start, middle, end:i};
    }
  }
}

function rowCount({start, middle, end}: Edit, split: boolean) {
  return split ? Math.max(middle - start, end - middle) : end - start;
}

function pageIndex(split: boolean) {
  const pages: Cursor[] = [];
  let rows = 0;
  let page: Cursor | undefined;
  function add(edit: Edit) {
    const length = rowCount(edit, split);
    let offset = 0;
    do {
      if (!page || edit.hunk - page.hunk === pageHunks || page.groups === pageEdits || rows === pageRows) {
        page = {...edit, offset, groups:0};
        pages.push(page);
        rows = 0;
      }
      const count = Math.min(length - offset, pageRows - rows);
      page.groups++;
      rows += count;
      offset += count;
    } while (offset < length);
  }
  return {pages, add};
}

export function reviewLayout(hunks: ParsedDiffHunk[]) {
  const unified = pageIndex(false);
  const split = pageIndex(true);
  for (const edit of edits(hunks)) {
    unified.add(edit);
    split.add(edit);
  }
  return {unified:unified.pages, split:split.pages};
}

interface Block {
  hunk: ParsedDiffHunk;
  left: number | null;
  right: number | null;
  compare?: number;
  count: number;
}

export function* pageBlocks(hunks: ParsedDiffHunk[], first: Cursor, split: boolean): Generator<Block> {
  let offset = first.offset;
  let rows = pageRows;
  let groups = first.groups;
  for (const edit of edits(hunks, first)) {
    const hunk = hunks[edit.hunk]!;
    const {start, middle, end} = edit;
    const count = Math.min(rows, rowCount(edit, split) - offset);
    const until = offset + count;
    if (middle === end) {
      const kind = hunk.lines[start + offset]?.kind;
      yield {hunk, left:kind === "add" ? null : start + offset, right:kind === "del" ? null : start + offset, count};
    } else {
      const deleted = middle - start;
      const added = end - middle;
      if (!split) {
        if (offset < deleted) yield {hunk, left:start + offset, right:null, compare:middle + offset, count:Math.min(until, deleted) - offset};
        if (until > deleted) {
          const from = Math.max(offset, deleted);
          yield {hunk, left:null, right:start + from, compare:start + from - deleted, count:until - from};
        }
      } else {
        const paired = Math.min(deleted, added);
        if (offset < paired) yield {hunk, left:start + offset, right:middle + offset, count:Math.min(until, paired) - offset};
        if (until > paired) {
          const from = Math.max(offset, paired);
          yield {hunk, left:deleted > paired ? start + from : null, right:added > paired ? middle + from : null, count:until - from};
        }
      }
    }
    if (--groups === 0) return;
    rows -= count;
    offset = 0;
  }
}

function followScroll(left: HTMLElement, right: HTMLElement) {
  const a = {scrollLeft:0, scrollTop:0};
  const b = {scrollLeft:0, scrollTop:0};
  function follow(source: HTMLElement, target: HTMLElement, from: typeof a, to: typeof a) {
    for (const axis of ["scrollLeft", "scrollTop"] as const) {
      if (source[axis] === from[axis]) continue;
      from[axis] = source[axis];
      target[axis] = from[axis];
      // Ignore the resulting scroll event even if the shorter side clamped it.
      to[axis] = target[axis];
    }
  }
  left.onscroll = () => follow(left, right, a, b);
  right.onscroll = () => follow(right, left, b, a);
}

export function renderReviewLines(
  container: HTMLElement,
  hunks: ParsedDiffHunk[],
  view: ReviewView,
  filePath?: string,
  fileControls?: HTMLElement,
) {
  const doc = container.ownerDocument;
  const lang = languageFromPath(filePath);
  const body = doc.createElement("div");
  const index = view.pages ??= reviewLayout(hunks);
  let split: boolean;
  let layout: Cursor[];
  let pages: number;
  let updatePager: (() => void) | undefined;

  const tools = doc.createElement("div");
  tools.className = "rsi-diff-tools";
  if (fileControls) tools.append(fileControls);
  const toolbar = doc.createElement("div");
  toolbar.className = "rsi-diff-toolbar";
  toolbar.setAttribute("role", "group");
  toolbar.setAttribute("aria-label", t("review.viewMode"));
  const unifiedBtn = doc.createElement("button");
  const splitBtn = doc.createElement("button");
  const wrapBtn = doc.createElement("button");
  unifiedBtn.type = splitBtn.type = wrapBtn.type = "button";
  unifiedBtn.dataset.diffMode = "unified";
  splitBtn.dataset.diffMode = "split";
  splitBtn.dataset.reviewTool = "split";
  wrapBtn.dataset.reviewTool = "wrap";
  unifiedBtn.title = t("review.unified");
  unifiedBtn.setAttribute("aria-label", unifiedBtn.title);
  unifiedBtn.append(icon(doc, "code-outline"));
  splitBtn.title = t("review.split");
  splitBtn.setAttribute("aria-label", splitBtn.title);
  splitBtn.append(icon(doc, "split"));
  wrapBtn.title = t("review.wrap");
  wrapBtn.setAttribute("aria-label", wrapBtn.title);
  wrapBtn.append(icon(doc, "wrap"));
  toolbar.append(unifiedBtn, splitBtn, wrapBtn);
  tools.append(toolbar);

  function syncMode() {
    split = view.mode === "split";
    layout = index[view.mode];
    pages = layout.length;
    view.page = Math.min(view.page, pages);
    updatePager?.();
    unifiedBtn.className = view.mode === "unified" ? "rsi-diff-tool is-active" : "rsi-diff-tool";
    splitBtn.className = view.mode === "split" ? "rsi-diff-tool is-active" : "rsi-diff-tool";
    wrapBtn.className = view.wrap ? "rsi-diff-tool is-active" : "rsi-diff-tool";
    unifiedBtn.setAttribute("aria-pressed", String(view.mode === "unified"));
    splitBtn.setAttribute("aria-pressed", String(view.mode === "split"));
    wrapBtn.setAttribute("aria-pressed", String(Boolean(view.wrap)));
    body.dataset.diffView = view.mode;
    body.classList.toggle("is-wrapped", Boolean(view.wrap));
    if (split) {
      body.removeAttribute("tabindex");
      body.removeAttribute("role");
      body.removeAttribute("aria-label");
    } else {
      body.tabIndex = 0;
      body.setAttribute("role", "region");
      body.setAttribute("aria-label", t("review.unified"));
    }
  }

  let clearHighlights: (() => void) | undefined;
  function paint(page: number): void {
    clearHighlights?.();
    const contents = doc.createDocumentFragment();
    const highlightTargets: HighlightTarget[] = [];

    function cell({hunk, count, compare, left, right}: Block, start: number | null, side: "old" | "new") {
      const el = doc.createElement("div");
      if (start === null) {
        el.className = "rsi-diff-cell rsi-diff-empty";
        el.style.blockSize = count + "lh";
        return el;
      }
      const {lines} = hunk;
      const kind = lines[start]!.kind;
      el.className = `rsi-diff-line rsi-diff-${kind}${split ? " rsi-diff-cell" : ""}`;
      const prefix = kind === "add" ? "+" : kind === "del" ? "-" : kind === "context" ? " " : "";
      const textNode = doc.createTextNode("");
      let numbers = "";
      let oldNumbers = "";
      let newNumbers = "";
      let text = "";
      for (let i = start; i < start + count; i++) {
        const line = lines[i]!;
        if (i !== start) {
          numbers += "\n";
          if (!split) {
            oldNumbers += "\n";
            newNumbers += "\n";
          }
          text += "\n";
        }
        if (split) {
          const number = side === "old" ? line.oldLine : line.newLine;
          numbers += number ?? "";
        } else {
          numbers += line.newLine ?? line.oldLine ?? "";
          oldNumbers += line.oldLine ?? "";
          newNumbers += line.newLine ?? "";
        }
        text += prefix;
        const partner = split ? (side === "old" ? right : left) : compare;
        const peer = partner == null ? undefined : lines[partner + i - start];
        const change = (kind === "add" && peer?.kind === "del") || (kind === "del" && peer?.kind === "add");
        if (kind !== "meta" && (lang !== "text" || change)) {
          highlightTargets.push({textNode, text:line.text, offset:text.length,
            side:kind === "add" ? "new" : kind === "del" ? "old" : side,
            compare:change ? peer?.text : undefined});
        }
        text += line.text;
      }
      if (split ? numbers : (oldNumbers || newNumbers)) el.dataset.ln = numbers;
      if (!split && (oldNumbers || newNumbers)) {
        el.dataset.lnOld = oldNumbers;
        el.dataset.lnNew = newNumbers;
      }
      textNode.data = text;
      el.append(textNode);
      return el;
    }

    function column(side: "left" | "right") {
      const pane = doc.createElement("div");
      pane.dataset.diffSide = side;
      pane.tabIndex = 0;
      pane.setAttribute("role", "region");
      pane.setAttribute("aria-label", t(side === "left" ? "review.before" : "review.after"));
      contents.append(pane);
      return pane;
    }

    function section(parent: ParentNode, hunk: ParsedDiffHunk) {
      const header = doc.createElement("div");
      header.className = "rsi-diff-header";
      header.textContent = hunk.header;
      parent.append(header);
      if (hunk.truncation === "line_too_long") {
        const warning = doc.createElement("div");
        warning.className = "rsi-diff-warn";
        warning.textContent = t("review.truncatedLine");
        parent.append(warning);
      }
    }

    const left = split ? column("left") : undefined;
    const right = split ? column("right") : undefined;
    if (left && right) followScroll(left, right);
    const before = left ?? contents;
    let active: ParsedDiffHunk | undefined;
    for (const block of pageBlocks(hunks, layout[page - 1]!, split)) {
      const {hunk} = block;
      if (hunk !== active) {
        active = hunk;
        section(before, hunk);
        if (right) section(right, hunk);
      }
      if (!block.count) continue;
      before.append(cell(block, split ? block.left : block.left ?? block.right, "old"));
      if (right) right.append(cell(block, block.right, "new"));
    }
    body.replaceChildren(contents);
    clearHighlights = applyCssHighlights(highlightTargets, lang);
  }

  function choose(mode: ReviewView["mode"]) {
    if (mode === view.mode) return;
    view.mode = mode;
    syncMode();
    paint(view.page);
    container.scrollTop = 0;
  }
  unifiedBtn.onclick = () => choose("unified");
  splitBtn.onclick = () => choose("split");
  wrapBtn.onclick = () => {
    view.wrap = !view.wrap;
    syncMode();
  };

  if (index.unified.length > 1) {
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
      if (page === view.page) {
        field.value = String(page);
        return;
      }
      view.page = page;
      paint(page);
      body.scrollLeft = 0;
      container.scrollTop = 0;
      if ((page === 1 && doc.activeElement === previous) || (page === pages && doc.activeElement === next)) {
        field.focus({ preventScroll: true });
      }
      updatePager!();
    }
    field.onchange = () => show(field.valueAsNumber);
    field.onkeydown = event => {
      if (event.key === "Enter" && !event.isComposing) show(field.valueAsNumber);
    };
    previous.onclick = () => show(view.page - 1);
    next.onclick = () => show(view.page + 1);
    pager.append(previous, label, next);
    tools.append(pager);
  }
  syncMode();
  paint(view.page);
  container.append(tools, body);
  return () => clearHighlights?.();
}

export function renderPatch(host: HTMLElement, text: string, name: string) {
  const parser = new StreamingDiffParser({keepMetadata:true});
  parser.pushChunk(text);
  const hunks = parser.finish();
  const file = /^\+\+\+ (?:b\/)?([^\t\r\n]+)/m.exec(text)?.[1] ?? name.replace(/\.(diff|patch)$/i,"");
  return renderReviewLines(host,hunks,{mode:"unified",page:1},file);
}
