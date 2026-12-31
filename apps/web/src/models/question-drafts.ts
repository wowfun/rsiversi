import type { MuxClient } from "../kernel/mux-client.ts";
import type { PendingQuestionItem } from "./session-store.ts";

const prefix = "rsi.questions.v1/";
type Draft = {turn:string; id:string; page:number; answers:string[]; selected?:number[][]};

function matches(d:Draft, question:PendingQuestionItem) {
  return !question.review && d.turn === question.turn_id && d.id === question.id &&
    d.answers.length === question.questions.length;
}

export function questionDrafts(mux: MuxClient) {
  let signedOut = false;
  // A stream snapshot taken before the answer receipt can arrive after it.
  const answered = new Map<string, {turn:string; ids:Set<string>}>();
  function clear(session:string) {
    try { sessionStorage.removeItem(prefix + session); } catch {}
  }

  function read(session:string): Draft[] {
    if (signedOut) return [];
    try {
      const stored = globalThis.sessionStorage?.getItem(prefix + session);
      if (!stored) return [];
      const {host, device, drafts} = JSON.parse(stored);
      if (host === mux.hostEpoch && device === mux.deviceId && Array.isArray(drafts)) {
        return drafts.filter(d => d && typeof d.turn === "string" && typeof d.id === "string" &&
          Array.isArray(d.answers) && d.answers.length <= 3 &&
          d.answers.every((a:unknown) => typeof a === "string" && a.length <= 65536) &&
          (d.selected === undefined || (Array.isArray(d.selected) && d.selected.length === d.answers.length &&
            d.selected.every((row:unknown) => Array.isArray(row) && row.length <= 8 &&
              row.every(i => Number.isInteger(i) && i >= 0 && i < 8)))) &&
          Number.isInteger(d.page) && d.page >= 0 && d.page < d.answers.length);
      }
    } catch { /* The browser can deny storage. */ }
    clear(session);
    return [];
  }

  function write(session:string, drafts:Draft[]) {
    if (!drafts.length) return clear(session);
    if (signedOut || !mux.hostEpoch || !mux.deviceId) return;
    try {
      sessionStorage.setItem(prefix + session, JSON.stringify({host:mux.hostEpoch, device:mux.deviceId, drafts}));
    } catch { /* The form stays usable when storage is full or unavailable. */ }
  }

  function retain(session:string, keep:(draft:Draft) => boolean) {
    const drafts = read(session);
    if (!drafts.length) return;
    const active = drafts.filter(keep);
    if (active.length !== drafts.length) write(session, active);
  }

  return {
    signOut() {
      signedOut = true;
      answered.clear();
      try {
        for (let i = sessionStorage.length - 1; i >= 0; i--) {
          const key = sessionStorage.key(i);
          if (key?.startsWith(prefix)) sessionStorage.removeItem(key);
        }
      } catch {}
    },
    restore(session:string, question:PendingQuestionItem) {
      if (!question.review) return read(session).find(d => matches(d,question));
    },
    save(session:string, question:PendingQuestionItem, page:number, answers:string[], selected?:number[][]) {
      if (question.review) return;
      const keep = (d:Draft) => !matches(d,question);
      if (!answers.some(Boolean) && !selected?.some(row => row.length)) return retain(session,keep);
      const drafts = read(session).filter(keep);
      drafts.push({turn:question.turn_id, id:question.id, page, answers, ...(selected && {selected})});
      write(session, drafts);
    },
    reconcile(session:string, live:PendingQuestionItem[], previous?:readonly PendingQuestionItem[]) {
      const locked = answered.get(session);
      if (locked) {
        const visible = live.filter(q => q.review || q.turn_id !== locked.turn || !locked.ids.has(q.id));
        if (visible.length === live.length) answered.delete(session);
        else live = visible;
      }
      // A new subscription can inherit a draft from before the page was reloaded.
      if (!previous || previous.some((q,i) => {
        const next = live[i];
        return !q.review && (!next || next.review || q.id !== next.id || q.turn_id !== next.turn_id ||
          q.questions.length !== next.questions.length);
      })) retain(session, draft => live.some(question => matches(draft,question)));
      return live;
    },
    settled(session:string, question:PendingQuestionItem) {
      if (question.review || signedOut) return;
      const last = answered.get(session);
      if (last && last.turn === question.turn_id) last.ids.add(question.id);
      else answered.set(session, {turn:question.turn_id, ids:new Set([question.id])});
      retain(session, draft => !matches(draft,question));
    },
  };
}
