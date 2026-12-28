import {t} from "../kernel/i18n.ts";
import {MuxCallError, type MuxClient} from "../kernel/mux-client.ts";
import {Store} from "../kernel/store.ts";
import {NAVIGATION_API} from "./navigation.ts";

const route = `/api/v2/${NAVIGATION_API}/attention/`;

interface Position {
  conversation: {kind:"native" | "external"; id:string};
  epoch: string;
  sequence: string;
}

export interface AttentionEntry {
  position: Position;
  status: "running" | "waiting" | "unknown" | "unread";
  waiting_kind?: "approval" | "question";
  running_subagents?: number;
  reading: {manual:boolean; unseen:boolean; failed:boolean};
}

export function attentionDisplay(entry: AttentionEntry) {
  const {status, reading, waiting_kind, running_subagents} = entry;
  const state = status === "unread" && reading.failed ? "failed" : status;
  const dot = state === "running" ? "ongoing" : state === "waiting" ? "warning" :
    state === "failed" ? "error" : state === "unknown" ? "unknown" : "done";
  const question = waiting_kind === "question";
  const pill = waiting_kind && t(question ? "nav.status.answer" : "nav.status.approval");
  let label = t(state === "waiting" ? question ? "nav.status.waitingAnswer" : "nav.status.waitingApproval" : `nav.${state}`);
  if (running_subagents) {
    label += " · " + t(running_subagents === 1 ? "nav.status.subagentRunning" : "nav.status.subagentsRunning", {n:running_subagents});
  }
  const reminder = (reading.manual || reading.unseen) && state !== "failed" && state !== "unread";
  if (reminder) label += " · " + t("nav.unread");
  return {state, dot, label, pill, reminder} as const;
}

interface Page {
  host_epoch: string;
  entries: AttentionEntry[];
  truncated: boolean;
}

interface Mark {
  action: "read" | "unread" | "acknowledge";
  position: Position;
  host_epoch: string;
}

function sequence(value: string) {
  return typeof value === "string" && /^(0|[1-9]\d{0,19})$/.test(value)
    && (value.length < 20 || value <= "18446744073709551615");
}

function unknown() {
  return new MuxCallError("outcome_unknown", t("nav.markUnknown"));
}

export class AttentionStore {
  readonly rows = new Store<ReadonlyMap<string, AttentionEntry> | null>(null);
  readonly #mux: MuxClient;
  readonly #report: (message:string) => void;
  #watch?: AbortController;
  #epoch?: string;
  #truncated = false;
  readonly #attempts = new Map<string, string>();

  constructor(mux: MuxClient, report: (message:string) => void) {
    this.#mux = mux;
    this.#report = report;
  }

  connect() {
    const epoch = this.#mux.hostEpoch;
    if (this.#watch || !epoch) return;
    if (epoch !== this.#epoch) this.#attempts.clear();
    this.#epoch = epoch;
    const watch = this.#watch = new AbortController();
    const end = () => {
      if (watch.signal.aborted) return;
      this.disconnect();
      if (this.#mux.connected) this.#report(t("nav.attentionUnavailable"));
    };
    try {
      const stop = this.#mux.subscribe<Page>(route + "follow/1/stream", null, {
        onItem: (page, bytes) => {
          if (watch.signal.aborted) return;
          if (bytes?.length || !this.#replace(page)) end();
        },
        onEnd:end, onError:end,
      });
      watch.signal.addEventListener("abort", stop, {once:true});
    } catch {
      end();
    }
  }

  disconnect() {
    this.#watch?.abort();
    this.#watch = undefined;
    this.rows.setState(null);
  }

  #replace(page: Page) {
    if (page?.host_epoch !== this.#epoch || !Array.isArray(page.entries)
        || page.entries.length > 136 || typeof page.truncated !== "boolean") return false;
    const next = new Map<string, AttentionEntry>();
    for (const row of page.entries) {
      const position = row?.position;
      if (position?.conversation?.kind === "external") continue;
      const id = position?.conversation?.id;
      const reading = row?.reading;
      if (position?.conversation?.kind !== "native" || typeof id !== "string" || !id || next.has(id)
          || position.epoch !== "0" || !sequence(position.sequence)
          || !["running","waiting","unknown","unread"].includes(row.status)
          || (row.status === "waiting" ? row.waiting_kind !== "approval" && row.waiting_kind !== "question"
                                       : row.waiting_kind !== undefined)
          || (row.running_subagents !== undefined && (!Number.isInteger(row.running_subagents)
              || row.running_subagents < 1 || row.running_subagents > 64))
          || typeof reading?.manual !== "boolean" || typeof reading.unseen !== "boolean"
          || typeof reading.failed !== "boolean") return false;
      next.set(id, row);
    }
    this.#truncated = page.truncated;
    for (const id of this.#attempts.keys()) {
      const row = next.get(id);
      if (row ? !row.reading.unseen : !page.truncated) this.#attempts.delete(id);
    }
    this.rows.setState(next);
    return true;
  }

  get(id: string) {
    return this.rows.getSnapshot()?.get(id);
  }

  action(id: string): Mark | undefined {
    const rows = this.rows.getSnapshot();
    if (!rows || !this.#epoch) return;
    const entry = rows.get(id);
    if (!entry && this.#truncated) return;
    return {
      host_epoch:this.#epoch,
      action:entry && (entry.reading.manual || entry.reading.unseen) ? "read" : "unread",
      position:entry?.position ?? {conversation:{kind:"native",id}, epoch:"0", sequence:"0"},
    };
  }

  acknowledge(id: string, displayed: number) {
    const entry = this.get(id);
    if (!entry?.reading.unseen || !this.#epoch || !Number.isSafeInteger(displayed)) return;
    const {position} = entry;
    if (Number(position.sequence) > displayed || this.#attempts.get(id) === position.sequence) return;
    this.#attempts.set(id, position.sequence);
    return this.mark({action:"acknowledge", host_epoch:this.#epoch, position});
  }

  reportFailure = (error: unknown) => {
    this.#report(t(error instanceof MuxCallError && error.kind === "outcome_unknown"
      ? "nav.markUnknown" : "nav.attentionUnavailable"));
  };

  async mark(request: Mark) {
    const signal = this.#watch?.signal;
    if (!signal || request.host_epoch !== this.#mux.hostEpoch) {
      throw new MuxCallError("api", t("nav.attentionUnavailable"));
    }
    const before = this.rows.version;
    try {
      const reply = await this.#mux.call<Position>(route + "mark/1/mutation", request);
      const {position} = request;
      if (reply?.conversation?.kind !== position.conversation.kind || reply.conversation.id !== position.conversation.id
          || reply.epoch !== position.epoch || !sequence(reply.sequence)
          || BigInt(reply.sequence) < BigInt(position.sequence)) throw unknown();
    } catch (error) {
      if (!signal.aborted && this.#mux.connected && before === this.rows.version) {
        void this.#mux.call<Page>(route + "read/1/read", {}, signal).then(page => {
          if (!signal.aborted && before === this.rows.version) this.#replace(page);
        }).catch(() => { /* The live stream still owns the next replacement. */ });
      }
      if (error instanceof MuxCallError && error.kind !== "disconnected" && error.kind !== "outcome_unknown") throw error;
      throw unknown();
    }
  }
}
