const PAGE = 64;
// Leave room below the engines' height limits for expanded pages and zoom.
const SCROLL_HEIGHT = 7_000_000;
const variableWidth = /[^\r\n -~]|\r(?!\n)/;

/** UTF-16 offsets into the original source, including a final empty line. */
export function sourcePages(text) {
  const starts = [0];
  let lines = 1, widest = 0, columns = 0;
  for (let from = 0, at; (at = text.indexOf("\n",from)) >= 0; from = at + 1) {
    const end = text.charCodeAt(at-1) === 13 ? at-1 : at;
    if (end - from > columns && !variableWidth.test(text.slice(from,end))) {
      columns = end - from;
      widest = starts.length - 1;
    }
    if (lines++ % PAGE === 0) starts.push(at + 1);
  }
  // Balance per-page DOM overhead against the rows expanded near the viewport.
  const stride = Math.ceil(Math.sqrt(lines) / (2 * PAGE));
  if (stride === 1) return {starts,lines,widest,pageLines:PAGE};
  const pages = [];
  for (let i = 0; i < starts.length; i += stride) pages.push(starts[i]);
  return {starts:pages,lines,widest:Math.floor(widest / stride),pageLines:PAGE * stride};
}

const LIMIT = 10000;

/** Non-overlapping UTF-16 ranges. The extra pair distinguishes exactly 10,000 from more. */
export function createSourceSearch(text) {
  const pairs = new Uint32Array(2 * Math.min(text.length, LIMIT + 1));
  let regex, current, scanned, count = 0;
  // Keep match zero for wraparound. The other slots follow the most recent scan.
  const slot = index => index === 0 ? 0 : 2 + 2 * ((index - 1) % LIMIT);
  function scanThrough(index) {
    let match;
    while (scanned <= index && (match = regex.exec(text))) {
      if (!match[0].length) {
        regex.lastIndex += text.codePointAt(match.index) > 0xffff ? 2 : 1;
        continue;
      }
      const offset = slot(scanned++);
      pairs[offset] = match.index;
      pairs[offset + 1] = regex.lastIndex;
    }
  }
  function select(index) {
    current = index;
    const offset = slot(index);
    return {start:pairs[offset],end:pairs[offset + 1],index};
  }
  function search(query, options = {}) {
    count = scanned = 0;
    if (!query) return;
    let pattern = options.re ? query : query.replace(/[.*+?^$()|[\]\\{}]/g, "\\$&");
    if (options.word) pattern = "(?<![\\p{L}\\p{N}_])(?:" + pattern + ")(?![\\p{L}\\p{N}_])";
    regex = new RegExp(pattern, options.case ? "gmu" : "gimu");
    scanThrough(LIMIT);
    count = scanned;
    if (count) return select(0);
  }
  function move(backward = false) {
    if (!count) return;
    let index = current + (backward ? -1 : 1);
    // A failed global exec resets lastIndex to zero. Only a cache miss needs a rewind.
    if (index < 0) {
      if (regex.lastIndex) scanThrough(Infinity);
      index = scanned - 1;
    } else if (index === scanned) {
      if (regex.lastIndex) scanThrough(index);
      if (index === scanned) index = 0;
    } else if (index && index < scanned - LIMIT) {
      scanned = 1;
      regex.lastIndex = pairs[1];
      scanThrough(index);
    }
    return select(index);
  }
  return {
    search, move,
    get countLabel() { return count > LIMIT ? LIMIT + "+" : String(count); },
  };
}

export function mountSource(stage, text, lang, strings, createHighlights, {bar, wrapped = false, line, restore, findIcon, copyButton}) {
  const doc = stage.ownerDocument;
  const win = doc.defaultView || window;
  const highlights = win.CSS?.highlights;
  let marker, fade, selection;
  const carries = [undefined];
  function position(at) {
    let page = 0, end = starts.length;
    while (end - page > 1) {
      const mid = (page + end) >>> 1;
      if (starts[mid] <= at) page = mid;
      else end = mid;
    }
    let line = page * pageLines + 1;
    let base = starts[page];
    for (let newline; (newline = text.indexOf("\n",base)) >= 0 && newline < at; line++) base = newline + 1;
    return {row:row(line),base};
  }
  const pre = doc.createElement("pre");
  pre.className = "code-pre";
  pre.classList.toggle("is-wrapped",wrapped);
  stage.tabIndex = 0;
  const {starts,lines,widest,pageLines} = sourcePages(text);
  pre.style.setProperty("--page-height",pageLines + "lh");
  const cap = SCROLL_HEIGHT / starts.length;
  pre.style.setProperty("--page-cap",cap + "px");
  const pageText = page => text.slice(starts[page],starts[page+1]);
  const pageOf = number => Math.floor((number - 1) / pageLines);
  const targetLine = number => Number.isSafeInteger(number) && number > 0 ? Math.min(lines,number) : 0;
  pre.style.setProperty("--line-digits",String(lines).length+"ch");
  const visible = new Set();
  const expanded = new Map();
  const observer = new IntersectionObserver(changes => {
    for (const {target,isIntersecting} of changes) {
      if (isIntersecting) visible.add(target);
      else visible.delete(target);
    }
    sync();
  },{root:stage,rootMargin:"200px"});
  function topChunk() {
    // The largest supported unwrapped line is 16px of type plus 8px of leading.
    if (!visible.size || cap >= pageLines * 24 && !pre.classList.contains("is-wrapped")) return;
    const top = stage.scrollTop;
    let anchor, delta = Infinity;
    for (const chunk of visible) {
      // offsetTop is integral even when the scroll position is fractional.
      const distance = top - chunk.offsetTop;
      if (distance >= -1 && distance < delta) {
        anchor = chunk;
        delta = distance;
      }
    }
    return anchor;
  }
  function sync() {
    const native = doc.getSelection();
    function selected(chunk) {
      if (!native || native.isCollapsed || !chunk.contains(native.anchorNode) && !chunk.contains(native.focusNode)) return false;
      // Replacing either endpoint would truncate the user's selection.
      doc.addEventListener("selectionchange",sync,{once:true});
      return true;
    }
    // Swapping a reduced offscreen page above the viewport must not move visible text.
    const anchor = topChunk();
    const delta = anchor && stage.scrollTop - anchor.offsetTop;
    const atEnd = anchor && stage.scrollTop + stage.clientHeight >= stage.scrollHeight - 1;
    for (const chunk of visible) {
      if (!expanded.has(chunk) && !selected(chunk)) expand(chunk);
    }
    for (const [chunk,paint] of expanded) {
      if (visible.has(chunk) || marker && chunk.contains(marker) ||
          selection && (chunk.contains(selection.startContainer) || chunk.contains(selection.endContainer)) ||
          selected(chunk)) continue;
      paint?.clear();
      expanded.delete(chunk);
      placeholder(chunk,pageOf(Number(chunk.dataset.first)));
    }
    if (atEnd) stage.scrollTop = stage.scrollHeight;
    else if (anchor) stage.scrollTop = anchor.offsetTop + delta;
  }
  function placeholder(chunk,page) {
    const source = pageText(page);
    chunk.className = page !== widest && page < starts.length - 1 && !variableWidth.test(source)
      ? "code-chunk code-placeholder code-gap" : "code-chunk code-placeholder";
    chunk.replaceChildren(doc.createTextNode(source));
    // A trailing newline leaves a final empty row even before expansion.
    if (page === starts.length - 1 && (!text || text.endsWith("\n"))) chunk.append(doc.createElement("br"));
  }
  function expand(chunk) {
    if (expanded.has(chunk)) return;
    const rows = doc.createDocumentFragment();
    let number = Number(chunk.dataset.first);
    const end = Math.min(number + pageLines, lines + 1);
    let start = 0;
    const page = pageOf(number);
    const content = pageText(page);
    const paint = lang !== "text" ? createHighlights() : undefined;
    expanded.set(chunk,paint);
    const carry = {end:carries[Math.min(page, carries.length - 1)]};
    // A page boundary needs only the delimiter, not the skipped rows' tokens.
    while (paint && carries.length <= page) {
      const next = carries.length;
      paint.scan(pageText(next-1),lang,carry);
      carries.push(carry.end);
    }
    const lineClass = "code-line";
    while (number < end) {
      const row = doc.createElement("span");
      row.dataset.line = String(number++);
      const newline = content.indexOf("\n",start);
      const stop = newline < 0 ? content.length : newline + 1;
      const part = content.slice(start,stop);
      const node = doc.createTextNode(part);
      row.append(node);
      rows.append(row);
      row.className = paint?.paint(node,part,0,lang,carry,lineClass) ?? lineClass;
      start = stop;
    }
    chunk.className = "code-chunk";
    chunk.replaceChildren(rows);
    if (paint) carries[page+1] = carry.end;
  }
  const target = targetLine(line);
  const initial = target || targetLine(restore?.anchorLine);
  const restoring = restore?.top || restore?.left;
  const opening = initial ? pageOf(initial) : restoring ? -1 : 0;
  for (let i = 0; i < starts.length; i++) {
    const chunk = doc.createElement("span");
    chunk.dataset.first = String(i * pageLines + 1);
    if (i === opening) expand(chunk);
    else placeholder(chunk,i);
    pre.append(chunk);
    observer.observe(chunk);
  }
  function clear() {
    if (!marker && !selection) return;
    clearTimeout(fade);
    marker?.classList.remove("is-target");
    marker = undefined;
    if (selection && highlights) {
      const color = highlights.get("source-match");
      color?.delete(selection);
      if (!color?.size) highlights.delete("source-match");
    }
    selection = undefined;
    sync();
  }
  function row(number) {
    const chunk = pre.children[pageOf(number)];
    expand(chunk);
    return chunk.children[(number - 1) % pageLines];
  }
  function revealMatch(range) {
    const {clientWidth,clientHeight} = stage;
    let bounds = range.getBoundingClientRect();
    if (bounds.width > clientWidth || bounds.height > clientHeight) {
      const start = range.cloneRange();
      start.collapse(true);
      bounds = start.getBoundingClientRect();
    }
    const view = stage.getBoundingClientRect();
    const x = bounds.left - view.left, y = bounds.top - view.top;
    const roomX = clientWidth - bounds.width, roomY = clientHeight - bounds.height;
    const dx = x < 0 || x > roomX ? x - roomX / 2 : 0;
    const dy = y < 0 || y > roomY ? y - roomY / 2 : 0;
    if (dx || dy) stage.scrollBy(dx,dy);
  }
  function showLine(number) {
    if (!number) return;
    clear();
    marker = row(number);
    stage.scrollTo(0,marker.offsetTop);
    marker.classList.add("is-target");
    fade = setTimeout(clear,1800);
  }
  let form;
  const trigger = doc.createElement("button");
  trigger.type = "button";
  trigger.append(findIcon ?? strings.search);
  trigger.title = strings.find;
  trigger.setAttribute("aria-label",strings.find);
  trigger.setAttribute("aria-expanded","false");
  trigger.onclick = () => form ? close() : openFind();
  bar.append(trigger);
  if (copyButton) bar.append(copyButton);
  stage.replaceChildren(pre);
  if (target) showLine(target);
  else if (initial || restoring) stage.scrollTo(restore.left,restore.top + (initial ? row(initial).offsetTop : 0));
  if (restore?.focused && doc.activeElement === doc.body) stage.focus({preventScroll:true});

  function close() {
    clear();
    form.remove();
    form = undefined;
    trigger.setAttribute("aria-expanded","false");
    stage.focus({preventScroll:true,focusVisible:true});
  }
  function openFind() {
    if (form) {
      const search = form.querySelector("input");
      search.focus();
      search.select();
      return;
    }
    form = doc.createElement("form");
    form.className = "source-find";
    form.setAttribute("role","search");
    const input = doc.createElement("input");
    input.type = "search";
    input.placeholder = strings.find;
    input.setAttribute("aria-label",strings.find);
    const status = doc.createElement("output");
    status.setAttribute("aria-live","polite");
    const detail = doc.createElement("span");
    const search = createSourceSearch(text);
    const options = {case:false,word:false,re:false};
    let query = "";
    function find(direction) {
      let match;
      if (direction === undefined) {
        query = input.value;
        try {
          match = search.search(query,options);
          input.removeAttribute("aria-invalid");
          if (!match) status.textContent = query ? strings.noMatches : "";
        } catch {
          input.setAttribute("aria-invalid","true");
          status.textContent = strings.invalidRegex;
        }
        previous.disabled = next.disabled = !match;
      } else match = search.move(direction);
      if (!match) return clear();
      status.textContent = (match.index + 1) + " / " + search.countLabel;
      const first = !selection;
      if (first) clear();
      const start = position(match.start);
      if (direction !== undefined) {
        // Keep the announcement local even for a regex spanning the entire file.
        const from = Math.max(start.base,match.start - 30);
        const to = Math.min(start.base + start.row.firstChild.length,match.end + 30,from + 90);
        const excerpt = text.slice(from,to).replace(/[\ud800-\udfff]/gu,"").trim();
        detail.textContent = " " + strings.matchLine(start.row.dataset.line,excerpt);
        status.append(detail);
      }
      const end = match.end <= start.base + start.row.firstChild.length ? start : position(match.end);
      const range = selection ??= doc.createRange();
      range.setStart(start.row.firstChild, match.start - start.base);
      range.setEnd(end.row.firstChild, match.end - end.base);
      if (first && highlights) {
        let color = highlights.get("source-match");
        if (!color) {
          color = new win.Highlight();
          color.priority = 1;
          highlights.set("source-match", color);
        }
        color.add(range);
      } else if (!highlights && marker !== start.row) {
        marker?.classList.remove("is-target");
        marker = start.row;
        marker.classList.add("is-target");
      }
      // Release the previous chunk only after the active range protects its new endpoints.
      if (!first) sync();
      revealMatch(range);
    }
    function commit(event) {
      if (!event.isComposing && input.value !== query) find();
    }
    input.addEventListener("input",commit);
    input.addEventListener("compositionend",commit);
    form.onsubmit = e => e.preventDefault();
    form.onkeydown = event => {
      if (event.isComposing) return;
      if (event.key === "Escape") close();
      else if (event.key === "Enter" && event.target === input) find(event.shiftKey);
      else return;
      event.preventDefault();
      event.stopPropagation();
    };
    const modes = doc.createElement("span");
    const results = doc.createElement("span");
    results.append(status);
    form.append(input,modes,results);
    function action(group,glyph,title,run) {
      const button = doc.createElement("button");
      button.type = "button";
      button.textContent = glyph;
      button.title = title;
      button.setAttribute("aria-label",title);
      button.onclick = run;
      group.append(button);
      return button;
    }
    for (const [key,glyph] of [["case","Aa"],["word","ab"],["re",".*"]]) {
      const button = action(modes,glyph,strings[key],() => {
        options[key] = !options[key];
        button.setAttribute("aria-pressed",String(options[key]));
        find();
        input.focus();
      });
      button.setAttribute("aria-pressed","false");
    }
    const previous = action(results,"↑",strings.previous,()=>find(true));
    const next = action(results,"↓",strings.next,()=>find(false));
    previous.disabled = next.disabled = true;
    action(results,"×",strings.close,close);
    stage.before(form);
    trigger.setAttribute("aria-expanded","true");
    input.focus();
  }
  // The workbench routes Find after applying saved shortcuts. Standalone readers own their keys.
  const scope = stage.closest(".rsi-file-preview") ? null : win === win.top ? stage.parentElement : doc;
  function onKey(event) {
    if (!event.defaultPrevented && (event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && !event.isComposing && event.key.toLowerCase() === "f") {
      event.preventDefault();
      openFind();
    }
  }
  scope?.addEventListener("keydown",onKey);
  return {
    pre, openFind, topChunk,
    scrollToLine: number => showLine(targetLine(number)),
    toggleWrap() {
      const wrapped = pre.classList.toggle("is-wrapped");
      if (selection) revealMatch(selection);
      return wrapped;
    },
    dispose() {
      stage.removeAttribute("tabindex");
      scope?.removeEventListener("keydown",onKey);
      trigger.remove();
      copyButton?.remove();
      observer.disconnect();
      observer.takeRecords(); // Firefox keeps already queued intersections after disconnect.
      doc.removeEventListener("selectionchange",sync);
      for (const paint of expanded.values()) paint?.clear();
      expanded.clear();
      visible.clear();
      clear();
      form?.remove();
    },
  };
}
