import { decodeBase64Strict } from "../../kernel/base64.ts";
import { t } from "../../kernel/i18n.ts";
import type { MuxClient } from "../../kernel/mux-client.ts";
import { isActiveJob, type Job } from "../../models/session-observations.ts";
import { SESSION_API } from "../../models/session-store.ts";
import type { TerminalBlockHandle } from "../../primitives/terminal-block.ts";

type Tail = {base64:string; start:number; end:number; truncated:boolean};
type Update = {
  stdout_keep:number;
  stderr_keep:number;
  append:{status:Job["status"]; stdout:Tail; stderr:Tail};
};
type Target = {kind:"background";id:string;origin:string} | {kind:"foreground";turn_id:string;effect_id:string};
const decoder = new TextDecoder();
const TAIL_BYTES = 8192;
const empty = new Uint8Array();

// Keep the raw bytes. A write can split a UTF-8 character or an ANSI sequence.
function streamText() {
  let buffer = empty;
  let length = 0;
  let offset = 0;
  let text = "";
  return ({base64,start,end,truncated}:Tail, keep:number) => {
    const added = end - start;
    if (!Number.isInteger(keep) || keep < 0 || keep > length || (keep && start !== offset) ||
        !Number.isSafeInteger(start) || start < 0 || !Number.isSafeInteger(end) ||
        added < 0 || keep + added > TAIL_BYTES || truncated !== (start > 0) ||
        base64.length !== 4 * Math.ceil(added / 3)) throw new Error(t("tasks.outputStopped"));
    offset = end;
    if (added || keep !== length) {
      const bytes = decodeBase64Strict(base64);
      if (bytes.length !== added) throw new Error(t("tasks.outputStopped"));
      if (!keep) buffer = bytes;
      else {
        if (keep < length) buffer.copyWithin(0,length - keep,length);
        if (keep + added > buffer.length) {
          const grown = new Uint8Array(TAIL_BYTES);
          grown.set(buffer);
          buffer = grown;
        }
        buffer.set(bytes,keep);
      }
      length = keep + added;
      text = decoder.decode(buffer.subarray(0,length));
    }
    return text;
  };
}

/** The Host owns the process. Releasing this view drops only its output receiver. */
export function observeJobOutput(
  mux:MuxClient,
  target:string,
  input:Target,
  terminal:TerminalBlockHandle,
  notice:HTMLElement,
) {
  const doc = notice.ownerDocument;
  let settled = false;
  let stop:(()=>void) | undefined;
  function visibility() {
    if (doc.hidden) {
      stop?.();
      stop = undefined;
    } else if (!stop && !settled) {
      try {
        const out = streamText();
        const err = streamText();
        stop = mux.subscribe<{target:string;body:Update}>(`/api/v2/${SESSION_API}/session/job-output/2/stream`,
          {target,input}, {
            onItem({target:binding,body}) {
              if (binding !== target) throw new Error(t("tasks.outputStopped"));
              const {append,stdout_keep,stderr_keep} = body;
              const stdout = out(append.stdout,stdout_keep);
              const stderr = err(append.stderr,stderr_keep);
              settled = !isActiveJob(append.status);
              terminal.update({stdout,stderr,running:!settled});
              const gap = append.stdout.start > stdout_keep || append.stderr.start > stderr_keep
                ? t("tasks.outputGap") : "";
              if (notice.textContent !== gap) notice.textContent = gap;
            },
            onEnd() {
              stop = undefined;
              if (!settled && input.kind === "background") notice.textContent = t("tasks.outputStopped");
            },
            onError(error) { stop = undefined; notice.textContent = error.message; },
          });
      } catch (error) {
        notice.textContent = error instanceof Error ? error.message : String(error);
      }
    }
  }
  doc.addEventListener("visibilitychange",visibility);
  visibility();
  return () => {
    doc.removeEventListener("visibilitychange",visibility);
    stop?.();
  };
}
