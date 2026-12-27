import { t } from "../../kernel/i18n.ts";
import type { ConversationEntry, ModelRequest, RequestEvidencePage, RequestSection, WorkbenchController } from "../../models/session-store.ts";
import { jsonTree } from "../../primitives/json-tree.ts";

export interface RequestRecord {
  role: "request";
  id: string;
  number: number;
  request: ModelRequest;
  previousIntent?: number;
  turnId?: string;
  timestampMs: number;
  text: string;
  isError: boolean;
}

export type LedgerEntry = ConversationEntry | RequestRecord;

/** Conversation entries and attempts are already ordered by durable sequence. */
export function mergeRequests(
  entries:readonly ConversationEntry[], requests:readonly ModelRequest[], prior?:readonly LedgerEntry[],
):readonly LedgerEntry[] {
  if (!requests.length) return entries;
  const ordered: LedgerEntry[] = [];
  let message = 0;
  let previousIntent: number | undefined;
  for (const request of requests) {
    while (message < entries.length && (entries[message]!.factSeq ?? Infinity) < request.seq) {
      ordered.push(entries[message++]!);
    }
    const {seq, turn_id, timestamp_ms, model, deployment_id, purpose, failure} = request;
    const existing = prior?.[ordered.length];
    ordered.push(existing?.role === "request" && existing.request === request && existing.previousIntent === previousIntent
      ? existing : {
      role:"request", id:"request:" + seq, request, previousIntent, turnId:turn_id, timestampMs:timestamp_ms,
      number:ordered.length - message + 1, isError:!!failure,
      text:[purpose === "context_compaction" && t("trajectory.compaction"), model, deployment_id,
        request.retry && t("trajectory.retry",{n:request.retry.number}), failure?.safe_summary].filter(Boolean).join(" · "),
    });
    previousIntent = request.intent_seq;
  }
  while (message < entries.length) ordered.push(entries[message++]!);
  return Object.freeze(ordered);
}

export function throughput(request:ModelRequest) {
  const {elapsed_ms:end, first_output_ms:first, tokens} = request;
  if (first === undefined || end === undefined || end <= first || tokens === undefined) return;
  return tokens.output_tokens * 1000 / (end - first);
}

/** Mark a changed interval without building a quadratic matrix of the two prompt histories. */
export function changedLines(before:string, after:string) {
  const a = before ? before.split("\n") : [];
  const b = after ? after.split("\n") : [];
  let start = 0;
  while (start < a.length && a[start] === b[start]) start++;
  let end = 0;
  while (end < a.length - start && end < b.length - start && a[a.length-1-end] === b[b.length-1-end]) end++;
  return {
    removed:start < a.length-end ? a.slice(start,a.length-end).join("\n") : undefined,
    added:start < b.length-end ? b.slice(start,b.length-end).join("\n") : undefined,
  };
}

function systemText(text:string) {
  const messages = JSON.parse(text);
  return messages.map((message:{role:string;content:{text?:string}[]}) =>
    "[" + message.role + "]\n" + message.content.map(block => block.text ?? JSON.stringify(block)).join("\n")
  ).join("\n\n");
}

export function renderRequest(
  host:HTMLElement, record:RequestRecord, controller:WorkbenchController, signal:AbortSignal,
) {
  const doc = host.ownerDocument;
  const {request, previousIntent} = record;
  const {elapsed_ms, first_output_ms, tokens, intent_seq} = request;
  const metrics = doc.createElement("dl");
  metrics.className = "rsi-request-metrics";
  function metric(key:string, value:string|number|undefined) {
    if (value === undefined) return;
    const name = doc.createElement("dt");
    const reading = doc.createElement("dd");
    name.textContent = t("trajectory." + key);
    reading.textContent = String(value);
    metrics.append(name,reading);
  }
  const rate = throughput(request);
  metric("model",request.model);
  metric("deployment",request.deployment_id);
  if (first_output_ms !== undefined) metric("ttft",t("trajectory.milliseconds",{ms:first_output_ms}));
  if (rate !== undefined) metric("throughput",t("trajectory.tokensPerSecond",{rate:rate.toFixed(1)}));
  if (elapsed_ms !== undefined) metric("duration",t("trajectory.milliseconds",{ms:elapsed_ms}));
  metric("inputTokens",tokens?.input_tokens);
  metric("outputTokens",tokens?.output_tokens);
  metric("cache",tokens?.cache_read_tokens ?? undefined);
  metric("finish",request.failure?.safe_summary ?? request.finish_reason);
  if (request.retry) metric("retryDelay",t("trajectory.milliseconds",{ms:request.retry.delay_ms}));
  if (request.compaction) metric("compaction", request.compaction.trigger.kind);
  host.append(metrics);
  if (intent_seq === undefined || request.unavailable) {
    host.append(t("history.unavailable"));
    return;
  }

  async function completePrompt(first:Extract<RequestEvidencePage,{availability:"available"}>, seq:number, reading:AbortSignal) {
    if (first.next_offset === undefined) return systemText(first.text);
    const parts = [first.text];
    let offset:number|undefined = first.next_offset;
    while (offset !== undefined) {
      const next = await controller.requestEvidence(seq,"system",reading,offset);
      if (next.availability !== "available") throw new Error();
      parts.push(next.text);
      offset = next.next_offset;
    }
    return systemText(parts.join(""));
  }

  function section(name:RequestSection, title:string, compare=false) {
    const fold = doc.createElement("details");
    fold.dataset.section = title;
    const summary = doc.createElement("summary");
    summary.textContent = t("trajectory." + title);
    const body = doc.createElement("div");
    fold.append(summary,body);
    host.append(fold);
    let pending:AbortController | undefined;
    fold.ontoggle = () => {
      if (!fold.open) {
        pending?.abort();
        pending = undefined;
        body.replaceChildren();
        return;
      }
      const owner = pending = new AbortController();
      const reading = AbortSignal.any([owner.signal,signal]);
      body.textContent = t("trajectory.loading");
      void read(reading).catch(() => {
        if (!reading.aborted) body.textContent = t("trajectory.failed");
      });
    };

    async function read(reading:AbortSignal) {
      const current = await controller.requestEvidence(intent_seq!,name,reading,0,compare && name === "tools");
      if (reading.aborted) return;
      body.replaceChildren();
      if (current.availability === "unavailable") {
        body.textContent = t("history.unavailable");
        return;
      }
      if (current.availability === "tool_summary") {
        const diff = current.comparison;
        if (diff.kind !== "compared") {
          body.textContent = t(diff.kind === "first" ? "trajectory.first" : "history.unavailable");
          return;
        }
        let same = true;
        for (const key of ["added","removed","changed"] as const) {
          if (!diff[key].length) continue;
          const line = doc.createElement("p");
          line.textContent = t("trajectory." + key) + " · " + diff[key].join(", ");
          body.append(line);
          same = false;
        }
        if (diff.hosted_changed) body.append(t("trajectory.hostedChanged"));
        if (diff.choice_changed) body.append(t("trajectory.choiceChanged"));
        if (same && !diff.hosted_changed && !diff.choice_changed) body.textContent = t("trajectory.unchanged");
        return;
      }
      if (compare) {
        const previous = await controller.requestEvidence(previousIntent!,"system",reading);
        if (reading.aborted) return;
        if (previous.availability !== "available") body.textContent = t("history.unavailable");
        else if (current.sha256 === previous.sha256) body.textContent = t("trajectory.unchanged");
        else {
          const [before,after] = await Promise.all([
            completePrompt(previous,previousIntent!,reading), completePrompt(current,intent_seq!,reading),
          ]);
          if (reading.aborted) return;
          const diff = changedLines(before,after);
          for (const [tag,text] of [["del",diff.removed],["ins",diff.added]] as const) {
            if (text === undefined) continue;
            const line = doc.createElement(tag);
            line.textContent = text;
            body.append(line);
          }
        }
        return;
      }
      if (name !== "system" && current.next_offset === undefined) {
        body.append(jsonTree(doc,JSON.parse(current.text)));
        return;
      }
      const pre = doc.createElement("pre");
      pre.tabIndex = 0;
      pre.textContent = current.next_offset !== undefined ? current.text : systemText(current.text);
      body.append(pre);
      if (current.next_offset === undefined) return;
      let page = current;
      const more = doc.createElement("button");
      more.type = "button";
      more.textContent = t("trajectory.nextPage");
      more.onclick = async () => {
        more.disabled = true;
        try {
          const next = await controller.requestEvidence(intent_seq!,name,reading,page.next_offset);
          if (reading.aborted) return;
          if (next.availability !== "available") throw new Error();
          pre.append(next.text);
          page = next;
          if (page.next_offset === undefined) more.remove();
          else more.disabled = false;
        } catch {
          if (!reading.aborted) {
            more.textContent = t("trajectory.failed");
            more.disabled = false;
          }
        }
      };
      body.append(more);
    }
  }
  section("configuration","configuration");
  section("system","systemPrompt");
  if (previousIntent !== undefined) section("system","systemDiff",true);
  section("tools","toolSchemas");
  section("tools","toolDiff",true);
}
