import type { ConversationEntry } from "../../models/session-store.ts";
import type { PageSlot } from "../../models/action-decisions.ts";

export type CardAction =
  | {kind:"page"; slot:PageSlot; content:string; name?:string}
  | {kind:"plugin"; name:string}
  | {kind:"unavailable"};

export interface ActionCard {
  answer: number;
  title: string;
  brief: string;
  action: CardAction;
  visibleText: string;
}

function actionOf(action: string, details: Record<string, unknown>, brief: string): CardAction {
  const {slot, initialContent, name} = details;
  if (action === "create_personalized_page" &&
      (slot === "page" || slot === "sidebar-left" || slot === "sidebar-right") &&
      (initialContent === undefined || typeof initialContent === "string") &&
      (name === undefined || (typeof name === "string" && name.trim()))) {
    return {kind:"page", slot, content:initialContent || brief, ...(typeof name === "string" && {name:name.trim()})};
  }
  if (action === "enable_official_plugin" && typeof name === "string" && name.trim()) {
    return {kind:"plugin", name:name.trim()};
  }
  return {kind:"unavailable"};
}

function decode(source: string) {
  let value;
  try { value = JSON.parse(source); } catch { return; }
  if (!value || typeof value !== "object") return;
  const {action, title, brief, details} = value;
  if (typeof action !== "string" || !action || typeof title !== "string" || !title.trim() ||
      typeof brief !== "string" || !brief.trim() || !details || typeof details !== "object" || Array.isArray(details)) return;
  return {title:title.trim(), brief:brief.trim(), action:actionOf(action, details, brief.trim())};
}

const opening = /^( {0,3})((?:[-+*]|\d{1,9}[.)]) {1,4})?(\x60{3,}|~{3,})(.*)$/u;
const closing = /^( *)(\x60{3,}|~{3,})[ \t]*$/u;

function parse(text: string, answer: number): ActionCard | undefined {
  let fence: {start:number; body:number; marker:string; indent:number; offer:boolean} | undefined;
  for (let at = 0; at < text.length;) {
    const nl = text.indexOf("\n", at);
    const end = nl === -1 ? text.length : nl;
    const line = text.slice(at, text[end - 1] === "\r" ? end - 1 : end);
    if (!fence) {
      const match = opening.exec(line);
      if (match) {
        const [, space, list, marker, info] = match;
        if (marker![0] !== "\x60" || !info!.includes("\x60")) {
          fence = {start:at, body:end + 1, marker:marker!,
            indent:list ? space!.length + list.length + 3 : 3, offer:/^\s*action-card(?![\w-])/i.test(info!)};
        }
      }
    } else {
      const close = closing.exec(line);
      if (close && close[1]!.length <= fence.indent && close[2]![0] === fence.marker[0] &&
          close[2]!.length >= fence.marker.length) {
        const card = fence.offer && decode(text.slice(fence.body, at));
        if (card) {
          const before = text.slice(0,fence.start);
          return {...card, answer, visibleText:end === text.length ? before.trimEnd() : before + text.slice(end)};
        }
        fence = undefined;
      }
    }
    at = end + 1;
  }
  if (fence?.offer) {
    const card = decode(text.slice(fence.body));
    if (card) return {...card, answer, visibleText:text.slice(0, fence.start).trimEnd()};
  }
}

const parsed = new WeakMap<ConversationEntry, ActionCard | null>();

/** A settled entry is immutable across subsequent deltas, folding and virtual row recycling. */
export function proposedAction(entry: ConversationEntry): ActionCard | undefined {
  if (entry.role !== "assistant" || entry.imported || entry.streaming || entry.isError || entry.previewOnly || !entry.factSeq) return;
  let card = parsed.get(entry);
  if (card === undefined) {
    card = /action-card/i.test(entry.text) ? parse(entry.text, entry.factSeq) ?? null : null;
    parsed.set(entry, card);
  }
  return card ?? undefined;
}
