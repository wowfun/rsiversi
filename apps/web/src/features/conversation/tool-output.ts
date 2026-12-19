import { appendAnsi } from "../../primitives/ansi.ts";
import { createFenceBlock } from "../../primitives/syntax-highlight.ts";
import type { Todo } from "../../models/session-observations.ts";
import { renderTodoResult } from "../composer/todo-dock.ts";
import { t } from "../../kernel/i18n.ts";
import type { SlotAuthorityHandle, SlotOutletController } from "../../kernel/slots.ts";
import type { ConversationEntry, RecordedToolResult } from "../../models/session-store.ts";
import { sanitizeLinkHref } from "../../plugins/markdown.ts";

function record(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown> : undefined;
}

type RecordedImage = {id:string; mime:string; width:number; height:number; bytes:number};

/** Build a settled result on disclosure. All content comes from the recorded call. */
export function renderToolOutput(
  doc: Document,
  entry: Pick<ConversationEntry, "toolName" | "toolResult" | "isError" | "text">,
  gallery?: (parent: HTMLElement, images: RecordedImage[]) => void,
  baseline?: () => Todo[] | null | undefined,
): HTMLElement {
  const body = doc.createElement("div");
  body.className = "rsi-tool-output";
  const result = entry.toolResult;
  const value = record(result?.value);
  const text = (tag: "pre" | "p" | "strong", value: string, parent: HTMLElement = body) => {
    const el = doc.createElement(tag);
    el.textContent = value;
    parent.append(el);
    return el;
  };
  const content = result?.content;
  let images: RecordedImage[] | undefined;
  if (Array.isArray(content)) {
    for (const block of content) {
      if (block?.type === "image" && block.media) (images ??= []).push(block.media);
    }
  }
  const recordedText = () => {
    if (!Array.isArray(content)) return "";
    let output: string | undefined;
    for (const block of content) {
      if (block?.type !== "text" || typeof block.text !== "string") continue;
      output = output === undefined ? block.text : output + "\n" + block.text;
    }
    return output ?? "";
  };
  switch (entry.toolName) {
    case "external_agent": {
      const snapshot = record(value?.data);
      if (!snapshot || entry.isError || result?.is_error || typeof value?.conversation !== "string"
          || snapshot.id !== value.conversation || typeof snapshot.endpoint !== "string"
          || typeof value.operation !== "string" || typeof snapshot.status !== "string") break;
      const operation = "tool.external." + value.operation;
      const state = "tool.external." + snapshot.status;
      const title = t(operation);
      const label = t(state);
      if (title === operation || label === state) break;
      text("strong", title + " · " + snapshot.endpoint);
      text("p", t("tool.external.state", {state: label}));
      text("pre", value.conversation);
      break;
    }
    case "report_result": {
      if (value && !entry.isError && !result?.is_error) {
        body.classList.add("rsi-tool-preview");
        text("pre", JSON.stringify(value, null, 2));
      }
      break;
    }
    case "bash":
    case "pwsh": {
      const stdout = record(value?.stdout);
      const stderr = record(value?.stderr);
      if (!value || !stdout || !stderr) break;
      for (const [key, stream] of [["stdout", stdout], ["stderr", stderr]] as const) {
        if (typeof stream.text === "string" && stream.text) {
          text("strong", t("tool." + key));
          appendAnsi(text("pre", ""), stream.text);
        }
        if (stream.truncated) text("p", t("tool.streamTruncated", {stream: t("tool." + key)}));
      }
      if (!body.hasChildNodes()) text("p", t("tool.noOutput"));
      break;
    }
    case "file_read":
    case "read": {
      if (!value || entry.isError) break;
      const page = recordedText();
      if (!page) break;
      const split = entry.toolName === "file_read" && page.startsWith('File "') ? page.indexOf("\n") : -1;
      const pre = text("pre", "");
      if (entry.toolName === "read" && typeof value.shown_start === "number") {
        let cursor = 0;
        for (const prefix of page.matchAll(/^L\d+: /gm)) {
          if (prefix.index > cursor) pre.append(page.slice(cursor, prefix.index));
          const line = doc.createElement("span");
          line.className = "rsi-line-number";
          line.textContent = prefix[0];
          pre.append(line);
          cursor = prefix.index + prefix[0].length;
        }
        pre.append(page.slice(cursor));
      } else pre.textContent = split >= 0 ? page.slice(split + 1) : page;
      if (entry.toolName === "file_read" && value.has_more) text("p", t("tool.readMore"));
      break;
    }
    case "grep":
    case "glob": {
      const output = recordedText();
      const count = value?.count ?? value?.matches;
      if (typeof count !== "number" || !output) break;
      text("strong", t("tool.matches", {count}));
      text("pre", output);
      break;
    }
    case "apply_patch": {
      const evidence = record(value?.evidence);
      if (evidence?.version !== 1 || !Array.isArray(evidence.diffs) || !Array.isArray(value?.effects)) break;
      let nextDiff = 0;
      for (const [index,item] of value.effects.entries()) {
        const effect = record(item);
        if (typeof effect?.path === "string") text("strong", effect.path);
        const diff = record(evidence.diffs[nextDiff]);
        if (diff?.effect === index && typeof diff.unified_diff === "string") {
          const source = doc.createTextNode(diff.unified_diff);
          const block = createFenceBlock(doc, source, "diff");
          const pre = doc.createElement("pre");
          pre.append(source);
          block.append(pre);
          body.append(block);
          nextDiff++;
        }
      }
      if (evidence.omitted) text("p", t("tool.diffOmitted"));
      const failure = record(value.failure)?.message;
      if (typeof failure === "string") text("p", failure);
      break;
    }
    case "web_fetch":
    case "web_search": {
      if (value?.version !== 1 || !Array.isArray(value.sources)) break;
      if (typeof value.request === "string") text("strong", value.request);
      for (const item of value.sources) {
        const source = record(item);
        if (typeof source?.url !== "string") continue;
        const section = doc.createElement("div");
        const title = typeof source.title === "string" && source.title ? source.title : source.url;
        const url = sanitizeLinkHref(source.url);
        if (url?.startsWith("https://") || url?.startsWith("http://")) {
          const link = doc.createElement("a");
          link.textContent = title;
          link.href = url;
          link.target = "_blank";
          link.rel = "noopener noreferrer";
          section.append(link);
        } else text("strong", title, section);
        if (typeof source.text === "string" && source.text) text("p", source.text, section);
        body.append(section);
      }
      if (value.truncated || value.omitted) text("p", t("tool.sourcesIncomplete"));
      if (value.sources.length === 0) text("p", t("tool.noSources"));
      break;
    }
    case "todo_write": {
      if (Array.isArray(value?.todos) && !entry.isError) renderTodoResult(body, value.todos, baseline?.());
      break;
    }
  }
  if (!body.hasChildNodes()) {
    const structured = images ? result?.value : result ?? {};
    const output = recordedText() || entry.text || (structured != null && JSON.stringify(structured, null, 2));
    if (output) {
      const preview = text("pre", output);
      (images ? preview : body).classList.add("rsi-tool-preview");
    }
  }
  if (images) {
    gallery?.(body, images);
    for (const {mime, width, height, bytes} of images) {
      text("p", t("tool.imageInfo", {mime, width, height, bytes}));
    }
  }
  return body;
}

type ReadRecordedTool = (signal: AbortSignal) => Promise<RecordedToolResult>;

function recordedResult(doc: Document, read: ReadRecordedTool) {
  const element = doc.createElement("details");
  element.className = "rsi-recorded-result";
  const summary = doc.createElement("summary");
  summary.textContent = t("tool.raw");
  const body = doc.createElement("div");
  body.className = "rsi-tool-output";
  element.append(summary, body);
  let request: AbortController | undefined;
  const clear = () => {
    request?.abort();
    request = undefined;
    body.replaceChildren();
  };
  element.ontoggle = async () => {
    if (!element.open) return clear();
    if (request) return;
    request = new AbortController();
    const {signal} = request;
    const status = doc.createElement("p");
    status.setAttribute("role", "status");
    status.textContent = t("tool.raw.loading");
    body.append(status);
    try {
      const {contract,raw} = await read(signal);
      if (signal.aborted) return;
      status.textContent = contract.kind === "matched"
        ? t("tool.raw.matched", {id:contract.id, version:contract.version})
        : t("tool.raw." + contract.kind);
      if (raw.more && contract.kind === "matched" && contract.fields.length) {
        const fields = doc.createElement("dl");
        for (const [label,value] of contract.fields) {
          const title = doc.createElement("dt");
          title.textContent = label;
          const field = doc.createElement("dd");
          field.textContent = value;
          fields.append(title,field);
        }
        body.append(fields);
      }
      const json = doc.createElement("pre");
      json.textContent = raw.text;
      json.tabIndex = 0;
      json.setAttribute("aria-label", t("tool.raw"));
      body.append(json);
      if (raw.more) {
        const note = doc.createElement("p");
        note.textContent = t("tool.raw.shortened");
        body.append(note);
      }
    } catch {
      if (!signal.aborted) status.textContent = t("tool.raw.failed");
    }
  };
  return {element, dispose() { element.ontoggle = null; clear(); element.remove(); }};
}

export function createToolDisclosure(
  doc: Document,
  entry: ConversationEntry,
  owner?: SlotAuthorityHandle,
  read?: ReadRecordedTool,
  imageView?: SlotAuthorityHandle,
  baseline?: () => Todo[] | null | undefined,
) {
  const element = doc.createElement("details");
  element.className = "rsi-tool-result";
  const name = entry.toolName ?? "tool";
  element.dataset.toolName = name;
  const summary = doc.createElement("summary");
  summary.textContent = entry.toolName || t("tool.result");
  if (entry.isError) summary.append(" · ", t("tool.failed"));
  else if (name === "read" || name === "file_read") {
    let label: unknown;
    if (name === "read") label = record(entry.toolResult?.value)?.path;
    else {
      const content = entry.toolResult?.content;
      const first = Array.isArray(content) ? content[0] : undefined;
      if (first?.type === "text" && typeof first.text === "string" && first.text.startsWith('File "')) {
        const end = first.text.indexOf("\n");
        if (end > 0) label = first.text.slice(0, end);
      }
    }
    if (typeof label === "string" && label) {
      const path = doc.createElement("bdi");
      path.textContent = path.title = label;
      summary.append(" · ", path);
    }
  }
  if (name === "bash" || name === "pwsh") {
    const value = record(entry.toolResult?.value);
    if (typeof value?.exit_code === "number") {
      const badge = doc.createElement("span");
      badge.className = "rsi-exit-code" + (value.exit_code === 0 ? " is-success" : "");
      badge.textContent = t("tool.exit", {code:value.exit_code});
      summary.append(" ", badge);
    }
    if (typeof value?.signal === "number" || typeof value?.signal === "string") {
      summary.append(" · ", t("tool.signal", {signal: value.signal}));
    }
  }
  const output = doc.createElement("div");
  element.append(summary, output);
  let outlet: SlotOutletController | undefined;
  let raw: ReturnType<typeof recordedResult> | undefined;
  let mounted = false;
  function sync() {
    if (element.open && mounted) {
      if (outlet || output.hasChildNodes()) return;
      if (owner) outlet = owner.mountOutlet(output, {
        entryKey: name,
        instanceId: entry.id,
        props: {toolName: entry.toolName, effectId: entry.effectId, result: entry.toolResult, text:entry.text},
        mountFallback(host) {
          let gallery: SlotOutletController | undefined;
          host.replaceChildren(renderToolOutput(doc, entry, imageView && ((parent, images) => {
            const container = doc.createElement("div");
            parent.append(container);
            gallery = imageView.mountOutlet(container, {
              props:{images, align:"start"},
              onSelection:(_, focused) => { if (focused) summary.focus({preventScroll:true}); },
            });
          }), baseline));
          return gallery?.dispose;
        },
        onSelection:(_, focused) => { if (focused) summary.focus({preventScroll:true}); },
      });
      else output.append(renderToolOutput(doc, entry, undefined, baseline));
      if (read) {
        raw = recordedResult(doc, read);
        element.append(raw.element);
      }
    } else {
      raw?.dispose();
      raw = undefined;
      outlet?.dispose();
      outlet = undefined;
      if (output.hasChildNodes()) output.replaceChildren();
    }
  }
  element.ontoggle = sync;
  return {element, setMounted(value: boolean) { mounted = value; sync(); }};
}
