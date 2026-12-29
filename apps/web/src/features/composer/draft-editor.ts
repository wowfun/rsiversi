import {t} from "../../kernel/i18n.ts";
import type {SlotAuthorityHandle, SlotOutletController, SlotRegistry} from "../../kernel/slots.ts";
import {icon} from "../../primitives/icon.ts";
import {DraftHistory} from "./draft-history.ts";
import {inlineMentions,mentionDeletion} from "./mentions.ts";

type Point = { node: Node; offset: number };
type Span = { node: Node; start: number; end: number; index: number };
type MentionText = {node:Text; start:number};

function hasMarker(value:string) {
  return value.includes("@") || value.includes("$");
}

/** Positions in the draft count its original UTF-16 text, never a chip's buttons or decoration. */
function project(root: HTMLElement, selection?: Selection | null, collect?: {spans?:Span[]; mentions?:MentionText[]}) {
  let text = "";
  const anchorNode = selection?.anchorNode;
  const focusNode = selection?.focusNode;
  let anchor: number | undefined;
  let focus: number | undefined;
  function point(node:Node, offset:number) {
    if (node === anchorNode && offset === selection!.anchorOffset) anchor = text.length;
    if (node === focusNode && offset === selection!.focusOffset) focus = text.length;
  }
  function visit(parent: Node) {
    let index = 0;
    let previousBlock = false;
    for (let node = parent.firstChild; node; node = node.nextSibling, index++) {
      point(parent,index);
      const el = node.nodeType === 1 ? node as HTMLElement : null;
      if (el?.hasAttribute("data-composer-prefix")) continue;
      const block = el?.tagName === "DIV" || el?.tagName === "P";
      if (previousBlock || (block && index && text.length)) text += "\n";
      previousBlock = block;
      const raw = el?.dataset.mention;
      if (el && raw === undefined && el.tagName !== "BR") {
        visit(el);
        continue;
      }
      const start = text.length;
      if (!el) {
        if (node === anchorNode) anchor = start + selection!.anchorOffset;
        if (node === focusNode) focus = start + selection!.focusOffset;
        const value = node.nodeValue ?? "";
        text += value;
        if (collect?.mentions && node.nodeType === 3 && hasMarker(value)) collect.mentions.push({node:node as Text,start});
      } else if (raw !== undefined) text += raw;
      else {
        // A final BR is the empty-line caret stop, even with empty text after it.
        let next = node.nextSibling;
        while (next?.nodeType === 3 && !next.nodeValue) next = next.nextSibling;
        if (next) text += "\n";
      }
      // Empty text left by splitting a chip must not shadow the next line's caret stop.
      if (el || start !== text.length) collect?.spans?.push({node,start,end:text.length,index});
    }
    point(parent,index);
  }
  visit(root);
  return {text, start:Math.min(anchor ?? text.length,focus ?? text.length),
    end:Math.max(anchor ?? text.length,focus ?? text.length)};
}

function locate(root: HTMLElement, spans:Span[], offset:number, editing=false):Point {
  for (let i=0;i<spans.length;i++) {
    const span = spans[i]!;
    if (offset > span.end || (offset === span.end && spans[i+1]?.start === offset)) continue;
    const {node,index,start} = span;
    if (node.nodeType === 3) return {node, offset: Math.max(0,offset-start)};
    if (editing && start < offset && offset < span.end) {
      // Undo can reach into a mention that became a chip after typing a suffix.
      const pill = node as HTMLElement;
      span.node = root.ownerDocument.createTextNode(pill.dataset.mention!);
      pill.replaceWith(span.node);
      return {node:span.node,offset:offset-start};
    }
    return {node:node.parentNode!, offset:index + Number(offset > start)};
  }
  return {node:root,offset:root.childNodes.length};
}

export type DraftEdit = {text:string; caret?:{start:number;end:number}};

export type DraftInput = HTMLDivElement & {
  value:string;
  resize(size:ResizeObserverSize):void;
  selection():{start:number;end:number};
  setSelectionRange(start:number,end:number):void;
  setRangeText(text:string,start:number,end:number):void;
  readEdit(complete?:boolean):DraftEdit;
  readInput(before:string,event:InputEvent|CompositionEvent):DraftEdit;
  replay(current:string,redo:boolean,nativeChange:boolean):DraftEdit|undefined;
  syncReferenceIcons():void;
  setPrefix(...items:HTMLElement[]):void;
  dispose():void;
};

type ReferenceKind = "file" | "directory" | "skill" | "session";

export function referenceIcon(doc:Document, source:ReferenceKind) {
  const face = doc.createElement("span");
  face.setAttribute("aria-hidden","true");
  face.dataset.referenceIcon = source;
  face.append(nativeIcon(doc,source));
  return face;
}

function nativeIcon(doc:Document, source:ReferenceKind) {
  return icon(doc,source === "directory" ? "folder" : source === "session" ? "fork" : source === "skill" ? "role-sparkle" : "file");
}

export function createDraftInput(doc: Document, slots:SlotRegistry, icons?:SlotAuthorityHandle): DraftInput {
  const input = doc.createElement("div") as DraftInput;
  input.className = "rsi-composer-input";
  input.dataset.composerInput = "";
  input.contentEditable = "plaintext-only";
  input.spellcheck = false;
  input.setAttribute("role","textbox");
  input.setAttribute("aria-multiline","true");
  const prefix = doc.createElement("span");
  prefix.dataset.composerPrefix = "";
  prefix.contentEditable = "false";
  const mounts = new Map<HTMLElement,SlotOutletController>();
  const history = new DraftHistory();
  let composing = false;
  let compositionRange: {start:number;end:number} | undefined;

  input.selection = () => {
    const {start,end} = project(input,doc.getSelection());
    return {start,end};
  };
  function select(start:number, end:number) {
    const spans:Span[] = [];
    project(input,null,{spans});
    const a = locate(input,spans,start);
    const b = end === start ? a : locate(input,spans,end);
    setSelection(a,b,end === spans.at(-1)?.end);
  }
  function setSelection(a:Point, b:Point, atEnd:boolean) {
    const selection = doc.getSelection();
    if (!selection) return;
    selection.setBaseAndExtent(a.node,a.offset,b.node,b.offset);
    // Replacing a run with chips can move the caret after the browser scrolled it.
    revealSelection(selection,atEnd);
  }

  let lastSize:ResizeObserverSize | undefined;
  input.resize = size => {
    const before = lastSize;
    lastSize = size;
    if (!before) return;
    const rewrap = size.inlineSize !== before.inlineSize;
    if ((!rewrap && size.blockSize >= before.blockSize) || doc.activeElement !== input) return;
    const selection = doc.getSelection();
    if (selection?.isCollapsed && input.contains(selection.anchorNode)) {
      revealSelection(selection,false,rewrap ? undefined : before.blockSize);
    }
  };

  function revealSelection(selection:Selection, atEnd:boolean, previousHeight?:number) {
    if (input.scrollHeight <= input.clientHeight) return;
    if (atEnd) {
      input.scrollTop = input.scrollHeight;
      return;
    }
    let rect = selection.getRangeAt(0).getBoundingClientRect();
    // On an empty line Chromium exposes the line's box on the anchor alone.
    if (!rect.height && selection.anchorNode instanceof Element) rect = selection.anchorNode.getBoundingClientRect();
    const bounds = input.getBoundingClientRect();
    // Without rewrapping, an already hidden caret means the user scrolled away.
    if (previousHeight !== undefined && (rect.top < bounds.top || rect.top >= bounds.top + previousHeight)) return;
    if (rect.bottom > bounds.bottom) input.scrollTop += rect.bottom - bounds.bottom;
    else if (rect.height && rect.top < bounds.top) input.scrollTop -= bounds.top - rect.top;
  }

  function releaseIcons() {
    if (!mounts.size) return;
    for (const [face,slot] of mounts) if (!input.contains(face)) {
      slot.dispose();
      mounts.delete(face);
    }
  }

  input.syncReferenceIcons = () => {
    releaseIcons();
    if (!icons) return;
    const entries = slots.contributionsFor(icons.name);
    if (!entries.length && !mounts.size) return;
    for (const face of input.querySelectorAll<HTMLElement>("[data-reference-icon]")) {
      const source = face.dataset.referenceIcon as ReferenceKind;
      const current = mounts.get(face);
      if (entries.some(item=>item.key === source)) {
        if (!current) {
          const label = face.nextElementSibling!.textContent;
          mounts.set(face,icons.mountOutlet(face,{entryKey:source,props:{source,label},
            mountFallback(host) { host.append(nativeIcon(doc,source)); return undefined; }}));
        }
      } else if (current) {
        current.dispose();
        mounts.delete(face);
        face.hidden = false;
        face.append(nativeIcon(doc,source));
      }
    }
  };
  const unsubscribe = icons && slots.subscribe(icons.name,input.syncReferenceIcons);

  function setText(value:string, caret=value.length) {
    const node = doc.createTextNode(value);
    input.replaceChildren(prefix,node);
    if (value.endsWith("\n")) input.append(doc.createElement("br"));
    releaseIcons();
    if (doc.activeElement === input) {
      const point = {node,offset:caret};
      setSelection(point,point,caret === value.length);
    }
  }
  function plainText() {
    const first = input.firstChild === prefix ? prefix.nextSibling : input.firstChild;
    if (!first) return "";
    if (first.nodeType === 3 && !first.nextSibling) return first.nodeValue!;
  }
  Object.defineProperty(input,"value",{
    get:() => plainText() ?? project(input).text,
    set(value:string) { history.clear(); compositionRange = undefined; setText(value); },
  });
  input.setSelectionRange = select;
  input.setPrefix = (...items) => {
    prefix.replaceChildren(...items);
    input.prepend(prefix);
  };
  function lineAt({node}:Point) {
    return node.nodeType === 3 ? node.parentElement! : node as HTMLElement;
  }
  function replaceRange(before:string, text:string, start:number, end:number, spans:Span[]) {
    if (!start && end === before.length) return setText(text);
    const a = locate(input,spans,start,true);
    const b = end === start ? a : locate(input,spans,end,true);
    // A DOM range cannot remove the implicit newline between two paragraphs.
    if (a !== b && lineAt(a) !== lineAt(b)) {
      return setText(before.slice(0,start)+text+before.slice(end),start+text.length);
    }
    // A trailing LF alone paints no caret stop. Otherwise the next keystroke
    // lands before that LF, even with a selection at the end of the draft.
    if (end === before.length && (text ? text.endsWith("\n") : before[start-1] === "\n")) {
      const line = lineAt(b);
      if (line.lastElementChild?.tagName !== "BR") line.append(doc.createElement("br"));
    }
    if (text && a.node === b.node && a.node.nodeType === 3) {
      (a.node as Text).replaceData(a.offset,b.offset-a.offset,text);
      a.offset += text.length;
      return setSelection(a,a,end === before.length);
    }
    const range = doc.createRange();
    range.setStart(a.node,a.offset);
    range.setEnd(b.node,b.offset);
    range.deleteContents();
    if (text) range.insertNode(doc.createTextNode(text));
    let caret = {node:range.endContainer,offset:range.endOffset};
    if (!text) {
      // Chromium puts the first line directly in the editor and later lines in DIVs.
      // An emptied line still needs the browser's empty paragraph and caret stop.
      let line = lineAt(caret);
      if (line === input && !start) {
        const next = spans.find(span=>span.end > end);
        if (next && next.start > end) {
          line = doc.createElement("div");
          next.node.parentElement!.before(line);
        }
      }
      if (line !== input && !line.textContent) {
        line.replaceChildren(doc.createElement("br"));
        caret = {node:line,offset:0};
      }
    }
    setSelection(caret,caret,end === before.length);
  }
  input.setRangeText = (text, start, end) => {
    const spans:Span[] = [];
    const before = project(input,null,{spans});
    history.record(before.text,start,end,text.length);
    replaceRange(before.text,text,start,end,spans);
  };
  function editRange(before:string, text:string, start:number, end:number, spans:Span[]) {
    history.record(before,start,end,text.length);
    replaceRange(before,text,start,end,spans);
    input.dispatchEvent(new Event("input",{bubbles:true}));
  }

  function chip(raw:string, label:string) {
    const kind = label.startsWith("$") ? "skill" : label.endsWith("/") ? "dir" : "file";
    const pill = doc.createElement("span");
    pill.contentEditable = "false";
    pill.dataset.mention = raw;
    pill.className = "rsi-token-pill rsi-token-" + kind;
    const name = doc.createElement("span");
    name.textContent = label;
    name.title = label;
    const face = referenceIcon(doc,kind === "dir" ? "directory" : kind);
    if (kind === "skill") pill.dataset.skillPill = label.slice(1);
    else pill.dataset.referencePill = kind;
    const remove = doc.createElement("button");
    remove.type = "button";
    remove.className = "rsi-token-remove";
    remove.setAttribute("aria-label", t("composer.removeToken",{label}));
    remove.append(icon(doc,"close"));
    remove.onclick = () => {
      const spans:Span[] = [];
      const {text} = project(input,null,{spans});
      const hit = spans.find(span=>span.node === pill);
      if (!hit) return;
      const {start,end} = mentionDeletion(text,hit);
      input.focus();
      editRange(text,"",start,end,spans);
    };
    pill.append(face,name,remove);
    return pill;
  }

  input.readEdit = (complete=false) => {
    if (composing) return {text:input.value};
    if (input.firstChild !== prefix) input.prepend(prefix);
    releaseIcons();
    const plain = plainText();
    if (plain !== undefined && !hasMarker(plain)) return {text:plain};
    const mentions:MentionText[] = [];
    const {text,start,end} = project(input,doc.getSelection(),{mentions});
    let changed = false;
    for (const span of mentions) {
      let node = span.node;
      let consumed = 0;
      for (const token of inlineMentions(node.data)) {
        if (!complete && start > span.start + token.start && start <= span.start + token.end) continue;
        const raw = node.splitText(token.start - consumed);
        node = raw.splitText(token.end - token.start);
        consumed = token.end;
        raw.replaceWith(chip(raw.data,token.label));
        changed = true;
      }
    }
    if (changed) {
      input.syncReferenceIcons();
      if (doc.activeElement === input) select(start,end);
    }
    return {text,caret:{start,end}};
  };
  input.readInput = (before,event) => {
    const edit = input.readEdit();
    const kind = event.type === "compositionend" ? event.type : (event as InputEvent).inputType;
    if (kind) {
      edit.caret ??= input.selection();
      if (kind === "compositionend" && compositionRange) {
        const {start,end} = compositionRange;
        compositionRange = undefined;
        // Firefox can commit before a newline when replacing the last line.
        if (event.data && edit.caret.start !== start + event.data.length) {
          history.record(before,start,end,event.data.length);
          setText(before.slice(0,start)+event.data+before.slice(end),start+event.data.length);
          return input.readEdit();
        }
      }
      history.input(before,edit.text,edit.caret.start,kind,event.data,event.timeStamp);
    }
    return edit;
  };
  input.replay = (current,redo,nativeChange) => {
    const step = redo ? history.redo(current) : history.undo(current);
    if (!step) {
      if (!nativeChange) return;
      setText(current);
    } else {
      const {start,text,length} = step;
      const end = start + length;
      // A native history command can report only an input event after rewriting the DOM.
      if (nativeChange) {
        setText(current.slice(0,start)+text+current.slice(end),start+text.length);
      } else {
        const spans:Span[] = [];
        project(input,null,{spans});
        replaceRange(current,text,start,end,spans);
      }
    }
    return input.readEdit(true);
  };
  input.addEventListener("beforeinput", event => {
    if (composing || event.isComposing || !event.cancelable) return;
    if (event.inputType === "insertLineBreak") {
      event.preventDefault();
      doc.execCommand("insertText", false, "\n");
      return;
    }
    const backward = event.inputType === "deleteContentBackward";
    const deleting = backward || event.inputType === "deleteContentForward";
    if (!deleting && event.inputType !== "insertFromPaste" && event.inputType !== "insertText") return;
    const selection = doc.getSelection()!;
    if (!deleting && selection.isCollapsed) return;
    const text = event.data ?? event.dataTransfer?.getData("text/plain");
    if (!deleting && !text) return;
    if (selection.isCollapsed && selection.focusNode?.nodeType === 3 &&
      selection.focusOffset !== (backward ? 0 : (selection.focusNode as Text).length)) return;

    // At a non-editable chip the browser can delete a neighboring paragraph
    // or insert a leading BR. Edit that exact occurrence in draft coordinates.
    const spans:Span[] = [];
    const edit = project(input,selection,{spans});
    let {start,end} = edit;
    if (start === end) {
      if (!deleting) return;
      const hit = spans.find(span=>(backward ? span.end : span.start) === start &&
        span.node.nodeType === 1 && (span.node as HTMLElement).hasAttribute("data-mention"));
      if (!hit) return;
      start = hit.start;
      end = hit.end;
    }
    event.preventDefault();
    editRange(edit.text,text ?? "",start,end,spans);
  });
  input.addEventListener("compositionstart", () => {
    composing = true;
    compositionRange = doc.getSelection()?.isCollapsed ? undefined : input.selection();
  });
  input.addEventListener("compositionend", () => { composing=false; });
  input.addEventListener("copy",copy);
  input.addEventListener("cut",copy);
  function copy(event: ClipboardEvent) {
    if (!event.clipboardData) return;
    const spans = event.type === "cut" ? [] as Span[] : undefined;
    const {text,start,end} = project(input,doc.getSelection(),{spans});
    if (start === end) return;
    const selected = text.slice(start,end);
    event.clipboardData.setData("text/plain",selected);
    event.preventDefault();
    if (spans) editRange(text,"",start,end,spans);
  }
  input.dispose = () => {
    history.clear();
    unsubscribe?.();
    for (const slot of mounts.values()) slot.dispose();
    mounts.clear();
  };
  return input;
}
