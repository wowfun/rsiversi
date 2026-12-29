type Step = {start:number; length:number; text:string};

function inverse(before:string, start:number, end:number, length:number):Step {
  // A substring can retain the entire old draft in V8. Give a partial removal
  // its own backing string. Typing retains no text.
  const text = start === end ? "" : start === 0 && end === before.length
    ? before : (" " + before.slice(start,end)).slice(1);
  return {start,length,text};
}

/** Undo uses offsets in the authored text. Browser undo still points at the
 * text nodes we replaced with chips and can replay unrelated characters. */
export class DraftHistory {
  private past: Step[] = [];
  private future: Step[] = [];
  private kind = "";
  private at = 0;

  clear() {
    this.past.length = this.future.length = 0;
    this.kind = "";
  }

  input(before:string, after:string, caret:number, kind:string, data:string|null, at:number) {
    if (before === after) return;
    // The unchanged suffix has the same length on both sides of the edit.
    const end = caret + before.length - after.length;
    let start = caret;
    if (data) start = Math.min(end,caret-data.length);
    else if (!kind.startsWith("delete")) {
      // Some paste and replacement events omit the inserted text.
      start = 0;
      while (start < end && start < caret && before[start] === after[start]) start++;
    }
    this.record(before,start,end,caret-start,kind,at);
  }

  record(before:string, start:number, end:number, length:number, kind="", at=0) {
    const last = this.past.at(-1);
    const merge = kind && last && kind === this.kind && at - this.at <= 1000;
    this.kind = kind;
    this.at = at;
    this.future.length = 0;
    if (merge && kind === "insertText" && start === end && start === last.start + last.length) {
      last.length += length;
      return;
    }
    const step = inverse(before,start,end,length);
    if (merge && kind === "deleteContentBackward" && end === last.start) {
      last.start = start;
      last.text = step.text + last.text;
    } else if (merge && kind === "deleteContentForward" && start === last.start) {
      last.text += step.text;
    } else this.past.push(step);
  }

  private apply(current:string, from:Step[], to:Step[]) {
    const step = from.pop();
    if (!step) return;
    const {start,text,length} = step;
    const end = start+length;
    this.kind = "";
    to.push(inverse(current,start,end,text.length));
    return step;
  }

  undo(current:string) { return this.apply(current,this.past,this.future); }
  redo(current:string) { return this.apply(current,this.future,this.past); }
}
