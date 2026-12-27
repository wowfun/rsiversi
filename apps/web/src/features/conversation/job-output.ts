import { decodeBase64Strict } from "../../kernel/base64.ts";
import { t } from "../../kernel/i18n.ts";
import type { MuxClient } from "../../kernel/mux-client.ts";
import { isActiveJob, type Job } from "../../models/session-observations.ts";
import { SESSION_API } from "../../models/session-store.ts";
import type { TerminalBlockHandle } from "../../primitives/terminal-block.ts";

type Tail = {base64:string; truncated:boolean};
type Sample = {status:Job["status"]; stdout:Tail; stderr:Tail};
type Target = {kind:"background";id:string;origin:string} | {kind:"foreground";turn_id:string;effect_id:string};
const decoder = new TextDecoder();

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
        stop = mux.subscribe<{target:string;body:Sample}>(`/api/v2/${SESSION_API}/session/job-output/1/stream`,
          {target,input}, {
            onItem({target:binding,body}) {
              if (binding !== target) throw new Error(t("tasks.outputStopped"));
              const stdout = decoder.decode(decodeBase64Strict(body.stdout.base64));
              const stderr = decoder.decode(decodeBase64Strict(body.stderr.base64));
              const output = stdout && stderr && !stdout.endsWith("\n") ? stdout + "\n" + stderr : stdout + stderr;
              settled = !isActiveJob(body.status);
              terminal.update({output,running:!settled});
              notice.textContent = body.stdout.truncated || body.stderr.truncated ? t("tasks.outputGap") : "";
            },
            onEnd() {
              if (!settled && input.kind === "background") notice.textContent = t("tasks.outputStopped");
            },
            onError(error) { notice.textContent = error.message; },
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
