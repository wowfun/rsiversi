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

/** Start of the shortest whole-component suffix distinguishing two slash-separated paths with the same filename. */
export function distinctPathStart(path: string, peer: string, filename: number) {
  let i = filename, j = peer.length - (path.length - filename);
  while (i > 0 && j > 0 && path.charCodeAt(i - 1) === peer.charCodeAt(j - 1)) { i--; j--; }
  // If the entire peer is a suffix, include the preceding directory too.
  if (j === 0 && path[i - 1] === "/") i--;
  return path.lastIndexOf("/", i - 1) + 1;
}

/** Keep just enough parent directories to tell file options apart. */
export function fileOptionStart(path: string, options: Iterable<string | {path:string}>) {
  const filename = path.lastIndexOf("/") + 1;
  if (!filename) return 0;
  const leaf = path.slice(filename);
  const suffix = "/" + leaf;
  let start = filename;
  for (const option of options) {
    const peer = typeof option === "string" ? option : option.path;
    if (peer === path || (peer !== leaf && !peer.endsWith(suffix))) continue;
    start = Math.min(start, distinctPathStart(path, peer, filename));
    if (!start) break;
  }
  return start;
}
