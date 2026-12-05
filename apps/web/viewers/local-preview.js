const labels = {
  en: { sheet: "Worksheet", loading: "Opening spreadsheet…", encoding: "Save the file as UTF-8 or BOM-marked UTF-16 and try again.",
    large: "The workbook exceeds the preview size limit.", invalid: "The file could not be read as a spreadsheet.",
    timeout: "The spreadsheet took too long to open." },
  "zh-CN": { sheet: "工作表", loading: "正在打开电子表格…", encoding: "请将文件另存为 UTF-8 或带 BOM 的 UTF-16 后重试。",
    large: "工作簿超过预览大小限制。", invalid: "无法将此文件读取为电子表格。", timeout: "打开电子表格超时。" },
};

function node(tag, className, text) {
  const element = document.createElement(tag);
  if (className) element.className = className;
  if (text !== undefined) element.textContent = text;
  return element;
}

function columnName(index) {
  let name = "";
  for (let n = index + 1; n; n = Math.floor((n - 1) / 26)) {
    name = String.fromCharCode(65 + (n - 1) % 26) + name;
  }
  return name;
}

function mountSheet(sheets, strings) {
  document.body.className = "sheet";
  const toolbar = node("div", "sheet-toolbar");
  const address = node("b"), value = node("output");
  const grid = node("div", "grid"), canvas = node("div", "canvas");
  grid.tabIndex = 0;
  grid.setAttribute("role", "grid");
  grid.setAttribute("aria-readonly", "true");
  grid.setAttribute("aria-multiselectable", "true");
  grid.append(canvas);
  toolbar.append(address, value);
  document.body.replaceChildren(toolbar, grid);
  const rowHeight = 28, columnWidth = 112, gutter = 52;
  let sheet, row = 0, col = 0, anchorRow = 0, anchorCol = 0, scheduled = 0;

  function gridText(r, c) {
    const cell = sheet.rows[r]?.[c];
    return cell?.text ?? cell ?? "";
  }

  function highlight(range) {
    const previous = canvas.querySelector(".cell[id]");
    previous?.removeAttribute("id");
    const active = canvas.querySelector(`[data-row="${row}"][data-col="${col}"]`);
    if (active) {
      active.id = address.textContent;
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
    const startCol = Math.max(0, Math.floor(grid.scrollLeft / columnWidth));
    const endCol = Math.min(sheet.columns, Math.ceil((grid.scrollLeft + grid.clientWidth) / columnWidth));
    const startRow = Math.max(1, Math.floor(grid.scrollTop / rowHeight));
    const endRow = Math.min(sheet.height, Math.ceil((grid.scrollTop + grid.clientHeight) / rowHeight));
    const visible = document.createDocumentFragment();
    function drawRow(r) {
      const header = r === -1;
      const line = node("div", header ? "row letters" : r === 0 ? "row frozen" : "row");
      line.setAttribute("role", "row");
      line.setAttribute("aria-rowindex", String(r + 2));
      if (r > 0) line.style.top = (r + 1) * rowHeight + "px";
      const index = node("span", "cell index", header ? "" : r + 1);
      index.setAttribute("role", header ? "columnheader" : "rowheader");
      line.append(index);
      for (let c = startCol; c < endCol; c++) {
        const cell = node("span", "cell", header ? columnName(c) : gridText(r, c));
        cell.setAttribute("role", header ? "columnheader" : "gridcell");
        cell.setAttribute("aria-colindex", String(c + 2));
        cell.style.left = gutter + c * columnWidth + "px";
        if (!header) {
          cell.dataset.row = r;
          cell.dataset.col = c;
        }
        line.append(cell);
      }
      visible.append(line);
    }
    drawRow(-1);
    drawRow(0);
    for (let r = startRow; r < endRow; r++) drawRow(r);
    canvas.replaceChildren(visible);
    highlight(row !== anchorRow || col !== anchorCol);
  }

  function redraw() {
    if (!scheduled) scheduled = requestAnimationFrame(draw);
  }
  function select(r, c, extend) {
    const hadRange = row !== anchorRow || col !== anchorCol;
    row = Math.min(sheet.height - 1, Math.max(0, r));
    col = Math.min(sheet.columns - 1, Math.max(0, c));
    if (!extend) { anchorRow = row; anchorCol = col; }
    address.textContent = columnName(col) + (row + 1);
    const cell = sheet.rows[row]?.[col];
    value.textContent = cell?.formula ?? cell ?? "";
    const left = col * columnWidth, top = (row + 1) * rowHeight;
    if (left < grid.scrollLeft) grid.scrollLeft = left;
    else if (left + columnWidth + gutter > grid.scrollLeft + grid.clientWidth) grid.scrollLeft = left + columnWidth + gutter - grid.clientWidth;
    if (row && top < grid.scrollTop + 2 * rowHeight) grid.scrollTop = top - 2 * rowHeight;
    else if (top + rowHeight > grid.scrollTop + grid.clientHeight) grid.scrollTop = top + rowHeight - grid.clientHeight;
    if (!scheduled) highlight(extend || hadRange);
  }
  function display(index) {
    sheet = sheets[index];
    grid.setAttribute("aria-label", sheet.name);
    grid.setAttribute("aria-rowcount", String(sheet.height + 1));
    grid.setAttribute("aria-colcount", String(sheet.columns + 1));
    canvas.style.height = (sheet.height + 1) * rowHeight + "px";
    canvas.style.width = gutter + sheet.columns * columnWidth + "px";
    grid.scrollTo(0, 0);
    redraw();
    select(0, 0, false);
  }
  if (sheets.length > 1) {
    const tabs = node("select");
    tabs.setAttribute("aria-label", strings.sheet);
    for (const entry of sheets) tabs.append(node("option", "", entry.name));
    tabs.addEventListener("change", () => display(tabs.selectedIndex));
    toolbar.prepend(tabs);
  }
  grid.addEventListener("scroll", redraw, { passive: true });
  new ResizeObserver(redraw).observe(grid);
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
    switch (event.key) {
      case "ArrowUp": r = end ? 0 : r - 1; break;
      case "ArrowDown": r = end ? sheet.height - 1 : r + 1; break;
      case "ArrowLeft": c = end ? 0 : c - 1; break;
      case "ArrowRight": c = end ? sheet.columns - 1 : c + 1; break;
      case "Home": c = 0; if (end) r = 0; break;
      case "End": c = sheet.columns - 1; if (end) r = sheet.height - 1; break;
      case "PageUp": r -= Math.max(1, Math.floor(grid.clientHeight / rowHeight) - 2); break;
      case "PageDown": r += Math.max(1, Math.floor(grid.clientHeight / rowHeight) - 2); break;
      default: return;
    }
    event.preventDefault();
    select(r, c, event.shiftKey);
  });
  document.addEventListener("copy", event => {
    // Firefox targets the body when a focused grid has no native text selection.
    if (document.activeElement !== grid || !event.clipboardData) return;
    const lines = [];
    const range = row !== anchorRow || col !== anchorCol;
    for (let r = Math.min(row, anchorRow); r <= Math.max(row, anchorRow); r++) {
      const fields = [];
      for (let c = Math.min(col, anchorCol); c <= Math.max(col, anchorCol); c++) {
        const text = gridText(r, c);
        fields.push(range && /["\t\r\n]/.test(text) ? '"' + text.replaceAll('"', '""') + '"' : text);
      }
      lines.push(fields.join("\t"));
    }
    event.clipboardData.setData("text/plain", lines.join("\n"));
    event.preventDefault();
  });
  display(0);
}

function openSheet({ bytes, parser, sheet }, strings) {
  const notice = node("p", "notice", strings.loading);
  notice.setAttribute("role", "status");
  document.body.append(notice);
  const url = URL.createObjectURL(parser);
  let worker, timer;
  function close() {
    clearTimeout(timer);
    worker?.terminate();
    URL.revokeObjectURL(url);
    window.removeEventListener("pagehide", close);
  }
  function fail(reason) { close(); notice.textContent = strings[reason] ?? strings.invalid; }
  try {
    worker = new Worker(url, { name: "spreadsheet" });
    worker.onmessage = ({ data }) => {
      if (data.error) { fail(data.error); return; }
      close();
      mountSheet(data.sheets, strings);
    };
    worker.onerror = worker.onmessageerror = () => fail("invalid");
    timer = setTimeout(() => fail("timeout"), 15_000);
    window.addEventListener("pagehide", close, { once: true });
    worker.postMessage({ bytes, format: sheet }, [bytes.buffer]);
  } catch { fail("invalid"); }
}

if (window !== window.top) {
  window.addEventListener("message", function receive(event) {
    if (event.source !== parent || !(event.data?.bytes instanceof Uint8Array)) return;
    window.removeEventListener("message", receive);
    const { mime, bytes, theme, name, locale, parser } = event.data;
    document.documentElement.style.colorScheme = theme === "dark" ? "dark" : "light";
    document.documentElement.lang = locale === "zh-CN" ? locale : "en";
    if (mime === "application/octet-stream" && parser instanceof Blob) {
      openSheet(event.data, labels[document.documentElement.lang]);
    } else if (mime === "text/plain") {
      document.body.append(node("pre", "", new TextDecoder().decode(bytes)));
    } else if (typeof mime === "string" && mime.startsWith("image/")) {
      const img = node("img");
      img.alt = name;
      img.src = URL.createObjectURL(new Blob([bytes], { type: mime }));
      document.body.append(img);
    }
  });
}
