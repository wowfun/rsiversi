const PAGE = 160;

/** UTF-16 offsets into the original source, including a final empty line. */
export function sourcePages(text) {
  const starts = [0];
  let at = -1;
  let lines = 1;
  while ((at = text.indexOf("\n",at + 1)) >= 0) {
    if (lines++ % PAGE === 0) starts.push(at + 1);
  }
  return {starts,lines};
}

export function findLiteral(text, query, from = 0, previous = false) {
  if (!query) return;
  const literal = new RegExp(query.replace(/[.*+?^${}()|[\]\\]/g,"\\$&"),"giu");
  if (!previous) {
    literal.lastIndex = from;
    return literal.exec(text) ?? (from ? literal.exec(text) : undefined);
  }
  let last;
  for (let match; (match = literal.exec(text)); ) {
    if (match.index >= from && last) break;
    last = match;
    // Starting at the first occurrence wraps to the end.
    if (match.index >= from) from = text.length;
  }
  return last;
}

export function mountSource(stage, text, lang, strings, highlight, wrapped = false) {
  const doc = stage.ownerDocument;
  const win = doc.defaultView || window;
  const highlights = win.CSS?.highlights;
  function clearPreviewHighlights(includeTokens = false) {
    highlights?.delete("source-match");
    if (includeTokens) {
      for (const kind of ["kw", "str", "cmt", "num", "typ", "tag"]) {
        highlights?.delete("rsi-tok-" + kind);
      }
    }
  }
  const pre = doc.createElement("pre");
  pre.className = "code-pre";
  pre.classList.toggle("is-wrapped",wrapped);
  pre.tabIndex = 0;
  stage.replaceChildren(pre);
  const {starts,lines} = sourcePages(text);
  const observer = new IntersectionObserver(changes => {
    for (const {target,isIntersecting} of changes) {
      if (isIntersecting) expand(target);
    }
  },{root:stage,rootMargin:"200px"});
  function expand(chunk) {
    if (chunk.firstChild?.nodeType !== Node.TEXT_NODE) return;
    observer.unobserve(chunk);
    const content = chunk.firstChild.data;
    const rows = doc.createDocumentFragment();
    let number = Number(chunk.dataset.first);
    const end = Math.min(number + PAGE, lines + 1);
    let start = 0;
    const tokens = [];
    while (number < end) {
      const row = doc.createElement("span");
      row.className = "code-line";
      row.dataset.line = String(number++);
      const newline = content.indexOf("\n",start);
      const stop = newline < 0 ? content.length : newline + 1;
      const node = doc.createTextNode(content.slice(start,stop));
      row.append(node);
      rows.append(row);
      if (lang !== "text") tokens.push({node,text:node.data,offset:0});
      start = stop;
    }
    chunk.replaceChildren(rows);
    if (tokens.length) pre.dataset.highlighted = String(Number(pre.dataset.highlighted || 0) + highlight(tokens,lang,true));
  }
  for (let i = 0; i < starts.length; i++) {
    const chunk = doc.createElement("span");
    chunk.className = "code-chunk";
    chunk.dataset.first = String(i * PAGE + 1);
    chunk.append(doc.createTextNode(text.slice(starts[i],starts[i+1])));
    pre.append(chunk);
    if (!i) expand(chunk);
    else observer.observe(chunk);
  }
  let marker;
  let fade;
  function clear() {
    clearTimeout(fade);
    marker?.classList.remove("is-target");
    marker = undefined;
    clearPreviewHighlights(false);
  }
  function row(number) {
    const chunk = pre.children[Math.floor((number - 1) / PAGE)];
    expand(chunk);
    return chunk.children[(number - 1) % PAGE];
  }
  function scrollToLine(line) {
    if (!Number.isSafeInteger(line) || line < 1) return;
    clear();
    marker = row(Math.min(lines,line));
    marker.scrollIntoView({block:"start"});
    marker.classList.add("is-target");
    fade = setTimeout(clear,1800);
  }
  let form;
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
    let match;
    function find(backward) {
      clear();
      const from = match ? match.index + (backward ? 0 : match[0].length) : 0;
      match = findLiteral(text,input.value,from,backward);
      status.textContent = input.value && !match ? strings.noMatches : "";
      if (!match) return;
      const at = match.index;
      let page = 0;
      while (page + 1 < starts.length && starts[page + 1] <= at) page++;
      let line = page * PAGE + 1;
      let start = starts[page];
      for (let next; (next = text.indexOf("\n",start)) >= 0 && next < at; line++) start = next + 1;
      const target = row(line);
      const range = doc.createRange();
      range.setStart(target.firstChild, at - start);
      range.setEnd(target.firstChild, at - start + match[0].length);
      target.scrollIntoView({block:"center",inline:"nearest"});
      if (highlights) highlights.set("source-match",new win.Highlight(range));
      else {
        marker = target;
        target.classList.add("is-target");
      }
      const bounds = range.getBoundingClientRect();
      const view = stage.getBoundingClientRect();
      if (bounds.left < view.left || bounds.right > view.right) stage.scrollLeft += bounds.left - view.left - 60;
    }
    function close() {
      clear();
      form.remove();
      form = undefined;
      pre.focus({preventScroll:true});
    }
    input.oninput = () => { match = undefined; find(false); };
    form.onsubmit = e => e.preventDefault();
    form.onkeydown = event => {
      if (event.isComposing) return;
      if (event.key === "Escape") close();
      else if (event.key === "Enter" && event.target === input) find(event.shiftKey);
      else return;
      event.preventDefault();
    };
    form.append(input,status);
    for (const [glyph,title,action] of [["↑",strings.previous,()=>find(true)],["↓",strings.next,()=>find(false)],["×",strings.close,close]]) {
      const button = doc.createElement("button");
      button.type = "button";
      button.textContent = glyph;
      button.title = title;
      button.setAttribute("aria-label",title);
      button.onclick = action;
      form.append(button);
    }
    stage.before(form);
    input.focus();
  }
  function onKey(event) {
    const scope = stage.parentElement || stage;
    if (win === win.top && !scope.contains(doc.activeElement)) return;
    if ((event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && !event.isComposing && event.key.toLowerCase() === "f") {
      event.preventDefault();
      openFind();
    }
  }
  win.addEventListener("keydown",onKey);
  return {
    pre, scrollToLine,
    dispose() {
      win.removeEventListener("keydown",onKey);
      observer.disconnect();
      clear();
      form?.remove();
      clearPreviewHighlights(true);
    },
  };
}
