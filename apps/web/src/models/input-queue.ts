import type { PublishedFileRef } from "../kernel/streaming-upload.ts";
import { t } from "../kernel/i18n.ts";

export interface QueueSlot {
  slot_id: string;
  slot_seq: number;
  message_id: string;
  accepted_control_seq: number;
  target: "next_step" | "next_turn";
  bound_turn_id: string | null;
  preview?: string;
  media?: {files:readonly PublishedFileRef[]; promptText:string};
}

/** One display location per message. Only queue and steering come from a snapshot. */
export interface InboxDisplay {
  readonly queue: readonly QueueSlot[];
  readonly steering: readonly QueueSlot[];
  readonly admitting: readonly QueueSlot[];
  /** Last applied control while this queue is suspended. */
  readonly pausedAt?: number;
}

export const emptyInbox: InboxDisplay = {queue:[], steering:[], admitting:[]};

export function hasUnsettled(inbox: InboxDisplay) {
  return !!(inbox.queue.length || inbox.steering.length || inbox.admitting.length);
}

export function restoredInbox(pending?: QueueSlot[], pausedAt?: number): InboxDisplay {
  if (!pending?.length) return emptyInbox;
  const queue:QueueSlot[] = [], steering:QueueSlot[] = [];
  for (const row of pending) (row.target === "next_step" ? steering : queue).push(row);
  return {queue, steering, admitting:[], pausedAt};
}

export type QueueBlock =
  | {type:"text"; text:string}
  | {type:"file"; file:{name:string}}
  | {type:"image" | "reference"};

export function blockLabel(block: QueueBlock) {
  switch (block.type) {
    case "text": return block.text;
    case "file": return "[" + block.file.name + "]";
    case "image": return t("queue.image");
    case "reference": return t("queue.reference");
  }
}

export type InboxControl =
  | {type:"message_accepted"; seq:number; target:QueueSlot["target"]; bound_turn_id:string|null;
    message:{source:{type:string}; message_id:string; content:QueueBlock[]}}
  | {type:"message_successor"; predecessor_id:string; successor_id:string}
  | {type:"message_promoted"; message_id:string; target:"next_turn"; bound_turn_id:null}
  | {type:"message_claimed"; message_id:string; claimed_fact_seq:number}
  | {type:"message_discarded"; message_id:string}
  | {type:"inbox_paused" | "inbox_resumed"}
  | {type:"queue_resume_recorded"; receipt:{expected_control_seq:number; control_seq:number}};

const locations = ["queue","steering","admitting"] as const;
type Location = typeof locations[number];

function locate(inbox:InboxDisplay, id:string) {
  for (const place of locations) {
    const index = inbox[place].findIndex(row => row.message_id === id);
    if (index >= 0) return {place, index, row:inbox[place][index]!};
  }
}

function remove(inbox:InboxDisplay, place:Location, index:number):InboxDisplay {
  return {...inbox,[place]:inbox[place].toSpliced(index,1)};
}

export function removeInput(inbox:InboxDisplay, id:string) {
  const found = locate(inbox,id);
  if (!found) return inbox;
  const next = remove(inbox,found.place,found.index);
  return hasUnsettled(next) ? next : emptyInbox;
}

function insert(inbox:InboxDisplay, place:Location, row:QueueSlot):InboxDisplay {
  const rows = inbox[place];
  // A replacement or promotion keeps the original slot. Local echoes follow accepted rows.
  const index = row.slot_seq && place !== "admitting"
    ? rows.findIndex(item => !item.slot_seq || item.slot_seq > row.slot_seq) : -1;
  return {...inbox, [place]:index < 0 ? [...rows,row] : rows.toSpliced(index,0,row)};
}

export function submitting(inbox:InboxDisplay, id:string, preview:string, place:Location, media?:QueueSlot["media"]) {
  if (locate(inbox,id)) return inbox;
  return insert(inbox,place,{
    slot_id:id, slot_seq:0, message_id:id, accepted_control_seq:0, preview, media,
    target:place === "steering" ? "next_step" : "next_turn", bound_turn_id:null,
  });
}

export function inboxControl(inbox: InboxDisplay, factSeq:number, record:unknown):InboxDisplay {
  const event = record as (InboxControl & {seq:number}) | undefined;
  if (inbox.pausedAt !== undefined && event) inbox = {...inbox, pausedAt:event.seq};
  switch (event?.type) {
    case "message_accepted": {
      const {message, target, bound_turn_id, seq} = event;
      if (message.source.type !== "human") return inbox;
      const id = message.message_id;
      const found = locate(inbox,id);
      const item = found?.row;
      if (found?.place === "admitting") return inbox;
      const row = {
        slot_id:item?.slot_id ?? id, slot_seq:item?.slot_seq || seq,
        message_id:id, accepted_control_seq:seq, target, bound_turn_id,
        media:item?.media, preview:item?.preview ?? message.content.map(blockLabel).join("\n"),
      };
      if (found) inbox = remove(inbox,found.place,found.index);
      return insert(inbox, target === "next_step" ? "steering" : "queue", row);
    }
    case "message_successor": {
      const found = locate(inbox,event.predecessor_id);
      if (!found) return inbox;
      const {place,index,row} = found;
      const next = {...row,message_id:event.successor_id,accepted_control_seq:0,preview:undefined,media:undefined};
      return {...inbox,[place]:inbox[place].with(index,next)};
    }
    case "message_promoted": {
      const found = locate(inbox,event.message_id);
      if (found?.place !== "steering") return inbox;
      return insert(remove(inbox,"steering",found.index),"queue",
        {...found.row,target:event.target,bound_turn_id:event.bound_turn_id});
    }
    case "message_claimed": {
      if (event.claimed_fact_seq <= factSeq) return removeInput(inbox,event.message_id);
      const found = locate(inbox,event.message_id);
      if (!found || found.place === "admitting") return inbox;
      return insert(remove(inbox,found.place,found.index),"admitting",found.row);
    }
    case "message_discarded":
      return removeInput(inbox,event.message_id);
    case "inbox_paused":
      return hasUnsettled(inbox) ? {...inbox, pausedAt:event.seq} : inbox;
    case "queue_resume_recorded":
      if (event.receipt.expected_control_seq + 1 !== event.receipt.control_seq) return inbox;
      return {...inbox,pausedAt:undefined};
    case "inbox_resumed":
      return inbox.pausedAt === undefined ? inbox : {...inbox,pausedAt:undefined};
    default:
      return inbox;
  }
}
