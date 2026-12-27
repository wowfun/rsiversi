import { MuxCallError, randomHex, type MuxClient } from "../kernel/mux-client.ts";
import { SESSION_API } from "./session-store.ts";
import type { LeafPreview, ProfileTarget, SetupController } from "./setup-store.ts";

const producer = "rsi.action-cards";
export const PAGE_SLOTS = ["sidebar-left", "page", "sidebar-right"] as const;
export type PageSlot = typeof PAGE_SLOTS[number];

export interface PluginReceipt {
  phase: "enabled" | "disabled";
  target: ProfileTarget;
  version: string | null;
  application: string;
  synced: boolean;
}

export type ActionDecision =
  | {phase:"dismissed"}
  | {phase:"created"; slot:PageSlot}
  | {phase:"changing"; target:ProfileTarget}
  | PluginReceipt;

interface RecordView {
  revision: number;
  state: {producers:Record<string, {checkpoint?:{session:string; decisions:Record<number, ActionDecision>}}>};
}

export class CardIssue extends Error {}

function sameTarget(a: ProfileTarget, b: ProfileTarget) {
  return a.root === b.root && a.profile === b.profile && a.leaf === b.leaf;
}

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
    const checkpoint = view.state.producers[producer]?.checkpoint;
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
    const target = value?.target;
    if (typeof target?.profile !== "string" || typeof target.root !== "string" || typeof target.leaf !== "string") return null;
    if (value.phase === "changing") return value;
    return (value.phase === "enabled" || value.phase === "disabled") &&
      (value.version === null || typeof value.version === "string") && typeof value.application === "string" &&
      typeof value.synced === "boolean" ? value : null;
  }

  async save(answer: number, expected: number, decision?: ActionDecision) {
    if (expected !== this.revision) throw new CardIssue("card.conflict");
    const decisions = {...this.#decisions};
    if (decision) decisions[answer] = decision;
    else delete decisions[answer];
    const {target,body} = await this.#mux.call<{target:string;body:{status:"committed" | "conflict"; view:RecordView}}>(
      "/api/v2/" + SESSION_API + "/session/append-plugin-records/1/mutation",
      {target:this.session, input:{producer, request_id:randomHex(), expected_revision:expected,
        checkpoint:{session:this.session, decisions}}},
    );
    if (target !== this.session) throw new CardIssue("card.readFailed");
    this.#include(body.view);
    if (body.status !== "committed") throw new CardIssue("card.conflict");
    return body.view.revision;
  }

  async applyPlugin(answer: number, expected: number, review: LeafPreview, setup: SetupController) {
    const before = this.get(answer);
    if (before === null) throw new CardIssue("card.readFailed");
    const submitted = await this.save(answer, expected, {phase:"changing", target:review.target});
    // The two owners have independent receipts. A lost profile reply leaves the reservation visible.
    let outcome;
    try {
      outcome = await setup.commitProfileLeaf(review);
    } catch (error) {
      if (!(error instanceof MuxCallError) || error.kind !== "domain") throw new CardIssue("card.uncertain");
    }
    if (!outcome || outcome.state === "failed") {
      await this.save(answer, submitted, before);
      throw new CardIssue("card.rejected");
    }
    if (outcome.state !== "saved") throw new CardIssue("card.uncertain");
    await this.save(answer, submitted, {
      phase:review.enabled ? "enabled" : "disabled", target:review.target,
      version:outcome.version, application:outcome.application, synced:outcome.directory_synced,
    });
  }
}

export async function reviewPlugin(setup: SetupController, name: string, signal: AbortSignal,
                                   undo?: PluginReceipt): Promise<LeafPreview> {
  const {root, selected} = await setup.readProfilePage(null, null, signal);
  if (!root || !selected) throw new CardIssue("card.noProfile");
  let target: ProfileTarget | undefined;
  if (undo) {
    if (!undo.version || undo.target.root !== root || undo.target.profile !== selected) throw new CardIssue("card.changed");
    target = undo.target;
  } else {
    let after: string | null = null;
    do {
      const page = await setup.readProfilePage(selected, after, signal);
      if (page.root !== root || page.selected !== selected) throw new CardIssue("card.changed");
      for (const leaf of page.leaves) {
        if (leaf.plugin !== name) continue;
        if (target) throw new CardIssue("card.ambiguous");
        if (leaf.enabled) throw new CardIssue("card.alreadyEnabled");
        if (!leaf.allowed.includes("enable")) throw new CardIssue("card.permission");
        target = leaf.target;
      }
      after = page.next;
    } while (after);
    if (!target) throw new CardIssue("card.noPlugin");
  }
  const review = await setup.previewProfileLeaf(target, !undo, signal);
  if (!sameTarget(review.target, target) || review.plugin !== name || review.enabled !== !undo ||
      review.previous_enabled !== !!undo || (!undo && !review.effective_enabled) ||
      (undo && review.previous_version !== undo.version)) throw new CardIssue("card.changed");
  return review;
}
