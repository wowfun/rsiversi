const labels = {
  en: { sheet: "Worksheet", loading: "Opening spreadsheet…", encoding: "Save the file as UTF-8 or BOM-marked UTF-16 and try again.",
    large: "The workbook exceeds the preview size limit.", invalid: "The file could not be read as a spreadsheet.",
    timeout: "The spreadsheet took too long to open.", empty: "This worksheet has no visible cells." },
  "zh-CN": { sheet: "工作表", loading: "正在打开电子表格…", encoding: "请将文件另存为 UTF-8 或带 BOM 的 UTF-16 后重试。",
    large: "工作簿超过预览大小限制。", invalid: "无法将此文件读取为电子表格。", timeout: "打开电子表格超时。", empty: "此工作表没有可见单元格。" },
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
  let sheet, height, columns, row = 0, col = 0, anchorRow = 0, anchorCol = 0, scheduled = 0;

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
    const endCol = Math.min(columns, Math.ceil((grid.scrollLeft + grid.clientWidth) / columnWidth));
    const startRow = Math.max(1, Math.floor(grid.scrollTop / rowHeight));
    const endRow = Math.min(height, Math.ceil((grid.scrollTop + grid.clientHeight) / rowHeight));
    const visible = document.createDocumentFragment();
    function drawRow(r) {
      const header = r === -1;
      const sourceRow = header ? -1 : worksheetIndex(r, sheet.rowJumps);
      const line = node("div", header ? "row letters" : r === 0 ? "row frozen" : "row");
      line.setAttribute("role", "row");
      line.setAttribute("aria-rowindex", String(sourceRow + 2));
      if (r > 0) line.style.top = (r + 1) * rowHeight + "px";
      const index = node("span", "cell index", header ? "" : sourceRow + 1);
      index.setAttribute("role", header ? "columnheader" : "rowheader");
      line.append(index);
      for (let c = startCol; c < endCol; c++) {
        const sourceCol = worksheetIndex(c, sheet.columnJumps);
        const cell = node("span", "cell", header ? columnName(sourceCol) : gridText(sourceRow, sourceCol));
        cell.setAttribute("role", header ? "columnheader" : "gridcell");
        cell.setAttribute("aria-colindex", String(sourceCol + 2));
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
    if (height) drawRow(0);
    for (let r = startRow; r < endRow; r++) drawRow(r);
    canvas.replaceChildren(visible);
    highlight(row !== anchorRow || col !== anchorCol);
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
    if (!extend) { anchorRow = row; anchorCol = col; }
    describeSelection();
    const left = col * columnWidth, top = (row + 1) * rowHeight;
    if (left < grid.scrollLeft) grid.scrollLeft = left;
    else if (left + columnWidth + gutter > grid.scrollLeft + grid.clientWidth) grid.scrollLeft = left + columnWidth + gutter - grid.clientWidth;
    if (row && top < grid.scrollTop + 2 * rowHeight) grid.scrollTop = top - 2 * rowHeight;
    else if (top + rowHeight > grid.scrollTop + grid.clientHeight) grid.scrollTop = top + rowHeight - grid.clientHeight;
    highlight(extend || hadRange);
  }
  function display(index) {
    sheet = sheets[index];
    height = sheet.height - (sheet.rowJumps?.at(-1)[1] ?? 0);
    columns = sheet.columns - (sheet.columnJumps?.at(-1)[1] ?? 0);
    grid.setAttribute("aria-label", sheet.name);
    grid.setAttribute("aria-rowcount", String(sheet.height + 1));
    grid.setAttribute("aria-colcount", String(sheet.columns + 1));
    canvas.style.height = (height + 1) * rowHeight + "px";
    canvas.style.width = gutter + columns * columnWidth + "px";
    grid.scrollTo(0, 0);
    row = col = anchorRow = anchorCol = 0;
    describeSelection();
    if (scheduled) cancelAnimationFrame(scheduled);
    draw();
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
      case "ArrowDown": r = end ? height - 1 : r + 1; break;
      case "ArrowLeft": c = end ? 0 : c - 1; break;
      case "ArrowRight": c = end ? columns - 1 : c + 1; break;
      case "Home": c = 0; if (end) r = 0; break;
      case "End": c = columns - 1; if (end) r = height - 1; break;
      case "PageUp": r -= Math.max(1, Math.floor(grid.clientHeight / rowHeight) - 2); break;
      case "PageDown": r += Math.max(1, Math.floor(grid.clientHeight / rowHeight) - 2); break;
      default: return;
    }
    event.preventDefault();
    select(r, c, event.shiftKey);
  });
  document.addEventListener("copy", event => {
    // Firefox targets the body when a focused grid has no native text selection.
    if (!height || !columns || document.activeElement !== grid || !event.clipboardData) return;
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
      const objectUrl = URL.createObjectURL(new Blob([bytes], { type: mime }));
      let revoked = false;
      const revoke = () => {
        if (revoked) return;
        revoked = true;
        URL.revokeObjectURL(objectUrl);
        window.removeEventListener("pagehide", revoke);
      };
      img.addEventListener("load", revoke, { once: true });
      img.addEventListener("error", revoke, { once: true });
      window.addEventListener("pagehide", revoke, { once: true });
      img.src = objectUrl;
      document.body.append(img);
    }
  });
}
