import { MuxCallError, randomHex, type MuxClient } from "../kernel/mux-client.ts";
import { SESSION_API } from "./session-store.ts";
import { checkInstall, installPackage, marketCall, selectedDigest, type Package, type Review } from "./package-market.ts";

export const ACTION_CARDS = "rsi.action-cards";
export const PAGE_SLOTS = ["sidebar-left", "page", "sidebar-right"] as const;
export type PageSlot = typeof PAGE_SLOTS[number];

export interface PluginReceipt extends Package {
  phase: "installed";
  slot?: PageSlot;
}

type Changing = Omit<PluginReceipt,"phase"> & {phase:"changing"; operation_id?:string};

export type ActionDecision =
  | {phase:"dismissed"}
  | {phase:"created"; slot:PageSlot}
  | Changing
  | PluginReceipt;

interface RecordView {
  revision: number;
  state: {producers:Record<string, {checkpoint?:{session:string; decisions:Record<number, ActionDecision>}}>};
}

export class CardIssue extends Error {}

/** One read per open selection. Decisions refer to answer Facts, never to a virtual row or Turn number. */
export class ActionDecisions {
  readonly session: string;
  readonly #mux: MuxClient;
  #decisions: Record<number, ActionDecision> = {};
  revision = 0;

  constructor(session:string, mux:MuxClient) {
    this.session = session;
    this.#mux = mux;
  }

  #include(view: RecordView) {
    if (!Number.isSafeInteger(view.revision) || view.revision < 0) throw new CardIssue("card.readFailed");
    if (view.revision < this.revision) return;
    const checkpoint = view.state.producers[ACTION_CARDS]?.checkpoint;
    const decisions = checkpoint?.session === this.session ? checkpoint.decisions : {};
    if (!decisions || typeof decisions !== "object" || Array.isArray(decisions)) throw new CardIssue("card.readFailed");
    this.#decisions = decisions;
    this.revision = view.revision;
  }

  async read(signal: AbortSignal) {
    const {target,body} = await this.#mux.call<{target:string;body:RecordView}>(
      "/api/v2/" + SESSION_API + "/session/plugin-records/1/read", {target:this.session, input:null}, signal,
    );
    if (target !== this.session) throw new CardIssue("card.readFailed");
    this.#include(body);
  }

  /** Plugin checkpoints are opaque to the Host. Preserve unknown entries on writes to other answers. */
  get(answer: number): ActionDecision | null | undefined {
    const value = this.#decisions[answer];
    if (value === undefined || value?.phase === "dismissed") return value;
    if (value?.phase === "created") return PAGE_SLOTS.includes(value.slot) ? value : null;
    if (value?.phase !== "changing" && value?.phase !== "installed") return null;
    if (typeof value.name !== "string" || typeof value.digest !== "string" ||
        (value.slot !== undefined && !PAGE_SLOTS.includes(value.slot))) return null;
    if (value.phase === "changing" && value.operation_id !== undefined && typeof value.operation_id !== "string") return null;
    return value;
  }

  async save(answer: number, expected: number, decision?: ActionDecision) {
    if (expected !== this.revision) throw new CardIssue("card.conflict");
    const decisions = {...this.#decisions};
    if (decision) decisions[answer] = decision;
    else delete decisions[answer];
    const {target,body} = await this.#mux.call<{target:string;body:{status:"committed" | "conflict"; view:RecordView}}>(
      "/api/v2/" + SESSION_API + "/session/append-plugin-records/1/mutation",
      {target:this.session, input:{producer:ACTION_CARDS, request_id:randomHex(), expected_revision:expected,
        checkpoint:{session:this.session, decisions}}},
    );
    if (target !== this.session) throw new CardIssue("card.readFailed");
    this.#include(body.view);
    if (body.status !== "committed") throw new CardIssue("card.conflict");
    return body.view.revision;
  }

  async applyPlugin(answer:number, expected:number, review:Review | Package, signal:AbortSignal, slot?:PageSlot) {
    const install = "operation_id" in review;
    const pkg = {name:review.name, digest:install ? review.manifest_sha256 : review.digest, slot};
    const receipt = {...pkg, phase:"installed" as const};
    // Reserve the decision before using the one-use review. A stale tab cannot authorize an install.
    let submitted;
    try {
      submitted = await this.save(answer,expected,{...pkg, phase:"changing", operation_id:install ? review.operation_id : undefined});
    } catch (error) {
      if (install) void marketCall(this.#mux,"cancel",{operation_id:review.operation_id}).catch(()=>{});
      throw error;
    }
    let applied;
    try {
      if (install) applied = await installPackage(this.#mux,review,signal);
      else {
        await marketCall(this.#mux,"remove",review,signal);
        applied = true;
      }
    } catch (error) {
      if (!(error instanceof MuxCallError) || error.kind === "outcome_unknown") throw new CardIssue("card.uncertain");
      applied = false;
    }
    const installed = install ? applied : !applied;
    await this.save(answer,submitted,installed ? receipt : undefined);
    if (!applied) throw new CardIssue("card.rejected");
  }

  async reconcile(answer:number, pending:Changing, signal:AbortSignal) {
    const expected = this.revision;
    const {name,digest,slot,operation_id} = pending;
    const installed = operation_id
      ? await checkInstall(this.#mux,operation_id,pending,signal)
      : await selectedDigest(this.#mux,name,signal) === digest;
    await this.save(answer,expected,installed ? {phase:"installed",name,digest,slot} : undefined);
  }
}
