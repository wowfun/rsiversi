import {fitWidthZoom,orientedSize,paintPage,quarterTurn} from "./pdf-raster.js";
import {MAX_SHEET_CELLS} from "./workbook-layout.js";
import {mountSource} from "./source-view.js";
import {linkedAssetPath} from "../src/features/files/html-link.ts";
import {fileOptionStart} from "../src/primitives/path-label.ts";
import {createCodeHighlights, languageFromPath as langFromName} from "../src/primitives/syntax-highlight.ts";

const labels = {
  en: {
    sheet: "Worksheet",
    loading: "Opening document…",
    encoding: "Save the file as UTF-8 or BOM-marked UTF-16 and try again.",
    large: "The document exceeds the preview size limit.",
    invalid: "The file could not be read in this preview format.",
    empty: "This worksheet has no visible cells.",
    formulaWarn: "Formula results may be missing or out of date.",
    zoomIn: "Zoom in",
    zoomOut: "Zoom out",
    source: "Source",
    find: "Find in file",
    search: "Find",
    previous: "Previous match",
    next: "Next match",
    close: "Close search",
    noMatches: "No matches",
    case: "Match case",
    word: "Whole word",
    re: "Regular expression",
    invalidRegex: "Invalid pattern",
    ...(__RSI_PREVIEW_FRAME__ ? {
      timeout: "The document took too long to open.",
      staticSafe: "Static safe",
      sourceFile: "Source file",
      preview: "Preview",
      scripted: "Run local scripts in an isolated preview",
    } : {
      fit: "Fit",
      actualSize: "Actual size",
      rotateLeft: "Rotate left",
      rotateRight: "Rotate right",
      prevPage: "Previous page",
      pageNotice: "Pages that could not be read",
      pageError: "Page unavailable",
      nextPage: "Next page",
      rendered: "Rendered",
      frontmatter: "Frontmatter",
      wrap: "Wrap lines",
      unwrap: "Turn off wrapping",
    }),
  },
  "zh-CN": {
    sheet: "工作表",
    loading: "正在打开文档…",
    encoding: "请将文件另存为 UTF-8 或带 BOM 的 UTF-16 后重试。",
    large: "文档超过预览大小限制。",
    invalid: "无法将此文件按此预览格式读取。",
    empty: "此工作表没有可见单元格。",
    formulaWarn: "公式结果可能缺失或已过期。",
    zoomIn: "放大",
    zoomOut: "缩小",
    source: "源码",
    find: "在文件中查找",
    search: "查找",
    previous: "上一个匹配项",
    next: "下一个匹配项",
    close: "关闭查找",
    noMatches: "无匹配项",
    case: "区分大小写",
    word: "全字匹配",
    re: "正则表达式",
    invalidRegex: "无效的正则表达式",
    ...(__RSI_PREVIEW_FRAME__ ? {
      timeout: "打开文档超时。",
      staticSafe: "安全静态",
      sourceFile: "源码文件",
      preview: "预览",
      scripted: "在独立预览中运行本地脚本",
    } : {
      fit: "适应宽度",
      actualSize: "原始尺寸",
      rotateLeft: "向左旋转",
      rotateRight: "向右旋转",
      prevPage: "上一页",
      pageNotice: "无法读取的页面",
      pageError: "页面不可用",
      nextPage: "下一页",
      rendered: "渲染视图",
      frontmatter: "前置元数据",
      wrap: "自动换行",
      unwrap: "关闭自动换行",
    }),
  },
};

let nextSheetId = 0;

export function createLocalPreviewRenderer(hostElement, options = {}) {
  const doc = hostElement.ownerDocument;
  const win = doc.defaultView || window;
  let sourceView, onRevealLine;
  let activeCleanups = [];

  function node(tag, className, text) {
    const element = doc.createElement(tag);
    if (className) element.className = className;
    if (text !== undefined) element.textContent = text;
    return element;
  }

  function makeButton(label, onClick, pressed) {
    const btn = node("button", "", label);
    btn.type = "button";
    if (pressed !== undefined) btn.setAttribute("aria-pressed", String(pressed));
    btn.addEventListener("click", onClick);
    return btn;
  }

  function iconButton(glyph, name, onClick) {
    const button = makeButton(glyph, onClick);
    button.title = name;
    button.setAttribute("aria-label", name);
    return button;
  }

  function noticeAction(label,notice) {
    notice.popover = "auto";
    const button = node("button","","⚠");
    button.type = "button";
    button.setAttribute("aria-label",label);
    button.title = label;
    button.popoverTargetElement = notice;
    return button;
  }

  let renderGeneration = 0;

  function reset() {
    renderGeneration++;
    if (sourceView) {
      sourceView.dispose();
      sourceView = undefined;
    }
    onRevealLine = undefined;
    if (activeCleanups.length) {
      const cleanups = activeCleanups;
      activeCleanups = [];
      for (const fn of cleanups) {
        try { fn(); } catch {}
      }
    }
    hostElement.classList.remove("sheet");
    if (hostElement.firstChild) hostElement.replaceChildren();
  }

  function mountErrorNotice(error, strings) {
    const reason = ["large", "encoding"].includes(error?.message) ? error.message : "invalid";
    const notice = node("p", "notice", strings[reason] ?? strings.invalid);
    notice.setAttribute("role", "status");
    hostElement.replaceChildren(notice);
  }

  // Keep each renderer inside its build branch so the other bundle can omit it.
  let showDocument;
  if (__RSI_PREVIEW_FRAME__) {
    /* ---------- Sandboxed HTML Preview ---------- */
    function mountHtml(text, strings, name, linked, line) {
      const shell = node("div","preview-shell");
      const bar = node("div","preview-bar");
      const stage = node("div","preview-stage");
      let mode = line ? "source" : "static";
      let file;
      let assets;
      if (linked) activeCleanups.push(() => linked?.close());

      function receive({data}) {
        linked.close();
        linked = undefined;
        assets = data;
        if (mode === "preview") render();
        else if (mode === "source") showSourceFile();
      }

      function showSourceFile() {
        if (!assets?.size) return;
        if (!file) {
          // Multiple references to a single file share the same transferred asset.
          const files = new Map();
          for (const [reference,asset] of assets) {
            if (!files.has(asset)) files.set(asset,{path:linkedAssetPath(reference),reference});
          }
          file = node("select","linked-source");
          file.setAttribute("aria-label",strings.sourceFile);
          file.add(new Option(name,""));
          for (const {path,reference} of files.values()) {
            file.add(new Option(path.slice(fileOptionStart(path,files.values())),reference));
          }
          file.addEventListener("change",() => render());
          bar.querySelector('[aria-pressed="true"]').after(file);
        }
        file.title = file.value || name;
      }

      function render(line) {
        sourceView?.dispose();
        sourceView = undefined;
        if (linked && mode !== "static") {
          if (!linked.onmessage) {
            linked.onmessage = receive;
            linked.postMessage(null);
          }
          if (mode === "preview") {
            stage.replaceChildren(node("p","notice",strings.loading));
            return;
          }
        }
        if (file) file.hidden = mode !== "source";
        if (mode === "source") {
          showSourceFile();
          const source = assets?.get(file?.value);
          const language = !source ? "html" : source.kind === "script" ? "js" : "css";
          sourceView = mountSource(stage,source?.data ?? text,language,
            strings,createCodeHighlights,{bar,wrapped:true,line});
          return;
        }
        const scripted = mode === "preview";
        const frame = node("iframe","html-sandbox-host");
        frame.title = name;
        frame.setAttribute("sandbox",scripted ? "allow-scripts" : "");
        frame.referrerPolicy = "no-referrer";
        frame.setAttribute("aria-busy","true");
        frame.addEventListener("load",() => frame.setAttribute("aria-busy","false"),{once:true});
        frame.srcdoc = options.packedHtml(text,assets,scripted);
        stage.replaceChildren(frame);
      }

      for (const [value, label] of [["static", strings.staticSafe], ["preview", strings.preview], ["source", strings.source]]) {
        function select(line) {
          mode = value;
          bar.querySelector('[aria-pressed="true"]').setAttribute("aria-pressed", "false");
          button.setAttribute("aria-pressed", "true");
          render(line);
        }
        const button = makeButton(label, () => { if (mode !== value) select(); }, mode === value);
        if (value === "preview") {
          button.title = strings.scripted;
          button.setAttribute("aria-description",strings.scripted);
        }
        if (value === "source") onRevealLine = line => {
          if (mode === "source" && !file?.value) return sourceView.scrollToLine(line);
          if (file) file.value = "";
          if (mode === "source") render(line);
          else select(line);
        };
        bar.append(button);
      }
      shell.prepend(bar);
      shell.append(stage);
      hostElement.replaceChildren(shell);
      render(line);
    }

    function openWorkerSheet(bytes, parser, format, strings) {
      const notice = node("p", "notice", strings.loading);
      notice.setAttribute("role", "status");
      hostElement.append(notice);
      const url = URL.createObjectURL(parser);
      let worker, timer;
      let closed = false;
      function close() {
        if (closed) return;
        closed = true;
        clearTimeout(timer);
        worker?.terminate();
        URL.revokeObjectURL(url);
        win.removeEventListener("pagehide", close);
      }
      activeCleanups.push(close);
      function fail(reason) {
        if (closed) return;
        close();
        notice.textContent = strings[reason] ?? strings.invalid;
      }
      try {
        worker = new Worker(url, { name: "preview-parser" });
        worker.onmessage = ({ data }) => {
          if (closed) return;
          if (data.error) { fail(data.error); return; }
          close();
          mountSheet(data.sheets, strings);
        };
        worker.onerror = worker.onmessageerror = () => fail("invalid");
        timer = setTimeout(() => fail("timeout"), 15_000);
        win.addEventListener("pagehide", close, { once: true });
        worker.postMessage({ bytes, format }, [bytes.buffer]);
      } catch { fail("invalid"); }
    }

    showDocument = ({bytes,parser,format,name,linked,line}, strings, ext) => {
      if (parser instanceof Blob) {
        openWorkerSheet(bytes, parser, format, strings);
      } else if (ext === "html" || ext === "htm") {
        mountHtml(new TextDecoder().decode(bytes), strings, name, linked, line);
      }
    };
  } else {
    let imageUrls;
    function imageUrl(key, data, mime) {
      if (!imageUrls) {
        imageUrls = new Map();
        const release = () => {
          for (const url of imageUrls.values()) URL.revokeObjectURL(url);
          imageUrls.clear();
        };
        win.addEventListener("pagehide",release);
        activeCleanups.push(() => {
          win.removeEventListener("pagehide",release);
          release();
          imageUrls = undefined;
        });
      }
      let url = imageUrls.get(key);
      if (!url) {
        url = URL.createObjectURL(data instanceof Blob ? data : new Blob([data],{type:mime}));
        imageUrls.set(key,url);
      }
      return url;
    }

    /* ---------- Code & Diff Preview ---------- */
    function mountCode(text, name, strings, line, restore) {
      const wrapped = restore?.wrapped ?? false;
      const lang = langFromName(name);
      const shell = node("div", "preview-shell");
      const stage = node("div", lang === "text" ? "preview-stage is-plain-text" : "preview-stage");
      const bar = lang === "text" ? null : node("div", "preview-bar");
      if (bar) {
        const wrapBtn = makeButton(strings.wrap, () => {
          wrapBtn.setAttribute("aria-pressed", String(sourceView.toggleWrap()));
        }, wrapped);
        bar.append(node("span", "meta-pill", lang.toUpperCase()), node("span", "spacer"), wrapBtn);
        shell.append(bar);
      }
      shell.append(stage);
      hostElement.replaceChildren(shell);
      sourceView = mountSource(stage,text,lang,strings,createCodeHighlights,{
        bar,line,wrapped,restore,copyButton:bar && options.sourceCopy?.(text),
      });
      onRevealLine = sourceView.scrollToLine;
    }

    function load(module, strings, show) {
      const gen = renderGeneration;
      void module.then(value => {
        if (gen === renderGeneration) show(value);
      }).catch(error => { if (gen === renderGeneration) mountErrorNotice(error,strings); });
    }

    /* ---------- Markdown + YAML Frontmatter ---------- */
    function mountMarkdown(text, strings, prepare, line, restore) {
      const shell = node("div", "preview-shell");
      const bar = node("div", "preview-bar");
      const stage = node("div", "preview-stage");
      let source = !!(line || restore);
      let observer, tokenHighlights, pending, bundle;
      function clearArticle() {
        pending?.abort();
        pending = undefined;
        observer?.disconnect();
        observer = undefined;
        tokenHighlights?.clear();
      }
      activeCleanups.push(clearArticle);

      function showArticle({markdownDocument}) {
        tokenHighlights ??= createCodeHighlights();
        const {article, more} = markdownDocument(text,bundle?.assets,node,strings,tokenHighlights,
          asset => imageUrl(asset,asset.data),bundle?.parsed);
        if (more()) {
          const sentinel = node("div","md-tail-sentinel");
          article.append(sentinel);
          observer = new win.IntersectionObserver((entries, current) => {
            if (current !== observer || !entries.some(e => e.isIntersecting)) return;
            sentinel.remove();
            if (more()) article.append(sentinel);
            else observer.disconnect();
          }, {root:stage,rootMargin:"400px"});
          observer.observe(sentinel);
        }
        stage.replaceChildren(article);
      }

      function render(line, restore) {
        if (source) {
          renderGeneration++;
          clearArticle();
          sourceView = mountSource(stage,text,"md",strings,createCodeHighlights,{
            bar,wrapped:true,line,restore,copyButton:options.sourceCopy?.(text),
          });
        } else {
          sourceView?.dispose();
          sourceView = undefined;
          const renderer = import("./markdown-document.js");
          if (!prepare) {
            stage.replaceChildren();
            load(renderer,strings,showArticle);
            return;
          }
          const status = node("p","notice",strings.loading);
          status.setAttribute("role","status");
          stage.replaceChildren(status);
          pending = prepare();
          const ready = pending.promise.catch(error => {
            if (error?.name === "TimeoutError") return {};
            if (error?.name !== "AbortError") throw error;
          });
          load(Promise.all([renderer,ready]),strings,([module, result]) => {
            pending = undefined;
            if (!result) return;
            if (result.parsed) {
              bundle = result;
              prepare = undefined;
            }
            showArticle(module);
          });
        }
      }
      function select(toSource, line) {
        source = toSource;
        rBtn.setAttribute("aria-pressed", String(!source));
        sBtn.setAttribute("aria-pressed", String(source));
        render(line);
      }
      const rBtn = makeButton(strings.rendered, () => { if (source) select(false); }, !source);
      const sBtn = makeButton(strings.source, () => { if (!source) select(true); }, source);
      onRevealLine = line => source ? sourceView.scrollToLine(line) : select(true,line);
      bar.append(rBtn, sBtn);
      shell.append(bar, stage);
      hostElement.replaceChildren(shell);
      render(line,restore);
    }

    /** A local scrollport owns its controls and wheel anchor. No zoom state survives the document. */
    function zoomViewport(shell, stage, strings, change, {minimum=0.1} = {}) {
      shell.classList.add("zoom-viewport");
      const bar = node("div","preview-bar floating-zoom");
      let value = 1;
      const fit = makeButton(strings.fit,() => change(null),true);
      const actual = iconButton("100%",strings.actualSize,() => change(1));
      const out = iconButton("−",strings.zoomOut,() => change(Math.max(minimum,value-0.25)));
      const into = iconButton("+",strings.zoomIn,() => change(Math.min(4,value+0.25)));
      const percent = node("output","meta-pill");
      bar.append(fit,out,percent,into,actual);
      shell.append(bar);
      stage.addEventListener("wheel", event => {
        if (!(event.ctrlKey || event.metaKey) || !event.deltaY) return;
        event.preventDefault();
        const unit = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? 16
          : event.deltaMode === WheelEvent.DOM_DELTA_PAGE ? stage.clientHeight : 1;
        const delta = Math.max(-40, Math.min(40, event.deltaY * unit));
        if (delta > 0 ? out.disabled : into.disabled) return;
        change(Math.min(4,Math.max(minimum,value * Math.exp(-delta * 0.01))),event);
      }, {passive:false});
      return function sync(next,fitting) {
        value = next;
        fit.setAttribute("aria-pressed",String(fitting));
        actual.setAttribute("aria-pressed",String(!fitting && value === 1));
        out.disabled = next <= minimum;
        into.disabled = next >= 4;
        percent.textContent = Math.round(next * 100) + "%";
      };
    }

    function mountImage(bytes, mime, name, strings) {
      const shell = node("div","preview-shell");
      const stage = node("div","img-stage");
      const img = node("img","preview-image");
      img.alt = name;
      img.draggable = false;
      img.decoding = "sync";
      stage.append(img);
      shell.append(stage);
      let zoom = null, drag;
      const show = zoomViewport(shell,stage,strings, (next, event) => {
        if (!img.naturalWidth || next === zoom) return;
        const previous = img.getBoundingClientRect();
        const viewport = stage.getBoundingClientRect();
        const x = event?.clientX ?? viewport.left + stage.clientWidth / 2;
        const y = event?.clientY ?? viewport.top + stage.clientHeight / 2;
        zoom = next;
        img.style.maxWidth = zoom === null ? "100%" : "none";
        img.style.width = zoom === null ? "" : img.naturalWidth * zoom + "px";
        const bounds = img.getBoundingClientRect();
        const ratio = bounds.width / previous.width;
        stage.scrollLeft += bounds.left + (x - previous.left) * ratio - x;
        stage.scrollTop += bounds.top + (y - previous.top) * ratio - y;
        refresh();
      },{minimum:0.25});
      function refresh() {
        if (!img.naturalWidth) return;
        const pannable = stage.scrollWidth > stage.clientWidth || stage.scrollHeight > stage.clientHeight;
        show(zoom ?? img.offsetWidth / img.naturalWidth, zoom === null);
        stage.classList.toggle("is-pannable",pannable);
        stage.tabIndex = pannable ? 0 : -1;
      }
      stage.addEventListener("pointerdown",event => {
        if (drag || event.button !== 0 || event.pointerType === "touch" || !stage.classList.contains("is-pannable")) return;
        stage.setPointerCapture(event.pointerId);
        drag = {id:event.pointerId,x:stage.scrollLeft+event.clientX,y:stage.scrollTop+event.clientY};
        stage.classList.add("is-panning");
      });
      stage.addEventListener("pointermove",event => {
        if (drag?.id !== event.pointerId) return;
        stage.scrollLeft = drag.x - event.clientX;
        stage.scrollTop = drag.y - event.clientY;
      });
      function endPan(event) {
        if (drag?.id !== event.pointerId) return;
        drag = undefined;
        stage.classList.remove("is-panning");
      }
      stage.addEventListener("lostpointercapture",endPan);
      stage.addEventListener("pointercancel",endPan);
      const observer = new ResizeObserver(refresh);
      img.onload = () => observer.observe(stage);
      img.onerror = () => { reset(); mountErrorNotice(null,strings); };
      activeCleanups.push(() => {
        observer.disconnect();
        img.onload = img.onerror = null;
        img.removeAttribute("src");
      });
      hostElement.replaceChildren(shell);
      const blob = new Blob([bytes],{type:mime});
      img.src = imageUrl(name,blob);
      return blob;
    }

    function mountPdf(initial, strings, worker) {
      const shell = node("div","preview-shell");
      const bar = node("div","preview-bar");
      const stage = node("div","doc-stage");
      const track = node("div","pdf-virtual-track");
      stage.dataset.previewFormat = "pdf";
      stage.dataset.totalPages = String(initial.total);
      stage.tabIndex = 0;
      stage.append(track);
      shell.append(bar,stage);
      let {zoom,total} = initial;
      let fitting = true, current = 0, rotation = 0, revision = 0, frame = 0, jumpTop;
      const pageLabel = node("span","meta-pill");
      const offsets = new Float64Array(total+1);
      const geometry = new Map([[0,initial.dimensions]]);
      const mounted = new Map();
      const errors = new Set();
      const previous = iconButton("‹",strings.prevPage,() => jump(current-1));
      const next = iconButton("›",strings.nextPage,() => jump(current+1));
      const notice = node("div","pdf-page-notice");
      const warning = noticeAction(strings.pageNotice,notice);
      warning.hidden = true;
      const pageZoom = zoomViewport(shell,stage,strings,(scale,event) => layout(scale,rotation,event));
      const rotate = amount => layout(fitting ? null : zoom,(rotation+amount+360)%360);
      bar.append(previous,pageLabel,next,node("span","spacer"),warning,notice,
        iconButton("↺",strings.rotateLeft,()=>rotate(-90)),iconButton("↻",strings.rotateRight,()=>rotate(90)));
      hostElement.replaceChildren(shell);

      function size(index) { return orientedSize(geometry.get(index) ?? initial.dimensions,rotation); }
      function pageAt(top) {
        let lo = 0, hi = total;
        while (hi-lo>1) {
          const mid = (lo+hi)>>>1;
          if (offsets[mid] <= top) lo = mid;
          else hi = mid;
        }
        return lo;
      }
      function resizeTrack() {
        const first = size(0);
        let width = first.width;
        for (let i=0;i<total;i++) {
          const page = geometry.has(i) ? size(i) : first;
          offsets[i+1] = offsets[i]+page.height*zoom+14;
          width = Math.max(width,page.width);
        }
        track.style.height = offsets[total]-14+"px";
        track.style.minWidth = width*zoom+"px";
      }
      function position(box,index) {
        const {width,height,angle} = size(index);
        box.style.top = offsets[index]+"px";
        box.style.width = width*zoom+"px";
        box.style.height = height*zoom+"px";
        box.dataset.rotation = String(angle);
      }
      function label() {
        pageLabel.textContent = (current+1)+" / "+total;
        previous.disabled = current === 0;
        next.disabled = current === total-1;
      }
      function showPage(result) {
        const {index,dimensions,bitmap,failed} = result;
        const box = mounted.get(index);
        if (!box || result.revision !== revision) { bitmap?.close(); return; }
        if (!geometry.has(index)) {
          const old = size(index);
          geometry.set(index,dimensions);
          const page = size(index);
          if (page.width !== old.width || page.height !== old.height) {
            const before = offsets[current];
            resizeTrack();
            for (const [n,el] of mounted) position(el,n);
            stage.scrollTop += offsets[current]-before;
          } else if (old.angle !== page.angle) position(box,index);
        }
        if (failed) {
          box.classList.add("failed");
          box.append(node("p","notice",strings.pageError));
          if (!errors.has(index)) {
            errors.add(index);
            warning.hidden = false;
            notice.append(makeButton(strings.pageError+" · "+(index+1),()=>{ jump(index); notice.hidePopover(); }));
          }
          return;
        }
        const canvas = node("canvas");
        if (bitmap) {
          canvas.width = bitmap.width;
          canvas.height = bitmap.height;
          const context = canvas.getContext("bitmaprenderer");
          if (context) context.transferFromImageBitmap(bitmap);
          else canvas.getContext("2d",{alpha:false}).drawImage(bitmap,0,0);
          bitmap.close();
        } else {
          canvas.width = result.w;
          canvas.height = result.h;
          paintPage(canvas.getContext("2d",{alpha:false}),result.display,size(index).angle,zoom,result.ratio);
        }
        const layer = node("div","pdf-text-layer");
        layer.style.width = dimensions.width+"px";
        layer.style.height = dimensions.height+"px";
        const angle = size(index).angle;
        const translate = angle === 90 ? "translate(0,-100%)" : angle === 180 ? "translate(-100%,-100%)"
          : angle === 270 ? "translate(-100%,0)" : "";
        layer.style.transform = "scale("+zoom+") rotate("+angle+"deg) "+translate;
        for (const {text,x,y,fontSize} of result.runs) {
          const span = node("span","",text);
          span.style.fontSize = fontSize+"px";
          span.style.left = x+"px";
          span.style.top = y-fontSize*0.85+"px";
          layer.append(span);
        }
        box.replaceChildren(canvas,layer);
        box.dataset.rendered = "1";
      }
      function visible(first) {
        const top = stage.scrollTop;
        const from = pageAt(top-100);
        const until = pageAt(top+stage.clientHeight+100);
        for (const [index,box] of mounted) {
          if (index < from-1 || index > until+1) {
            box.remove();
            mounted.delete(index);
          }
        }
        for (let index=from;index<=until;index++) {
          if (mounted.has(index)) continue;
          const box = node("div","pdf-page-shell");
          box.dataset.pageIndex = String(index+1);
          position(box,index);
          mounted.set(index,box);
          track.append(box);
          if (first && index === 0) showPage(first);
          else worker.send({index,revision,rotation,zoom,dpr:win.devicePixelRatio});
        }
        if (top !== jumpTop) current = pageAt(top+1);
        label();
      }
      function jump(index) {
        stage.scrollTop = offsets[index];
        // Several short trailing pages can share the same clamped scroll position.
        jumpTop = stage.scrollTop;
        current = index;
        visible();
      }
      function layout(scale,nextRotation,event) {
        const rect = stage.getBoundingClientRect();
        const x = event ? event.clientX-rect.left : stage.clientWidth/2;
        const y = event ? event.clientY-rect.top : stage.clientHeight/2;
        const anchor = pageAt(stage.scrollTop+y-12);
        const old = size(anchor);
        const [px,py] = quarterTurn(
          0.5+(stage.scrollLeft+x-12-track.offsetWidth/2)/(old.width*zoom),
          (stage.scrollTop+y-12-offsets[anchor])/(old.height*zoom),
          nextRotation-rotation,
        );
        rotation = nextRotation;
        const page = size(anchor);
        const previous = zoom;
        fitting = scale === null;
        zoom = scale ?? fitWidthZoom(stage.clientWidth-24,page.width);
        pageZoom(zoom,fitting);
        if (zoom === previous && old.angle === page.angle) return;
        revision++;
        mounted.clear();
        track.replaceChildren();
        resizeTrack();
        stage.scrollLeft = 12 + track.offsetWidth/2 + (px-0.5)*page.width*zoom - x;
        jumpTop = undefined;
        stage.scrollTop = 12+offsets[anchor]+py*page.height*zoom-y;
        visible();
      }
      stage.addEventListener("scroll",() => {
        if (!frame) frame = win.requestAnimationFrame(()=>{ frame=0; visible(); });
      },{passive:true});
      const resize = new ResizeObserver(() => {
        if (!stage.clientWidth || !stage.clientHeight) return;
        if (fitting) layout(null,rotation);
        visible();
      });
      resize.observe(stage);
      activeCleanups.push(() => {
        resize.disconnect();
        if (frame) win.cancelAnimationFrame(frame);
      });
      resizeTrack();
      pageZoom(zoom,fitting);
      visible(initial);
      return showPage;
    }

    /* ---------- Direct OOXML (.docx / .pptx) Paginated Renderer ---------- */
    function appendRuns(parent, runs) {
      for (const r of runs) {
        const span = node("span", "", r.text);
        if (r.bold) span.style.fontWeight = "700";
        if (r.italic) span.style.fontStyle = "italic";
        if (r.underline) span.style.textDecoration = "underline";
        if (r.strike) span.style.textDecoration = r.underline ? "underline line-through" : "line-through";
        if (r.code) span.style.fontFamily = "ui-monospace, monospace";
        if (r.color) span.style.color = r.color;
        parent.append(span);
      }
    }

    function mountOoxmlDoc(docData, strings) {
      const shell = node("div", "preview-shell");
      const bar = node("div", "preview-bar");
      const stage = node("div", "doc-stage");
      stage.dataset.previewFormat = docData.kind;

      function addImage(parent, id) {
        const entry = docData.media[id];
        if (!(entry?.bytes instanceof Uint8Array)) return;
        const img = node("img");
        img.src = imageUrl(id,entry.bytes,entry.mime);
        img.alt = "";
        parent.append(img);
      }

      let current = 1;
      const total = docData.kind === "docx" ? docData.pages.length : docData.slides.length;
      const pageLabel = node("span", "meta-pill", `${current} / ${total}`);

      const frag = doc.createDocumentFragment();
      if (docData.kind === "docx") {
        docData.pages.forEach((blocks, idx) => {
          const page = node("section", "ooxml-page");
          page.dataset.pageIndex = String(idx + 1);
          for (const blk of blocks) {
            if (blk.kind === "heading") {
              const h = node(`h${Math.min(6, Math.max(1, blk.level))}`);
              appendRuns(h, blk.runs);
              page.append(h);
            } else if (blk.kind === "paragraph") {
              const p = node("p");
              appendRuns(p, blk.runs);
              page.append(p);
            } else if (blk.kind === "listItem") {
              const p = node("p");
              p.style.paddingInlineStart = `${16 + blk.level * 14}px`;
              p.textContent = "• ";
              appendRuns(p, blk.runs);
              page.append(p);
            } else if (blk.kind === "table") {
              const tbl = node("table");
              for (const row of blk.rows) {
                const tr = node("tr");
                for (const cell of row) tr.append(node("td", "", cell));
                tbl.append(tr);
              }
              page.append(tbl);
            } else if (blk.kind === "image") addImage(page,blk.mediaId);
          }
          frag.append(page);
        });
      } else {
        for (const slide of docData.slides) {
          const card = node("section", "ooxml-page pptx-slide");
          card.dataset.pageIndex = String(slide.index);
          card.append(node("h2", "", slide.title));
          for (const blk of slide.blocks) {
            const p = node("p", "", blk.text);
            if (blk.level > 0) p.style.paddingInlineStart = `${blk.level * 16}px`;
            card.append(p);
          }
          for (const tblRows of slide.tables || []) {
            const tbl = node("table");
            for (const r of tblRows) {
              const tr = node("tr");
              for (const c of r) tr.append(node("td", "", c));
              tbl.append(tr);
            }
            card.append(tbl);
          }
          for (const mid of slide.images) addImage(card,mid);
          frag.append(card);
        }
      }
      stage.append(frag);

      function jump(next) {
        current = Math.min(total, Math.max(1, next));
        pageLabel.textContent = `${current} / ${total}`;
        stage.querySelector(`[data-page-index="${current}"]`)?.scrollIntoView({ block: "start" });
      }

      bar.append(
        iconButton("‹", strings.prevPage, () => jump(current - 1)),
        pageLabel,
        iconButton("›", strings.nextPage, () => jump(current + 1)),
      );
      shell.append(bar,stage);
      hostElement.replaceChildren(shell);
      let fitting = true;
      const show = zoomViewport(shell,stage,strings,apply);
      function apply(next) {
        fitting = next === null;
        const zoom = next ?? fitWidthZoom(stage.clientWidth-32,760);
        stage.style.setProperty("--zoom",String(zoom));
        show(zoom,fitting);
      }
      apply(null);
      const resize = new ResizeObserver(() => { if (fitting && stage.clientWidth) apply(null); });
      resize.observe(stage);
      activeCleanups.push(() => resize.disconnect());
    }

    showDocument = (payload, strings, ext) => {
      const {bytes,mime,name,format,line,restore} = payload;
      if (typeof mime === "string" && mime.startsWith("image/")) {
        return mountImage(bytes,mime,name,strings);
      }
      if (format === "pdf" || format === "xlsx") {
        let showPage;
        const worker = payload.layoutSession(format, result => {
          if (result.error) {
            worker.close();
            mountErrorNotice(new Error(result.error),strings);
          } else if (result.sheets) {
            worker.close();
            mountSheet(result.sheets,strings);
          }
          else if (showPage) showPage(result);
          else showPage = mountPdf(result,strings,worker);
        });
        activeCleanups.push(worker.close);
        worker.send({format,bytes,index:0,available:hostElement.clientWidth-24,dpr:win.devicePixelRatio,rotation:0,revision:0});
      } else if (format === "docx" || format === "pptx") {
        load(import("./openxml-doc.js"),strings,({readDocx,readPptx})=>{
          mountOoxmlDoc((format === "docx" ? readDocx : readPptx)(bytes), strings);
        });
      } else if (format === "csv" || format === "tsv") {
        load(import("./delimited-sheet.js"),strings,({readDelimited})=>{
          mountSheet(readDelimited(bytes, format, MAX_SHEET_CELLS),strings);
        });
      } else if (ext === "md" || ext === "markdown" || ext === "mdx") {
        mountMarkdown(payload.markdown?.source ?? new TextDecoder().decode(bytes),strings,payload.markdown?.prepare,line,restore);
      } else if ((ext === "diff" || ext === "patch") && bytes.length && payload.renderPatch) {
        activeCleanups.push(payload.renderPatch(hostElement,new TextDecoder().decode(bytes),name));
      } else {
        mountCode(new TextDecoder().decode(bytes), name, strings, line, restore);
      }
    };
  }

  /* ---------- Spreadsheet ---------- */
  function columnName(index) {
    let name = "";
    for (let n = index + 1; n; n = Math.floor((n - 1) / 26)) {
      name = String.fromCharCode(65 + (n - 1) % 26) + name;
    }
    return name;
  }

  function worksheetIndex(index, jumps) {
    if (!jumps) return index;
    let low = 0, high = jumps.length;
    while (low < high) {
      const middle = (low + high) >>> 1;
      if (jumps[middle][0] <= index) low = middle + 1;
      else high = middle;
    }
    return low ? index + jumps[low - 1][1] : index;
  }

  function mountSheet(sheets, strings) {
    hostElement.classList.add("sheet");
    const toolbar = node("div", "sheet-toolbar");
    const address = node("b"), value = node("output");
    const notice = node("div", "sheet-formula-notice", strings.formulaWarn);
    const sheetId = "worksheet-" + (++nextSheetId);
    notice.id = sheetId + "-formula";
    const warning = noticeAction(strings.formulaWarn,notice);
    warning.className = "sheet-warning";
    notice.setAttribute("role", "note");

    let zoomPct = 100;
    const zoomWrap = node("div", "sheet-zoom");
    const zoomReadout = node("span", "meta-pill", "100%");
    const applySheetZoom = next => {
      zoomPct = Math.min(400, Math.max(25, next));
      zoomReadout.textContent = `${zoomPct}%`;
      grid.style.zoom = `${zoomPct}%`;
    };
    zoomWrap.append(
      iconButton("−", strings.zoomOut, () => applySheetZoom(zoomPct - 25)),
      zoomReadout,
      iconButton("+", strings.zoomIn, () => applySheetZoom(zoomPct + 25)),
    );

    const grid = node("div", "grid"), canvas = node("div", "canvas");
    grid.tabIndex = 0;
    grid.setAttribute("role", "grid");
    grid.setAttribute("aria-readonly", "true");
    grid.setAttribute("aria-multiselectable", "true");
    grid.append(canvas);
    const tabs = node("div","sheet-tabs");
    const panel = node("div","sheet-panel");
    panel.append(grid);
    if (sheets.length > 1) {
      panel.setAttribute("role","tabpanel");
      panel.id = sheetId;
      tabs.setAttribute("role","tablist");
      tabs.setAttribute("aria-label", strings.sheet);
      for (const [index,entry] of sheets.entries()) {
        const tab = makeButton(entry.name,() => display(index));
        tab.tabIndex = -1;
        tab.setAttribute("aria-selected","false");
        tab.id = sheetId + "-tab-" + index;
        tab.setAttribute("role","tab");
        tab.setAttribute("aria-controls",sheetId);
        tab.addEventListener("keydown",event => {
          const target = {ArrowLeft:(index+sheets.length-1)%sheets.length, ArrowRight:(index+1)%sheets.length,
            Home:0, End:sheets.length-1}[event.key];
          if (target === undefined) return;
          event.preventDefault();
          display(target);
          tabs.children[target].focus();
        });
        tabs.append(tab);
      }
    }
    toolbar.append(address, value, warning, notice, zoomWrap);
    const initialHostWidth = hostElement.clientWidth || 720;
    const initialHostHeight = Math.max(240, (hostElement.clientHeight || 560) - 42);
    let mountedToHost = false;
    const rowHeight = 28, gutter = 52;
    let columnWidth, columnOffsets, firstColumn, lastColumn, firstRow, lastRow;
    let frozen, merged, selectedTab;
    function columnStart(index) {
      return columnOffsets ? columnOffsets[index] : index * columnWidth;
    }
    function columnAt(offset) {
      if (!columnOffsets) return Math.min(columns,Math.max(0,Math.floor(offset/columnWidth)));
      let lo = 0, hi = columns;
      while (hi-lo > 1) {
        const mid = (lo+hi)>>>1;
        if (columnOffsets[mid] <= offset) lo = mid;
        else hi = mid;
      }
      return lo;
    }
    let sheet, height, columns, row = 0, col = 0, anchorRow = 0, anchorCol = 0, scheduled = 0;
    let activeCellEl = null;

    function gridText(r, c) {
      const cell = sheet.rows[r]?.[c];
      return cell?.text ?? cell ?? "";
    }

    function highlight(range, freshDraw = false) {
      let previous = null;
      if (!freshDraw) {
        previous = activeCellEl && activeCellEl.isConnected ? activeCellEl : canvas.querySelector(".cell[id]");
        previous?.removeAttribute("id");
      }
      const active =
        freshDraw
          ? activeCellEl
          : canvas.querySelector(`[data-row="${row}"][data-col="${col}"]`);
      activeCellEl = active;
      if (active) {
        active.id = sheetId + "-" + address.textContent;
        grid.setAttribute("aria-activedescendant", active.id);
      } else grid.removeAttribute("aria-activedescendant");
      if (!range) {
        previous?.removeAttribute("aria-selected");
        active?.setAttribute("aria-selected", "true");
        return;
      }
      const top = Math.min(row, anchorRow), bottom = Math.max(row, anchorRow);
      const left = Math.min(col, anchorCol), right = Math.max(col, anchorCol);
      for (const cell of canvas.querySelectorAll('[role="gridcell"]')) {
        const r = Number(cell.dataset.row), c = Number(cell.dataset.col);
        if (r >= top && r <= bottom && c >= left && c <= right) cell.setAttribute("aria-selected", "true");
        else cell.removeAttribute("aria-selected");
      }
    }

    function draw() {
      scheduled = 0;
      const gridW = mountedToHost ? grid.clientWidth : initialHostWidth;
      const gridH = mountedToHost ? grid.clientHeight : initialHostHeight;
      const space = Math.max(96, gridW - gutter);
      const width = Math.max(96, space / Math.max(1, Math.round(space / 112)));
      const resized = columnWidth !== width;
      if (resized) {
        columnWidth = width;
        if (columnOffsets) {
          for (let c=0;c<columns;c++) columnOffsets[c+1] = columnOffsets[c]+(sheet.widths[c] || width);
        }
        canvas.style.setProperty("--column-width", width + "px");
        canvas.style.width = gutter + columnStart(columns) + "px";
      }
      const startCol = columnAt(grid.scrollLeft);
      const endCol = Math.min(columns, columnAt(grid.scrollLeft+space-0.01)+1);
      const startRow = Number(frozen) + Math.max(0, Math.floor(grid.scrollTop / rowHeight));
      const endRow = Math.min(height, Math.ceil((grid.scrollTop + gridH) / rowHeight) - 1);
      if (!resized && firstColumn === startCol && lastColumn === endCol &&
          firstRow === startRow && lastRow === endRow) return;
      firstColumn = startCol;
      lastColumn = endCol;
      firstRow = startRow;
      lastRow = endRow;
      activeCellEl = null;
      const colSources = new Array(endCol - startCol);
      const colNames = new Array(endCol - startCol);
      const colAria = new Array(endCol - startCol);
      const colLefts = new Array(endCol - startCol);
      for (let c = startCol; c < endCol; c++) {
        const k = c - startCol;
        const sourceCol = worksheetIndex(c, sheet.columnJumps);
        colSources[k] = sourceCol;
        colNames[k] = columnName(sourceCol);
        colAria[k] = String(sourceCol + 2);
        colLefts[k] = gutter + columnStart(c) + "px";
      }
      const styles = sheet.styles;
      const visible = doc.createDocumentFragment();
      function drawRow(r) {
        const header = r === -1;
        const sourceRow = header ? -1 : worksheetIndex(r, sheet.rowJumps);
        const pinned = frozen && r === 0;
        const line = node("div", header ? "row letters" : pinned ? "row frozen" : "row");
        line.setAttribute("role", "row");
        line.setAttribute("aria-rowindex", String(sourceRow + 2));
        if (!header && !pinned) line.style.top = (r + 1) * rowHeight + "px";
        const index = node("span", "cell index", header ? "" : sourceRow + 1);
        index.setAttribute("role", header ? "columnheader" : "rowheader");
        line.append(index);
        const cellRole = header ? "columnheader" : "gridcell";
        for (let c = startCol; c < endCol; c++) {
          const k = c - startCol;
          const span = merged?.[r*columns+c];
          // Paint a merge once, even when its top-left corner is outside the virtual window.
          if (span && (c !== Math.max(span.col,startCol) || (!pinned && r !== Math.max(span.row,startRow)))) continue;
          const atRow = span?.row ?? r, atCol = span?.col ?? c;
          const sourceCol = span ? worksheetIndex(atCol,sheet.columnJumps) : colSources[k];
          const cellRow = span ? worksheetIndex(atRow,sheet.rowJumps) : sourceRow;
          const cell = node("span", "cell", header ? colNames[k] : gridText(cellRow, sourceCol));
          cell.setAttribute("role", cellRole);
          cell.setAttribute("aria-colindex", span ? String(sourceCol+2) : colAria[k]);
          if (span) {
            cell.setAttribute("aria-colspan", String(span.cols));
            cell.setAttribute("aria-rowspan", String(span.rows));
            cell.style.left = gutter+columnStart(atCol)+"px";
            cell.style.top = (atRow-r)*rowHeight+"px";
            cell.style.width = columnStart(atCol+span.cols)-columnStart(atCol)+"px";
            cell.style.height = span.rows*rowHeight+"px";
          } else {
            cell.style.left = colLefts[k];
            if (sheet.widths?.[c]) cell.style.width = sheet.widths[c]+"px";
          }
          if (!header) {
            cell.dataset.row = String(atRow);
            cell.dataset.col = String(atCol);
            if (atRow === row && atCol === col) activeCellEl = cell;
            const st = styles?.[`${cellRow}:${sourceCol}`];
            if (st) {
              if (st.b) cell.style.fontWeight = "700";
              if (st.i) cell.style.fontStyle = "italic";
              if (st.a) cell.style.textAlign = st.a;
              if (st.bg) cell.style.backgroundColor = st.bg;
            }
          }
          line.append(cell);
        }
        visible.append(line);
      }
      drawRow(-1);
      if (frozen) drawRow(0);
      for (let r = startRow; r < endRow; r++) drawRow(r);
      canvas.replaceChildren(visible);
      highlight(row !== anchorRow || col !== anchorCol, true);
    }

    function redraw() {
      if (!scheduled) scheduled = requestAnimationFrame(draw);
    }
    function describeSelection() {
      if (!height || !columns) {
        address.textContent = "";
        value.textContent = strings.empty;
        return;
      }
      const sourceRow = worksheetIndex(row, sheet.rowJumps), sourceCol = worksheetIndex(col, sheet.columnJumps);
      address.textContent = columnName(sourceCol) + (sourceRow + 1);
      const cell = sheet.rows[sourceRow]?.[sourceCol];
      value.textContent = cell?.formula ?? cell ?? "";
    }
    function select(r, c, extend) {
      if (!height || !columns) return;
      const hadRange = row !== anchorRow || col !== anchorCol;
      row = Math.min(height - 1, Math.max(0, r));
      col = Math.min(columns - 1, Math.max(0, c));
      const span = merged?.[row*columns+col];
      if (span && !extend) { row = span.row; col = span.col; }
      if (!extend) { anchorRow = row; anchorCol = col; }
      describeSelection();
      const left = columnStart(col), right = columnStart(col+1)+gutter, top = (row + 1) * rowHeight;
      if (left < grid.scrollLeft) grid.scrollLeft = left;
      else if (right > grid.scrollLeft + grid.clientWidth) grid.scrollLeft = Math.min(left,right-grid.clientWidth);
      if (row && top < grid.scrollTop + 2 * rowHeight) grid.scrollTop = top - 2 * rowHeight;
      else if (top + rowHeight > grid.scrollTop + grid.clientHeight) grid.scrollTop = top + rowHeight - grid.clientHeight;
      highlight(extend || hadRange);
    }
    function display(index) {
      sheet = sheets[index];
      if (selectedTab) {
        selectedTab.tabIndex = -1;
        selectedTab.setAttribute("aria-selected","false");
      }
      selectedTab = tabs.children[index];
      if (selectedTab) {
        selectedTab.tabIndex = 0;
        selectedTab.setAttribute("aria-selected","true");
        panel.setAttribute("aria-labelledby",selectedTab.id);
      }
      warning.hidden = !sheet.hasFormulas;
      if (notice.matches(":popover-open")) notice.hidePopover();
      if (sheet.hasFormulas) grid.setAttribute("aria-describedby", notice.id);
      else grid.removeAttribute("aria-describedby");
      height = sheet.height - (sheet.rowJumps?.at(-1)[1] ?? 0);
      columns = sheet.columns - (sheet.columnJumps?.at(-1)[1] ?? 0);
      columnOffsets = sheet.widths ? new Float64Array(columns+1) : undefined;
      frozen = height > 0;
      merged = undefined;
      if (sheet.merges) {
        merged = [];
        for (const span of sheet.merges) {
          if (!span.row && span.rows>1) frozen = false;
          for (let r=span.row;r<span.row+span.rows;r++) {
            const start = r*columns+span.col;
            for (let i=start;i<start+span.cols;i++) merged[i] = span;
          }
        }
      }
      grid.setAttribute("aria-label", sheet.name);
      grid.setAttribute("aria-rowcount", String(sheet.height + 1));
      grid.setAttribute("aria-colcount", String(sheet.columns + 1));
      canvas.style.height = (height + 1) * rowHeight + "px";
      columnWidth = undefined;
      if (grid.scrollTop !== 0 || grid.scrollLeft !== 0) grid.scrollTo(0, 0);
      row = col = anchorRow = anchorCol = 0;
      describeSelection();
      if (scheduled) cancelAnimationFrame(scheduled);
      draw();
    }
    grid.addEventListener("scroll", redraw, { passive: true });
    const sheetResize = new ResizeObserver(redraw);
    sheetResize.observe(grid);
    activeCleanups.push(() => {
      doc.removeEventListener("copy",copySelection);
      sheetResize.disconnect();
      if (scheduled) cancelAnimationFrame(scheduled);
    });
    grid.addEventListener("click", event => {
      const cell = event.target.closest('[role="gridcell"]');
      if (cell) {
        grid.focus({ preventScroll: true });
        select(Number(cell.dataset.row), Number(cell.dataset.col), event.shiftKey);
      }
    });
    grid.addEventListener("keydown", event => {
      let r = row, c = col;
      const end = event.ctrlKey || event.metaKey;
      const span = merged?.[row*columns+col];
      switch (event.key) {
        case "ArrowUp": r = end ? 0 : r - 1; break;
        case "ArrowDown": r = end ? height - 1 : span ? span.row+span.rows : r + 1; break;
        case "ArrowLeft": c = end ? 0 : c - 1; break;
        case "ArrowRight": c = end ? columns - 1 : span ? span.col+span.cols : c + 1; break;
        case "Home": c = 0; if (end) r = 0; break;
        case "End": c = columns - 1; if (end) r = height - 1; break;
        case "PageUp": r -= Math.max(1, Math.floor(grid.clientHeight / rowHeight) - 2); break;
        case "PageDown": r += Math.max(1, Math.floor(grid.clientHeight / rowHeight) - 2); break;
        default: return;
      }
      event.preventDefault();
      select(r, c, event.shiftKey);
    });
    function copySelection(event) {
      if (!height || !columns || doc.activeElement !== grid || !event.clipboardData) return;
      const lines = [];
      const range = row !== anchorRow || col !== anchorCol;
      for (let r = Math.min(row, anchorRow); r <= Math.max(row, anchorRow); r++) {
        const fields = [];
        const sourceRow = worksheetIndex(r, sheet.rowJumps);
        for (let c = Math.min(col, anchorCol); c <= Math.max(col, anchorCol); c++) {
          const text = gridText(sourceRow, worksheetIndex(c, sheet.columnJumps));
          fields.push(range && /["\t\r\n]/.test(text) ? '"' + text.replaceAll('"', '""') + '"' : text);
        }
        lines.push(fields.join("\t"));
      }
      event.clipboardData.setData("text/plain", lines.join("\n"));
      event.preventDefault();
    }
    doc.addEventListener("copy",copySelection);
    display(0);
    hostElement.replaceChildren(toolbar,panel);
    if (sheets.length > 1) hostElement.append(tabs);
    mountedToHost = true;
  }

  function render(payload) {
    const { bytes, name, locale } = payload ?? {};
    if (!(bytes instanceof Uint8Array)) return;
    reset();
    const resolvedLang = locale === "zh-CN" ? "zh-CN" : "en";
    (__RSI_PREVIEW_FRAME__ ? doc.documentElement : hostElement).lang = resolvedLang;
    const strings = labels[resolvedLang];
    const ext = /\.([a-z0-9]+)$/i.exec(name || "")?.[1]?.toLowerCase() || "";
    return showDocument(payload,strings,ext);
  }

  function revealLine(line) { onRevealLine?.(line); }

  if (__RSI_PREVIEW_FRAME__) return { render, reset, revealLine };
  return {
    render,
    get sourceText() { return sourceView?.text; },
    get findSource() { return sourceView?.openFind; },
    get textActions() {
      if (!sourceView?.pre.parentElement.classList.contains("is-plain-text")) return;
      const strings = labels[hostElement.lang];
      return [
        {id:"find-source", icon:"search", label:strings.find, onSelect() { sourceView?.openFind(); }},
        {id:"wrap-source", label:sourceView.pre.classList.contains("is-wrapped") ? strings.unwrap : strings.wrap,
          onSelect() { sourceView?.toggleWrap(); }},
      ];
    },
    restoreScroll({top,left}) {
      sourceView?.pre.parentElement.scrollTo(left,top);
    },
    sourcePosition() {
      if (!sourceView) return;
      const {pre} = sourceView;
      const stage = pre.parentElement;
      return {
        top:stage.scrollTop, left:stage.scrollLeft,
        wrapped:pre.classList.contains("is-wrapped"), focused:pre === doc.activeElement,
      };
    },
    reset,
    revealLine,
    dispose: reset,
  };
}
