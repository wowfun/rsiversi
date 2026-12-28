import { t } from "../kernel/i18n.ts";
import { icon } from "../primitives/icon.ts";
import {
  createCodeHighlights,
  languageFromPath,
  type ChunkCarryState,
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
  compareEnd?: number;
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
        if (offset < deleted) {
          yield {hunk, left:start + offset, right:null, compare:middle + offset, compareEnd:end, count:Math.min(until, deleted) - offset};
        }
        if (until > deleted) {
          const from = Math.max(offset, deleted);
          yield {hunk, left:null, right:start + from, compare:start + from - deleted, compareEnd:middle, count:until - from};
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

const openingRows = 64;

interface HighlightBlock {
  textNode: Text;
  lines: ParsedDiffHunk["lines"];
  row: number;
  end: number;
  peer?: number;
  peerEnd: number;
  side: "old" | "new" | "both";
  first: boolean;
}

function highlightPage(
  marks: NonNullable<ReturnType<typeof createCodeHighlights>>,
  targets: HighlightBlock[], pending: Map<Element, HighlightBlock[]>, lang: string,
) {
  const old: ChunkCarryState = {}, updated: ChunkCarryState = {};
  let timer: ReturnType<typeof setTimeout> | undefined;
  let observer: IntersectionObserver | undefined;
  if (pending.size) {
    observer = new IntersectionObserver((entries, watcher) => {
      for (const {target, isIntersecting} of entries) {
        if (!isIntersecting) continue;
        const batch = pending.get(target);
        if (!batch) continue;
        pending.delete(target);
        watcher.unobserve(target);
        targets.push(...batch);
      }
      if (timer === undefined && targets.length) paint();
    });
    for (const host of pending.keys()) observer.observe(host);
  }
  // Each line starts with one sign or space. Adjacent lines share one text node and a newline.
  let i = 0, offset = 1;
  function paint(remaining = openingRows) {
    for (; i < targets.length && remaining > 0; remaining--) {
      const block = targets[i]!;
      const {textNode, lines, side} = block;
      if (offset === 1) {
        textNode.parentElement!.classList.add("rsi-diff-colored");
        if (block.first) old.end = updated.end = undefined;
      }
      const text = lines[block.row++]!.text;
      if (lang !== "text") {
        const same = side === "both" && old.end === updated.end;
        marks.paint(textNode, text, offset, lang, side === "new" ? updated : old);
        if (same) updated.end = old.end;
        else if (side === "both") marks.scan(text, lang, updated);
      }
      if (side !== "both" && block.peer !== undefined && block.peer < block.peerEnd) {
        marks.compare(textNode, text, offset, lines[block.peer++]!.text, side);
      }
      if (block.row < block.end) offset += text.length + 2;
      else {
        i++;
        offset = 1;
      }
    }
    if (i < targets.length) timer = setTimeout(paint, 0, 320);
    else {
      timer = undefined;
      targets.length = i = 0;
    }
  }
  paint();
  return () => {
    observer?.disconnect();
    pending.clear();
    clearTimeout(timer);
    marks.clear();
  };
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
  controls?: {bar: HTMLElement; actions?: HTMLElement},
) {
  const doc = container.ownerDocument;
  const lang = languageFromPath(filePath);
  const marks = createCodeHighlights();
  const body = doc.createElement("div");
  const index = view.pages ??= reviewLayout(hunks);
  let split: boolean;
  let layout: Cursor[];
  let pages: number;
  let updatePager: (() => void) | undefined;

  const tools = controls?.bar ?? doc.createElement("div");
  const toolbar = doc.createElement("div");
  toolbar.className = "rsi-diff-toolbar";
  toolbar.setAttribute("role", "group");
  toolbar.setAttribute("aria-label", t("review.viewMode"));
  const splitBtn = doc.createElement("button");
  const wrapBtn = doc.createElement("button");
  splitBtn.type = wrapBtn.type = "button";
  splitBtn.className = wrapBtn.className = "rsi-diff-tool";
  splitBtn.dataset.reviewTool = "split";
  wrapBtn.dataset.reviewTool = "wrap";
  splitBtn.setAttribute("aria-label", t("review.split"));
  splitBtn.append(icon(doc, "split"));
  wrapBtn.setAttribute("aria-label", t("review.wrap"));
  wrapBtn.append(icon(doc, "wrap"));
  toolbar.append(splitBtn, wrapBtn);
  if (controls?.actions) controls.actions.prepend(toolbar);
  else tools.append(toolbar);

  function syncMode() {
    const wrap = Boolean(view.wrap);
    wrapBtn.title = t(wrap ? "review.nowrap" : "review.wrap");
    wrapBtn.setAttribute("aria-pressed", String(wrap));
    body.classList.toggle("is-wrapped", wrap);
    split = view.mode === "split";
    layout = index[view.mode];
    pages = layout.length;
    view.page = Math.min(view.page, pages);
    updatePager?.();
    splitBtn.title = t(split ? "review.unified" : "review.split");
    splitBtn.setAttribute("aria-pressed", String(split));
    body.dataset.diffView = view.mode;
    if (split && !wrap) {
      body.removeAttribute("tabindex");
      body.removeAttribute("role");
      body.removeAttribute("aria-label");
    } else {
      body.tabIndex = 0;
      body.setAttribute("role", "region");
      body.setAttribute("aria-label", t(split ? "review.split" : "review.unified"));
    }
  }

  let clearHighlights: (() => void) | undefined;
  function paint(page: number): void {
    clearHighlights?.();
    const contents = doc.createDocumentFragment();
    const immediate: HighlightBlock[] = [];
    const pending = new Map<Element, HighlightBlock[]>();
    let highlightTargets = immediate;
    let first = true, scheduledRows = 0;

    function cell({hunk, compare, compareEnd = Infinity, left, right}: Block, start: number | null, side: "old" | "new", offset: number, count: number) {
      const el = doc.createElement("div");
      if (start === null) {
        el.className = "rsi-diff-cell rsi-diff-empty";
        if (!view.wrap) el.style.blockSize = count + "lh";
        return el;
      }
      const {lines} = hunk;
      const kind = lines[start]!.kind;
      el.className = `rsi-diff-line rsi-diff-${kind}${split ? " rsi-diff-cell" : ""}`;
      const prefix = kind === "add" ? "+" : kind === "del" ? "-" : kind === "context" ? " " : "";
      const number = (split ? side === "old" : kind === "del") ? "oldLine" : "newLine";
      const both = !split && (kind === "context" || kind === "meta");
      let numbers = "";
      let oldNumbers = "";
      let text = "";
      // Split puts surplus rows in separate blocks. Unified keeps one block per side.
      const partner = split && left !== right ? (side === "old" ? right : left) : compare;
      for (let i = offset; i < offset + count; i++) {
        const line = lines[start + i]!;
        if (i !== offset) {
          numbers += "\n";
          if (both) oldNumbers += "\n";
          text += "\n";
        }
        numbers += line[number] ?? "";
        if (both) oldNumbers += line.oldLine ?? "";
        text += prefix + line.text;
      }
      const textNode = doc.createTextNode(text);
      const peer = partner == null ? undefined : partner + offset;
      const rows = lang !== "text" ? count : peer === undefined ? 0 : Math.min(count, compareEnd - peer);
      if (marks && kind !== "meta" && rows > 0) {
        scheduledRows += rows;
        highlightTargets.push({textNode, lines, row:start + offset, end:start + offset + rows,
          peer, peerEnd:compareEnd, first,
          side:split ? side : kind === "context" ? "both" : kind === "add" ? "new" : "old"});
        first = false;
      }
      if (numbers || oldNumbers) el.dataset.ln = numbers;
      if (oldNumbers) el.dataset.lnOld = oldNumbers;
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

    function deferredHunk(parent: ParentNode) {
      const host = doc.createElement("div");
      host.className = "rsi-diff-hunk";
      parent.append(host);
      return host;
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

    const columns = split && !view.wrap;
    const left = columns ? column("left") : undefined;
    const right = columns ? column("right") : undefined;
    if (left && right) followScroll(left, right);
    let before: ParentNode = left ?? contents;
    let after: ParentNode = right ?? contents;
    let active: ParsedDiffHunk | undefined;
    let lastLine = 0;
    for (const block of pageBlocks(hunks, layout[page - 1]!, split)) {
      const {hunk} = block;
      if (hunk !== active) {
        active = hunk;
        lastLine = Math.max(lastLine, hunk.oldStart + hunk.oldLines - 1, hunk.newStart + hunk.newLines - 1);
        first = true;
        if (scheduledRows >= openingRows) {
          // A jump can land inside a hunk with its header well above the viewport.
          const group = deferredHunk(left ?? contents);
          before = group;
          after = right ? deferredHunk(right) : group;
          highlightTargets = [];
          pending.set(group, highlightTargets);
        }
        section(before, hunk);
        if (right) section(after, hunk);
      }
      // A wrapped pair needs one shared grid row. Fixed-height runs can share a text node.
      const count = view.wrap ? 1 : block.count;
      const start = split ? block.left : block.left ?? block.right;
      for (let offset = 0; offset < block.count; offset += count) {
        before.append(cell(block, start, "old", offset, count));
        if (split) after.append(cell(block, block.right, "new", offset, count));
      }
    }
    body.style.setProperty("--rsi-diff-digits", String(lastLine).length + "ch");
    body.replaceChildren(contents);
    if (body.parentElement) body.scrollTop = body.scrollLeft = container.scrollTop = 0;
    clearHighlights = marks && scheduledRows ? highlightPage(marks, immediate, pending, lang) : undefined;
  }

  splitBtn.onclick = () => {
    view.mode = split ? "unified" : "split";
    syncMode();
    paint(view.page);
  };
  wrapBtn.onclick = () => {
    view.wrap = !view.wrap;
    syncMode();
    paint(view.page);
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
  if (!controls) {
    tools.className = "rsi-diff-tools";
    container.append(tools);
  }
  container.append(body);
  return () => clearHighlights?.();
}

export function renderPatch(host: HTMLElement, text: string, name: string) {
  const parser = new StreamingDiffParser({keepMetadata:true});
  parser.pushChunk(text);
  const hunks = parser.finish();
  const file = /^\+\+\+ (?:b\/)?([^\t\r\n]+)/m.exec(text)?.[1] ?? name.replace(/\.(diff|patch)$/i,"");
  return renderReviewLines(host,hunks,{mode:"unified",page:1},file);
}
