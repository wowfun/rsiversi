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

const LIMIT = 10000;

/** Non-overlapping UTF-16 ranges. The extra pair distinguishes exactly 10,000 from more. */
export function createSourceSearch(text) {
  const pairs = new Uint32Array(2 * (LIMIT + 1));
  let regex, count, current;
  function advance(from) {
    regex.lastIndex = from;
    let match;
    while ((match = regex.exec(text))) {
      if (match[0].length) return {start:match.index,end:regex.lastIndex};
      regex.lastIndex += text.codePointAt(match.index) > 0xffff ? 2 : 1;
    }
  }
  function cached(index) {
    return {start:pairs[index * 2],end:pairs[index * 2 + 1],index};
  }
  function search(query, options = {}) {
    current = undefined;
    count = 0;
    if (!query) return;
    let pattern = options.re ? query : query.replace(/[.*+?^$()|[\]\\{}]/g, "\\$&");
    if (options.word) pattern = "(?<![\\p{L}\\p{N}_])(?:" + pattern + ")(?![\\p{L}\\p{N}_])";
    regex = new RegExp(pattern, options.case ? "gmu" : "gimu");
    let from = 0;
    while (count <= LIMIT) {
      const match = advance(from);
      if (!match) break;
      pairs[count * 2] = match.start;
      pairs[count * 2 + 1] = from = match.end;
      count++;
    }
    if (count) return current = cached(0);
  }
  function move(backward = false) {
    if (!current) return;
    const index = current.index + (backward ? -1 : 1);
    if (index >= 0 && index < count) return current = cached(index);
    if (!backward) {
      const next = count > LIMIT && advance(current.end);
      return current = next ? {...next,index} : cached(0);
    }
    let previous = cached(count-1);
    if (count > LIMIT) {
      for (;;) {
        const match = advance(previous.end);
        if (!match || (index >= 0 && match.start >= current.start)) break;
        previous = {...match,index:previous.index + 1};
      }
    }
    return current = previous;
  }
  return {
    search, move,
    get countLabel() { return count > LIMIT ? LIMIT + "+" : String(count); },
  };
}


export const sourceFindLabels = {
  en: {
    find:"Find in file", previous:"Previous match", next:"Next match", close:"Close search", noMatches:"No matches",
    case:"Match case", word:"Whole word", re:"Regular expression", invalidRegex:"Invalid pattern",
  },
  "zh-CN": {
    find:"在文件中查找", previous:"上一个匹配项", next:"下一个匹配项", close:"关闭查找", noMatches:"无匹配项",
    case:"区分大小写", word:"全字匹配", re:"正则表达式", invalidRegex:"无效的正则表达式",
  },
};

export function mountSource(stage, text, lang, strings, highlight, wrapped = false) {
  const doc = stage.ownerDocument;
  const win = doc.defaultView || window;
  const highlights = win.CSS?.highlights;
  let selection;
  const carries = [{}];
  function position(at) {
    let page = 0;
    while (page + 1 < starts.length && starts[page+1] <= at) page++;
    let line = page * PAGE + 1;
    let base = starts[page];
    for (let newline; (newline = text.indexOf("\n",base)) >= 0 && newline < at; line++) base = newline + 1;
    return {row:row(line),base};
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
    const page = (number - 1) / PAGE;
    const paint = lang !== "text" && highlight;
    // Direct jumps only scan skipped text for its delimiter state. No hidden line nodes.
    while (paint && carries.length <= page) {
      const next = carries.length;
      const carry = {...carries[next-1]};
      paint.scan(text.slice(starts[next-1],starts[next]),lang,carry);
      carries.push(carry);
    }
    const carry = {...carries[page]};
    let marked = 0;
    while (number < end) {
      const row = doc.createElement("span");
      row.className = "code-line";
      row.dataset.line = String(number++);
      const newline = content.indexOf("\n",start);
      const stop = newline < 0 ? content.length : newline + 1;
      const node = doc.createTextNode(content.slice(start,stop));
      row.append(node);
      rows.append(row);
      if (paint) marked += paint.paint(node,node.data,0,lang,carry);
      start = stop;
    }
    chunk.replaceChildren(rows);
    if (paint) {
      carries[page+1] = carry;
      if (marked) pre.dataset.highlighted = String(Number(pre.dataset.highlighted || 0) + marked);
    }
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
    if (selection) {
      const color = highlights.get("source-match");
      color?.delete(selection);
      if (!color?.size) highlights.delete("source-match");
      selection = undefined;
    }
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
    const search = createSourceSearch(text);
    const options = {case:false,word:false,re:false};
    function find(direction) {
      clear();
      let match;
      try {
        match = direction === undefined ? search.search(input.value,options) : search.move(direction);
        input.removeAttribute("aria-invalid");
      } catch {
        input.setAttribute("aria-invalid","true");
        status.textContent = strings.invalidRegex;
        return;
      }
      status.textContent = match ? (match.index + 1) + " / " + search.countLabel : input.value ? strings.noMatches : "";
      if (!match) return;
      const start = position(match.start);
      const end = match.end <= start.base + start.row.firstChild.length ? start : position(match.end);
      const range = doc.createRange();
      range.setStart(start.row.firstChild, match.start - start.base);
      range.setEnd(end.row.firstChild, match.end - end.base);
      start.row.scrollIntoView({block:"center",inline:"nearest"});
      if (highlights) {
        let color = highlights.get("source-match");
        if (!color) highlights.set("source-match",color = new win.Highlight());
        color.add(range);
        selection = range;
      } else {
        marker = start.row;
        marker.classList.add("is-target");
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
    input.oninput = event => { if (!event.isComposing) find(); };
    form.onsubmit = e => e.preventDefault();
    form.onkeydown = event => {
      if (event.isComposing) return;
      if (event.key === "Escape") close();
      else if (event.key === "Enter" && event.target === input) find(event.shiftKey);
      else return;
      event.preventDefault();
      event.stopPropagation();
    };
    form.append(input);
    function action(glyph,title,run) {
      const button = doc.createElement("button");
      button.type = "button";
      button.textContent = glyph;
      button.title = title;
      button.setAttribute("aria-label",title);
      button.onclick = run;
      form.append(button);
      return button;
    }
    for (const [key,glyph] of [["case","Aa"],["word","ab"],["re",".*"]]) {
      const button = action(glyph,strings[key],() => {
        options[key] = !options[key];
        button.setAttribute("aria-pressed",String(options[key]));
        find();
        input.focus();
      });
      button.setAttribute("aria-pressed","false");
    }
    form.append(status);
    action("↑",strings.previous,()=>find(true));
    action("↓",strings.next,()=>find(false));
    action("×",strings.close,close);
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
      highlight?.clear();
    },
  };
}
