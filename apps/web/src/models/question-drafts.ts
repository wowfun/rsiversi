import type { MuxClient } from "../kernel/mux-client.ts";
import type { PendingQuestionItem } from "./session-store.ts";

const key = "rsi.questions.v1";
type Draft = {session:string; turn:string; id:string; page:number; answers:string[]};

// One origin belongs to one signed-in device. Read on edits, so different
// tabs can keep answers for different conversations without a storage listener.
export function questionDrafts(mux: MuxClient) {
  let signedOut = false;
  function read(): Draft[] {
    if (signedOut) return [];
    try {
      const stored = globalThis.localStorage?.getItem(key);
      if (!stored) return [];
      const {host,device,drafts} = JSON.parse(stored);
      if (host === mux.hostEpoch && device === mux.deviceId && Array.isArray(drafts)) {
        return drafts.filter(d => d && typeof d.session === "string" && typeof d.turn === "string" &&
          typeof d.id === "string" && Array.isArray(d.answers) && d.answers.length <= 3 &&
          d.answers.every((a:unknown) => typeof a === "string" && a.length <= 65536) &&
          Number.isInteger(d.page) && d.page >= 0 && d.page < d.answers.length);
      }
      clear();
    } catch { clear(); }
    return [];
  }

  function clear() {
    try { globalThis.localStorage?.removeItem(key); } catch {}
  }

  function write(drafts:Draft[]) {
    if (!drafts.length) return clear();
    if (signedOut || !mux.hostEpoch || !mux.deviceId) return;
    try {
      globalThis.localStorage.setItem(key, JSON.stringify({host:mux.hostEpoch,device:mux.deviceId,drafts}));
    } catch { /* Keep the form usable without persistent storage. */ }
  }

  function matches(d:Draft, question:PendingQuestionItem) {
    return d.id === question.id && d.turn === question.turn_id && !question.review;
  }

  return {
    signOut() { signedOut = true; clear(); },
    restore(session:string, question:PendingQuestionItem) {
      return read().find(d => d.session === session && matches(d, question) && d.answers.length === question.questions.length);
    },
    save(session:string, question:PendingQuestionItem, page:number, answers:string[]) {
      if (question.review) return;
      const drafts = read().filter(d => d.session !== session || !matches(d, question));
      if (answers.some(Boolean)) drafts.push({session, turn:question.turn_id, id:question.id, page, answers});
      write(drafts);
    },
    reconcile(session:string, live:PendingQuestionItem[]) {
      const drafts = read();
      if (!drafts.length) return;
      const active = drafts.filter(d => d.session !== session || live.some(q => matches(d,q)));
      if (active.length !== drafts.length) write(active);
    },
    settled(session:string, id:string) {
      const drafts = read();
      const active = drafts.filter(d => d.session !== session || d.id !== id);
      if (active.length !== drafts.length) write(active);
    },
  };
}
