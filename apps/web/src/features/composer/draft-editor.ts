import {t} from "../../kernel/i18n.ts";
import type {SlotAuthorityHandle, SlotOutletController, SlotRegistry} from "../../kernel/slots.ts";
import {icon} from "../../primitives/icon.ts";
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
      // A final BR is the browser's empty-line caret stop.
      else if (node.nextSibling) text += "\n";
      collect?.spans?.push({node,start,end:text.length,index});
    }
    point(parent,index);
  }
  visit(root);
  return {text, start:Math.min(anchor ?? text.length,focus ?? text.length),
    end:Math.max(anchor ?? text.length,focus ?? text.length)};
}

function locate(root: HTMLElement, spans:Span[], offset:number):Point {
  for (const span of spans) {
    if (offset > span.end) continue;
    const {node,index,start} = span;
    if (node.nodeType === 3) return {node, offset: Math.max(0,offset-start)};
    return {node:node.parentNode!, offset:index + Number(offset > start)};
  }
  return {node:root,offset:root.childNodes.length};
}

export type DraftEdit = {text:string; caret?:{start:number;end:number}};

export type DraftInput = HTMLDivElement & {
  value:string;
  selection():{start:number;end:number};
  setSelectionRange(start:number,end:number):void;
  select():void;
  setRangeText(text:string,start:number,end:number):void;
  readEdit(complete?:boolean):DraftEdit;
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
  let composing = false;

  input.selection = () => {
    const {start,end} = project(input,doc.getSelection());
    return {start,end};
  };
  function select(start:number, end:number) {
    const spans:Span[] = [];
    project(input,null,{spans});
    const a = locate(input,spans,start);
    const b = end === start ? a : locate(input,spans,end);
    const selection = doc.getSelection();
    if (!selection) return;
    selection.setBaseAndExtent(a.node,a.offset,b.node,b.offset);
    // Replacing a run with chips can move the caret after the browser scrolled it.
    if (input.scrollHeight <= input.clientHeight) return;
    if (end === spans.at(-1)?.end) {
      input.scrollTop = input.scrollHeight;
      return;
    }
    const rect = selection.getRangeAt(0).getBoundingClientRect();
    const bounds = input.getBoundingClientRect();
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

  function setText(value:string) {
    input.replaceChildren();
    if (prefix.childElementCount) input.append(prefix);
    if (value) input.append(value);
    releaseIcons();
    if (doc.activeElement === input) select(value.length,value.length);
  }
  function plainText() {
    const first = input.firstChild === prefix ? prefix.nextSibling : input.firstChild;
    if (!first) return "";
    if (first.nodeType === 3 && !first.nextSibling) return first.nodeValue!;
  }
  Object.defineProperty(input,"value",{get:() => plainText() ?? project(input).text, set:setText});
  input.setSelectionRange = select;
  input.select = () => select(0,input.value.length);
  input.setPrefix = (...items) => {
    prefix.replaceChildren(...items);
    input.prepend(prefix);
  };
  input.setRangeText = (text, start, end) => {
    const current = input.value;
    setText(current.slice(0,start) + text + current.slice(end));
    const caret = start + text.length;
    select(caret,caret);
  };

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
      input.setRangeText("",start,end);
      input.dispatchEvent(new InputEvent("input",{bubbles:true,inputType:"deleteContentBackward"}));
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
  input.addEventListener("beforeinput", event => {
    if (event.inputType === "insertLineBreak" && !composing) {
      event.preventDefault();
      doc.execCommand("insertText", false, "\n");
      return;
    }
    if (event.inputType !== "historyUndo" && event.inputType !== "historyRedo") return;
    const pills = input.querySelectorAll<HTMLElement>("[data-mention]");
    if (!pills.length) return;
    for (const pill of pills) pill.replaceWith(pill.dataset.mention!);
    input.normalize();
  });
  input.addEventListener("compositionstart", () => { composing=true; });
  input.addEventListener("compositionend", () => { composing=false; });
  input.addEventListener("copy",copy);
  input.addEventListener("cut",copy);
  function copy(event: ClipboardEvent) {
    if (!event.clipboardData) return;
    const {text,start,end} = project(input,doc.getSelection());
    if (start === end) return;
    event.clipboardData.setData("text/plain",text.slice(start,end));
    event.preventDefault();
    if (event.type === "cut") doc.execCommand("delete");
  }
  input.dispose = () => {
    unsubscribe?.();
    for (const slot of mounts.values()) slot.dispose();
    mounts.clear();
  };
  return input;
}
