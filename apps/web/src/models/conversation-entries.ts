import type { ConversationEntry as Entry } from "./session-store.ts";

const pageSize = 128;
type Page = readonly Entry[];
export type EntryList = Page | EntryPages;

// Fill from the right, so loading older rows can leave one short first page.
function pages(rows: Page): Page[] {
  const result = [];
  for (let end = rows.length; end > 0; end -= pageSize) {
    result.push(rows.slice(Math.max(0, end - pageSize), end));
  }
  return result.reverse();
}

export function transcript(rows: Page): EntryList {
  if (rows.length <= pageSize) return Object.isFrozen(rows) ? rows : Object.freeze(rows.slice());
  const chunks = pages(rows);
  const tail = chunks.pop()!;
  return new EntryPages(chunks, tail);
}

export function appendEntry(rows: EntryList, entry: Entry): EntryList {
  if (rows instanceof EntryPages) return rows.append(entry);
  if (rows.length === pageSize) return new EntryPages([rows], [entry]);
  return transcript(rows.concat(entry));
}

export function prependEntries(older: Page, rows: EntryList): EntryList {
  if (!older.length) return rows;
  return rows instanceof EntryPages ? rows.prepend(older) : transcript(older.concat(rows));
}

export function flatEntries(rows: EntryList): Page {
  return rows instanceof EntryPages ? rows.flatten() : rows;
}

export function sharedEntryCount(previous: EntryList, current: EntryList) {
  let count = previous instanceof EntryPages && current instanceof EntryPages
    ? previous.sharedHead(current) : 0;
  const limit = Math.min(previous.length, current.length);
  while (count < limit && previous.at(count) === current.at(count)) count++;
  return count;
}

// Completed pages and their directory are shared across successive appends.
// No snapshot points back to a prior snapshot or exposes a later append.
class EntryPages {
  readonly #head: readonly Page[];
  readonly #tail: Page;
  readonly #offset: number;
  #flat?: Entry[];
  readonly length: number;

  constructor(head: readonly Page[], tail: Page) {
    this.#head = head;
    this.#tail = tail;
    this.#offset = pageSize - head[0]!.length;
    this.length = head.length * pageSize - this.#offset + tail.length;
  }

  append(entry: Entry) {
    return this.#tail.length === pageSize
      ? new EntryPages([...this.#head, this.#tail], [entry])
      : new EntryPages(this.#head, this.#tail.concat(entry));
  }

  prepend(older: Page) {
    const first = this.#head[0]!;
    const head = this.#offset ? pages(older.concat(first)).concat(this.#head.slice(1))
      : pages(older).concat(this.#head);
    return new EntryPages(head, this.#tail);
  }

  at(index: number) {
    if (index < 0) index += this.length;
    if (index < 0 || index >= this.length) return undefined;
    const slot = index + this.#offset;
    const page = Math.floor(slot / pageSize);
    return (this.#head[page] ?? this.#tail)[page === 0 ? index : slot % pageSize];
  }

  with(index: number, value: Entry): EntryPages {
    const slot = index + this.#offset;
    const page = Math.floor(slot / pageSize);
    if (page === this.#head.length) return new EntryPages(this.#head, this.#tail.with(slot % pageSize, value));
    const changed = this.#head[page]!.with(page === 0 ? index : slot % pageSize, value);
    return new EntryPages(this.#head.with(page, changed), this.#tail);
  }

  find(matches: (entry: Entry) => boolean) {
    for (const entry of this) if (matches(entry)) return entry;
  }

  findLastIndex(matches: (entry: Entry) => boolean) {
    for (let i = this.length - 1; i >= 0; i--) if (matches(this.at(i)!)) return i;
    return -1;
  }

  *[Symbol.iterator]() {
    for (const page of this.#head) yield* page;
    yield* this.#tail;
  }

  flatten() {
    // Only trajectory and a mounted chat renderer need a contiguous array.
    if (this.#flat) return this.#flat;
    const rows: Entry[] = [];
    for (const page of this.#head) rows.push(...page);
    rows.push(...this.#tail);
    return this.#flat = Object.freeze(rows) as Entry[];
  }

  sharedHead(next: EntryPages) {
    if (this.#head === next.#head) return this.length - this.#tail.length;
    let count = 0;
    for (let i = 0; i < this.#head.length && this.#head[i] === next.#head[i]; i++) {
      count += this.#head[i]!.length;
    }
    return count;
  }
}
