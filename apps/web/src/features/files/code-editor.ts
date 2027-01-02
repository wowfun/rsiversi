import { stateDot } from "../../primitives/state-dot.ts";
import { t } from "../../kernel/i18n.ts";
import { createCodeHighlights, languageFromPath } from "../../primitives/syntax-highlight.ts";
import type {DocumentBuffer, DocumentBufferRegistry} from "../../models/document-editor.ts";

function choice(doc:Document, file:string, conflict:boolean) {
  return new Promise<string>(resolve => {
    const dialog = doc.createElement("dialog");
    dialog.className = "rsi-modal-form";
    dialog.dataset.fileDialog = conflict ? "conflict" : "unsaved";
    const title = doc.createElement("h2");
    title.textContent = t(conflict ? "edit.conflict" : "edit.unsaved");
    dialog.setAttribute("aria-label",title.textContent);
    const body = doc.createElement("p");
    body.textContent = t(conflict ? "edit.overwrite" : "edit.leaving",{file});
    const actions = doc.createElement("div");
    for (const id of conflict ? ["settings.cancel","edit.force"] : ["settings.cancel","edit.discard","edit.save"]) {
      const button = doc.createElement("button");
      button.type = "button";
      button.className = "rsi-btn";
      button.textContent = t(id);
      button.autofocus = id === "settings.cancel";
      button.onclick = () => dialog.close(id);
      actions.append(button);
    }
    dialog.onclose = () => { dialog.remove(); resolve(dialog.returnValue); };
    dialog.append(title,body,actions);
    doc.body.append(dialog);
    dialog.showModal();
  });
}

export function editorNotice(doc:Document, error:unknown) {
  const root = doc.querySelector("[data-shell-overlay]") ?? doc.body;
  root.querySelector("[data-editor-notice]")?.remove();
  const notice = doc.createElement("div");
  notice.className = "rsi-archive-notice";
  notice.dataset.editorNotice = "";
  notice.setAttribute("role","alert");
  notice.textContent = t(error instanceof RangeError ? error.message : "files.saveFailed");
  root.append(notice);
  setTimeout(() => notice.remove(),5000);
}

async function save(doc:Document, buffer:DocumentBuffer) {
  try {
    return await buffer.save(async () => await choice(doc,buffer.path,true) === "edit.force");
  } catch (error) { editorNotice(doc,error); return false; }
}

export async function allowClose(doc:Document, registry:DocumentBufferRegistry, buffers:DocumentBuffer[], release=true) {
  for (const buffer of buffers) {
    if (buffer.savingRevision !== undefined) return false;
    if (!buffer.dirty) continue;
    const answer = await choice(doc,buffer.path,false);
    if (answer === "edit.discard") continue;
    if (answer !== "edit.save" || !await save(doc,buffer)) return false;
  }
  if (release) for (const buffer of buffers) registry.release(buffer);
  return true;
}

export function mountCodeEditor(view:HTMLElement, buffer:DocumentBuffer, readOnly:()=>boolean, exit:()=>void) {
  const doc = view.ownerDocument;
  const host = doc.createElement("section");
  host.className = "rsi-code-editor";
  host.dataset.codeViewerEditing = "";
  const bar = doc.createElement("div");
  const status = doc.createElement("span");
  status.setAttribute("role","status");
  const leave = doc.createElement("button");
  leave.type = "button";
  leave.textContent = t("edit.exit");
  leave.className = "rsi-btn-ghost";
  leave.onclick = exit;
  const submit = doc.createElement("button");
  submit.type = "button";
  submit.className = "rsi-btn";
  submit.dataset.codeViewerSave = "";
  submit.onclick = () => void save(doc,buffer);
  bar.append(status,leave,submit);
  const progress = stateDot(doc,"ongoing");
  const stage = doc.createElement("div");
  const ink = doc.createElement("pre");
  ink.className = "rsi-diff-colored";
  ink.setAttribute("aria-hidden","true");
  const input = doc.createElement("textarea");
  input.setAttribute("aria-label",buffer.path);
  input.spellcheck = false;
  input.wrap = "off";
  input.autocapitalize = "off";
  input.autocomplete = "off";
  input.value = buffer.text;
  input.setSelectionRange(...buffer.selection);
  stage.append(ink,input);
  host.append(bar,stage);
  view.append(host);
  const lang = languageFromPath(buffer.path);
  const marks = createCodeHighlights();
  let frame = 0;
  function scroll() {
    ink.scrollTop = input.scrollTop;
    ink.scrollLeft = input.scrollLeft;
  }
  function paint() {
    frame = 0;
    marks?.clear();
    if (!marks || buffer.text.length > 256 * 1024 || lang === "text") {
      ink.replaceChildren();
      input.classList.remove("is-colored");
      return;
    }
    const text = buffer.text + "\n";
    const source = doc.createTextNode(text);
    ink.replaceChildren(source);
    const height = parseFloat(getComputedStyle(input).lineHeight);
    const first = Math.max(0, Math.floor(input.scrollTop / height) - 4);
    const last = first + Math.ceil(input.clientHeight / height) + 8;
    const carry = {};
    for (let start = 0, line = 0; start < buffer.text.length && line < last; line++) {
      const end = text.indexOf("\n",start) + 1;
      const content = text.slice(start,end);
      if (line < first) marks.scan(content,lang,carry);
      else marks.paint(source,content,start,lang,carry);
      start = end;
    }
    input.classList.add("is-colored");
    scroll();
  }
  input.onscroll = () => {
    scroll();
    if (!frame && ink.firstChild) frame = requestAnimationFrame(paint);
  };
  let composing = false;
  let rendered = -1;
  function update() {
    const saving = buffer.savingRevision !== undefined;
    input.readOnly = buffer.retired || readOnly();
    status.textContent = input.readOnly ? t("edit.readOnly") : buffer.changed ? t("edit.changed") : "";
    submit.textContent = t(saving ? "edit.saving" : "edit.save");
    if (saving) submit.prepend(progress);
    submit.disabled = saving || composing || !buffer.dirty || input.readOnly;
    submit.setAttribute("aria-busy",String(saving));
    leave.disabled = saving;
    if (rendered === buffer.revision) return;
    rendered = buffer.revision;
    if (input.value !== buffer.text) input.value = buffer.text;
    if (!frame) frame = requestAnimationFrame(paint);
  }
  const stop = buffer.subscribe(update);
  update();
  let range = buffer.selection;
  function remember() {
    range = buffer.selection = [input.selectionStart,input.selectionEnd];
  }
  function attempt(action:()=>void) {
    try { action(); }
    catch (error) {
      input.value = buffer.text;
      input.setSelectionRange(...range);
      editorNotice(doc,error);
    }
  }
  function history(redo:boolean) {
    if (input.readOnly) return;
    attempt(() => {
      const at = buffer.undo(redo);
      if (at !== undefined) input.setSelectionRange(at,at);
    });
  }
  input.onselect = remember;
  input.addEventListener("compositionstart",() => {
    remember();
    composing = true;
    update();
  });
  input.addEventListener("compositionend",() => {
    composing = false;
    update();
  });
  input.onkeydown = event => {
    if (event.isComposing) return;
    remember();
    if (!(event.ctrlKey || event.metaKey) || event.altKey) return;
    const key = event.key.toLowerCase();
    if (!["s","z","y"].includes(key)) return;
    event.preventDefault();
    event.stopPropagation();
    if (key === "s") submit.click();
    else history(event.shiftKey || key === "y");
  };
  input.onbeforeinput = event => {
    if (event.inputType === "historyUndo" || event.inputType === "historyRedo") {
      event.preventDefault();
      history(event.inputType === "historyRedo");
      return;
    }
    remember();
    if (range[0] === range[1] && event.inputType === "deleteContentBackward") {
      range = [Math.max(0,range[0]-1),range[1]];
    }
  };
  input.oninput = () => {
    attempt(() => buffer.edit(input.value, ...range));
    remember();
  };
  queueMicrotask(() => { if (input.isConnected && !host.closest("[hidden]")) input.focus(); });
  return {
    update,
    dispose() {
      cancelAnimationFrame(frame);
      marks?.clear();
      stop();
      host.remove();
    },
  };
}
