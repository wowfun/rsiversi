const pathPunctuation = /[.,;:!?，。；：！？]/u;

function isUnquotedPath(path: string): boolean {
  return path.includes(".") || path.includes("/");
}

/** A native path in the active cwd can use the same spelling as a tree selection. */
export function mentionPath(path:string, cwd?:string):string {
  if (!cwd) return path;
  if (cwd.includes("\\") || /^[A-Za-z]:/.test(cwd)) {
    path = path.replaceAll("\\","/");
    cwd = cwd.replaceAll("\\","/");
  }
  const base = cwd.endsWith("/") ? cwd.slice(0,-1) : cwd;
  if (path === base) return ".";
  return path.startsWith(base+"/") ? path.slice(base.length+1) : path;
}

export function formatMention(path: string, quoted = false): string | undefined {
  if (/[\u0000-\u001f\u007f-\u009f"]/u.test(path)) return;
  if (quoted || !isUnquotedPath(path) || /[\s)\]}]/u.test(path) || pathPunctuation.test(path.at(-1)!)) {
    return '@"' + path + '"';
  }
  return "@" + path;
}

function* mentions(text:string, sent:boolean) {
  const pattern = /(?:^|[\s([{])(@(?:"([^"\r\n]*)"(#L\d+(?:-L?\d+)?)?|[^\s")\]}]+)|\$[a-zA-Z0-9][\w-]{0,63}(?=$|[\s.,;:!?)\]}，。；：！？]))/gu;
  for (const match of text.matchAll(pattern)) {
    const literal = match[1]!;
    const quoted = match[2];
    const start = match.index + match[0].length - literal.length;
    if (quoted !== undefined) {
      if (quoted) yield {label:"@" + quoted + (match[3] ?? ""), start, end:start + literal.length};
    } else if (literal.startsWith("@")) {
      let end = literal.length;
      while (pathPunctuation.test(literal[end - 1]!)) end--;
      const label = literal.slice(0,end);
      if (end > 1 && label !== "@@" && (sent || isUnquotedPath(label))) yield {label,start,end:start + end};
    } else if (!sent) yield {label:literal,start,end:start + literal.length};
  }
}

/** Atomic editor nodes use occurrence offsets, including repeated spellings. */
export function* inlineMentions(text:string) {
  if (text.includes("@") || text.includes("$")) yield* mentions(text,false);
}

/** Every original occurrence, including bare names awaiting a Host presence check. */
export function* pathMentions(text:string) {
  if (text.includes("@")) yield* mentions(text,true);
}

/** Consume one separator without eating indentation or punctuation. */
export function mentionDeletion(text:string, token:{start:number;end:number}) {
  let {start,end} = token;
  if (text[end] === " ") end++;
  else if (text[start - 1] === " " && start > 1 && !/\s/.test(text[start - 2]!)) start--;
  return {start,end};
}
