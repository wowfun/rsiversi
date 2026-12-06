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
