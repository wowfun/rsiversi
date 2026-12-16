/** Display only. The Host owns the original path and its filesystem semantics. */
export function pathLeaf(path: string): string {
  return path.slice(Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")) + 1);
}

export function directoryLabel(path: string) {
  const trimmed = path.replace(/[\\/]+$/, "");
  if (!trimmed || /^[A-Za-z]:[\\/]+$/.test(path)) return {name:path, parent:""};
  const name = pathLeaf(trimmed);
  const directory = trimmed.slice(0, trimmed.length - name.length);
  const parent = /^(?:[A-Za-z]:)?[\\/]$/.test(directory) ? directory : directory.replace(/[\\/]+$/, "");
  return {name, parent};
}
