import { t } from "../../kernel/i18n.ts";
import type { SlotAuthorityHandle, SlotOutletController } from "../../kernel/slots.ts";
import type { ConversationEntry } from "../../models/session-store.ts";
import { sanitizeLinkHref } from "../../plugins/markdown.ts";

function record(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown> : undefined;
}

/** Build a settled result on disclosure. All content comes from the recorded call. */
export function renderToolOutput(doc: Document, entry: Pick<ConversationEntry, "toolName" | "toolResult" | "isError" | "text">): HTMLElement {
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
  const recordedText = () => {
    const content = result?.content;
    return Array.isArray(content)
      ? content.flatMap(block => block?.type === "text" && typeof block.text === "string" ? [block.text] : []).join("\n")
      : "";
  };
  switch (entry.toolName) {
    case "report_result": {
      if (value && !entry.isError && !result?.is_error) text("pre", JSON.stringify(value, null, 2));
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
          text("pre", stream.text);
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
      text("pre", split >= 0 ? page.slice(split + 1) : page);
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
          text("pre", diff.unified_diff);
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
      if (!Array.isArray(value?.todos)) break;
      const list = doc.createElement("ul");
      for (const item of value.todos) {
        const task = record(item);
        if (typeof task?.content !== "string" || typeof task.status !== "string") continue;
        const row = doc.createElement("li");
        text("strong", t("tool.todo." + task.status), row);
        row.append(" ", task.content);
        list.append(row);
      }
      if (list.childElementCount) body.append(list);
      else if (value.todos.length === 0) text("p", t("tool.emptyTodos"));
      break;
    }
  }
  if (!body.hasChildNodes()) text("pre", recordedText() || entry.text || JSON.stringify(result ?? {}, null, 2));
  return body;
}

export function createToolDisclosure(doc: Document, entry: ConversationEntry, owner?: SlotAuthorityHandle) {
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
    if (typeof value?.exit_code === "number") summary.append(" · ", t("tool.exit", {code: value.exit_code}));
    if (typeof value?.signal === "number" || typeof value?.signal === "string") {
      summary.append(" · ", t("tool.signal", {signal: value.signal}));
    }
  }
  const output = doc.createElement("div");
  element.append(summary, output);
  let outlet: SlotOutletController | undefined;
  let mounted = false;
  function sync() {
    if (element.open && mounted) {
      if (outlet || output.hasChildNodes()) return;
      const fallback = () => renderToolOutput(doc, entry);
      if (owner) outlet = owner.mountOutlet(output, {
        entryKey: name,
        instanceId: entry.id,
        props: {toolName: entry.toolName, effectId: entry.effectId, result: entry.toolResult, text:entry.text},
        fallback,
      });
      else output.append(fallback());
    } else {
      outlet?.dispose();
      outlet = undefined;
      if (output.hasChildNodes()) output.replaceChildren();
    }
  }
  element.ontoggle = sync;
  return {element, setMounted(value: boolean) { mounted = value; sync(); }};
}
