export const MAX_SHEET_CELLS = 250_000;
const maxDisplayChars = 32 * 1024 * 1024;

export function workbookCells() {
  let chars = 0;
  return (sheet, text, expression) => {
    if (expression) sheet.hasFormulas = true;
    const formula = expression ? "=" + expression : "";
    chars += (text?.length ?? 0) + formula.length;
    if (chars > maxDisplayChars) throw new Error("large");
    if (text === undefined) return formula;
    return formula ? {text, formula} : text;
  };
}

// Runs are inclusive worksheet coordinates. Only hidden axes need a mapping.
export function hiddenRuns(ranges) {
  ranges.sort((a, b) => a[0] - b[0]);
  let count = 0;
  for (const range of ranges) {
    const last = ranges[count - 1];
    if (last && range[0] <= last[1] + 1) last[1] = Math.max(last[1], range[1]);
    else ranges[count++] = range;
  }
  ranges.length = count;
  return ranges;
}

export function isHidden(runs, index) {
  let low = 0, high = runs.length;
  while (low < high) {
    const middle = (low + high) >>> 1;
    if (runs[middle][1] < index) low = middle + 1;
    else high = middle;
  }
  return low < runs.length && runs[low][0] <= index;
}

// Each jump maps a position in the visible grid to its worksheet offset.
export function addVisibility(sheet, key, size, runs) {
  let offset = 0;
  for (const [start, end] of runs) {
    if (start >= size) break;
    const position = start - offset;
    offset += Math.min(size - 1, end) - start + 1;
    (sheet[key] ??= []).push([position, offset]);
  }
}

// Number of visible coordinates strictly before a worksheet position.
function visibleBefore(index, jumps) {
  if (!jumps) return index;
  let low = 0, high = jumps.length;
  while (low < high) {
    const middle = (low + high) >>> 1;
    const [at,hidden] = jumps[middle];
    if (at + hidden <= index) low = middle + 1;
    else high = middle;
  }
  return Math.min(index - (low ? jumps[low - 1][1] : 0), jumps[low]?.[0] ?? index);
}

export function applyLayout(sheet, widths, merges) {
  const {height,columns,rowJumps,columnJumps} = sheet;
  const rowsBefore = r => visibleBefore(r,rowJumps);
  const colsBefore = c => visibleBefore(c,columnJumps);
  for (const [start,end,width] of widths) {
    if (start >= columns) continue;
    const from = colsBefore(start), to = colsBefore(Math.min(end+1,columns));
    if (from < to) {
      const sizes = sheet.widths ??= new Uint16Array(colsBefore(columns));
      sizes.fill(width,from,to);
    }
  }
  let area = 0;
  for (const {s,e} of merges) {
    if (!(s.r >= 0 && s.c >= 0 && s.r <= e.r && s.c <= e.c && e.r < height && e.c < columns)) throw Error("invalid");
    const row = rowsBefore(s.r), col = colsBefore(s.c);
    if (rowsBefore(s.r+1) === row || colsBefore(s.c+1) === col) continue;
    const rows = rowsBefore(e.r+1) - row, cols = colsBefore(e.c+1) - col;
    if (rows * cols < 2) continue;
    area += rows * cols;
    if (area > height * columns) throw Error("invalid");
    (sheet.merges ??= []).push({row,col,rows,cols});
  }
}
