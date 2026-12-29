// Precise coverage uses UTF-16 offsets. Only the innermost range tells
// whether an operation on a conditional path ran during this interval.
function executions(functions, offset) {
  let block;
  for (const fn of functions) {
    for (const range of fn.ranges) {
      if (range.startOffset <= offset && offset < range.endOffset &&
          (!block || range.endOffset - range.startOffset < block.endOffset - block.startOffset)) block = range;
    }
  }
  return block?.count ?? 0;
}

export function countExecutions(functions, offsets) {
  if (!offsets) return NaN;
  let count = 0;
  for (const offset of offsets) count += executions(functions, offset);
  return count;
}
