import { t } from "../kernel/i18n.ts";

/** Pending human inputs are outside the transcript until a claim. */
export interface QueueSlot {
  slot_id: string;
  slot_seq: number;
  message_id: string;
  accepted_control_seq: number;
  preview?: string;
}

export interface InputQueue {
  readonly items: readonly QueueSlot[];
  readonly paused: boolean;
}

export const emptyQueue: InputQueue = {items: [], paused: false};

export function restoredQueue(pending?: QueueSlot[], paused = false): InputQueue {
  return pending?.length ? {items:pending, paused} : emptyQueue;
}

export function removeQueued(queue: InputQueue, id: string): InputQueue {
  const index = queue.items.findIndex(row => row.message_id === id);
  if (index === -1) return queue;
  return queue.items.length === 1 ? emptyQueue : {...queue, items:queue.items.toSpliced(index,1)};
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

type Control =
  | {type:"message_accepted"; seq:number; message:{source:{type:string}; message_id:string; content:QueueBlock[]}}
  | {type:"message_successor"; predecessor_id:string; successor_id:string}
  | {type:"message_claimed" | "message_discarded"; message_id:string}
  | {type:"inbox_paused" | "inbox_resumed"};

export function submitting(queue: InputQueue, id: string, preview: string): InputQueue {
  if (queue.items.some(item => item.message_id === id)) return queue;
  const item = {slot_id:id, slot_seq:0, message_id:id, accepted_control_seq:0, preview};
  return {...queue, items:[...queue.items, item]};
}

export function queueControl(queue: InputQueue, running: boolean, record: unknown): InputQueue {
  const event = record as Control | undefined;
  switch (event?.type) {
    case "message_accepted": {
      const message = event.message;
      // The first idle submit already has an optimistic transcript entry.
      if (message.source.type !== "human" || (!running && !queue.items.length)) return queue;
      const id = message.message_id;
      const index = queue.items.findIndex(row => row.message_id === id);
      const item = queue.items[index];
      const row = {
        slot_id:item?.slot_id ?? id, slot_seq:item?.slot_seq || event.seq,
        message_id:id, accepted_control_seq:event.seq,
        preview:item?.preview ?? blockLabel(message.content[0]!),
      };
      const items = index < 0 ? [...queue.items, row] : queue.items.with(index, row);
      // Controls arrive in order, but an earlier local submission may still be in flight.
      const position = index < 0 ? queue.items.length : index;
      if (items[position - 1]?.slot_seq === 0) items.sort((a,b) =>
        (a.slot_seq || Infinity) - (b.slot_seq || Infinity));
      return {...queue, items};
    }
    case "message_successor": {
      const index = queue.items.findIndex(row => row.message_id === event.predecessor_id);
      if (index < 0) return queue;
      // The immediately following acceptance supplies the new preview and cursor.
      const item = {...queue.items[index]!, message_id:event.successor_id, accepted_control_seq:0, preview:undefined};
      return {...queue, items:queue.items.with(index,item)};
    }
    case "message_claimed":
    case "message_discarded":
      return removeQueued(queue, event.message_id);
    case "inbox_paused":
    case "inbox_resumed":
      return queue.items.length ? {...queue, paused:event.type === "inbox_paused"} : queue;
    default:
      return queue;
  }
}
