import type { SlotAuthorityHandle, SlotOutletController, SlotRegistry } from "../../kernel/slots.ts";
import type { SlotName } from "../../kernel/slot-catalog.ts";
import { mountFences } from "./markdown-fences.ts";
import type { MarkdownStream } from "../../plugins/markdown.ts";
import type { createToolDisclosure } from "./tool-output.ts";
import type { TurnTail } from "./process-folding.ts";
import type { ConversationEntry } from "../../models/session-store.ts";

export interface MessageRow {
  el: HTMLElement;
  entry: ConversationEntry;
  turnNumber?: number;
  reasoning?: {
    details: HTMLDetailsElement;
    update(): void;
    release(): void;
    setChat(active: boolean): void;
  };
  stream?: MarkdownStream;
  fences?: ReturnType<typeof mountFences>;
  tool?: ReturnType<typeof createToolDisclosure>;
  actions?: HTMLElement;
  bodyEl?: HTMLElement;
  renderedMode?: "chat" | "trajectory";
  gallery?: SlotOutletController;
  userContent?: "native" | (() => void);
  restoreMasks?: () => void;
  extra?: SlotOutletController;
  before?: SlotOutletController;
}

export function focusCopy(row: MessageRow) {
  row.actions?.querySelector<HTMLButtonElement>(".rsi-copy-message")?.focus({preventScroll:true});
}

function remove(row: MessageRow, key: "extra" | "before") {
  const mounted = row[key];
  if (!mounted) return;
  row[key] = undefined;
  const host = mounted.element;
  const focused = host.contains(host.ownerDocument.activeElement);
  mounted.dispose();
  host.remove();
  if (focused) focusCopy(row);
}

export function releaseUser(row: MessageRow) {
  const release = row.userContent;
  if (typeof release !== "function") return;
  row.userContent = undefined;
  release();
}

export function releaseGallery(row: MessageRow) {
  const mounted = row.gallery;
  if (!mounted) return;
  row.gallery = undefined;
  mounted.dispose();
  mounted.element.remove();
}

function releaseFences(row: MessageRow) {
  if (!row.fences) return;
  if (row.stream) row.stream.fences = undefined;
  row.fences.reset();
  row.fences = undefined;
}

export function releaseMessage(row: MessageRow) {
  releaseFences(row);
  row.tool?.setMounted(false);
  releaseGallery(row);
  releaseUser(row);
  row.reasoning?.setChat(false);
  clearActions(row);
}

function clearActions(row: MessageRow) {
  remove(row, "extra");
  remove(row, "before");
}

export function createMessageSlots(
  registry: SlotRegistry,
  handles: Readonly<Partial<Record<SlotName, SlotAuthorityHandle>>>,
  rows: ReadonlyMap<string, MessageRow>,
  options: {
    finalReply(entry: ConversationEntry, turnNumber: number): boolean;
    refreshTurns(): void;
    openFile(path: string): void;
    transcript: HTMLElement;
    renderUser(row: MessageRow, factory: boolean): void;
    renderImages(row: MessageRow, handle: SlotAuthorityHandle): void;
  },
) {
  let mode: MessageRow["renderedMode"];
  const stops: (() => void)[] = [];
  const watch = (name: SlotName, change?: () => void) => {
    const handle = handles[name];
    let present = !!registry.contributionsFor(name).length;
    stops.push(registry.subscribe(name, () => {
      const next = !!registry.contributionsFor(name).length;
      if (present === next) return;
      present = next;
      if (change) return change();
      enabled = hasRenderers();
      if (mode === "chat") refresh();
    }));
    return () => present ? handle : undefined;
  };
  const user = watch("conversation.chat.user-actions");
  const assistant = watch("conversation.chat.assistant-actions");
  const decoration = watch("conversation.chat.user.before");
  const hasRenderers = () => !!(user() || assistant() || decoration());
  let enabled = hasRenderers();

  const content = "conversation.chat.user.content";
  const text = "conversation.user.text";
  const nodes = watch("conversation.user.text.node", changed);
  const custom = () => !!nodes() || registry.hasFactoryOverride(content) || registry.hasFactoryOverride(text);
  let useFactory = custom();
  function changed() {
    const next = custom();
    if (next === useFactory) return;
    useFactory = next;
    if (mode === "chat") refresh();
  }
  stops.push(registry.subscribeFactory(content, changed), registry.subscribeFactory(text, changed));

  function updateUser(row: MessageRow) {
    const factory = useFactory && !row.entry.imported && row.renderedMode === "chat";
    if (factory && mode !== "chat") return;
    if (!row.bodyEl || (factory ? typeof row.userContent === "function" : row.userContent === "native")) return;
    options.renderUser(row, factory);
  }

  const fenceOwner = watch("conversation.chat.markdown.fence", () => {
    if (mode === "chat") refresh();
  });
  function updateFences(row: MessageRow) {
    const owner = mode === "chat" && row.renderedMode === "chat" && !row.entry.imported && fenceOwner();
    if (row.fences && (!owner || row.fences.body !== row.bodyEl)) releaseFences(row);
    if (!owner || !row.bodyEl) return;
    if (!row.fences) {
      row.fences = mountFences(row.bodyEl, owner, row.stream?.open);
      if (row.stream) row.stream.fences = row.fences;
    } else if (!row.stream) row.fences.update(false);
  }

  const turnControls = watch("conversation.chat.turnTail", options.refreshTurns);
  const mounted = new Map<HTMLElement, {tail: TurnTail; outlet: SlotOutletController}>();

  function releaseTurn(row: HTMLElement) {
    const old = mounted.get(row);
    if (!old) return;
    mounted.delete(row);
    const host = old.outlet.element;
    const focused = host.contains(host.ownerDocument.activeElement);
    old.outlet.dispose();
    host.remove();
    if (focused) focusTurn(row);
  }

  function focusTurn(row: HTMLElement) {
    const copy = row.querySelector<HTMLElement>(".rsi-copy-message, .rsi-turn-changes");
    (copy ?? options.transcript).focus({preventScroll:true});
  }

  function renderTurn(row: HTMLElement, actions: HTMLElement | undefined, tail?: TurnTail) {
    if (!tail?.seq && !mounted.size) return;
    const previous = mounted.get(row);
    if (previous && tail && previous.tail.turnId === tail.turnId && previous.tail.turnNumber === tail.turnNumber
        && previous.tail.seq === tail.seq && previous.outlet.element.parentNode === actions) return;
    if (previous) releaseTurn(row);
    if (!actions || !tail?.seq) return;
    const handle = turnControls();
    if (!handle) return;
    const host = row.ownerDocument.createElement("div");
    host.dataset.slot = handle.name;
    actions.prepend(host);
    const outlet = handle.mountOutlet(host, {
      visible:mode === "chat", instanceId:handle.name + ":" + tail.turnId,
      props:valid => ({
        turn:{id:tail.turnId,number:tail.turnNumber}, seq:tail.seq,
        openFile(path: string) { if (valid()) options.openFile(path); },
      }),
      focusOnRemoval:() => focusTurn(row),
    });
    mounted.set(row,{tail,outlet});
  }

  function update(row: MessageRow) {
    const {entry, actions, el} = row;
    if (!actions || !entry.factSeq || entry.imported || entry.streaming || !row.turnNumber) {
      clearActions(row);
      return;
    }
    const author = entry.role === "user";
    let extra = author ? user() : assistant();
    if (extra && !author && !options.finalReply(entry, row.turnNumber)) extra = undefined;
    const before = author && decoration();
    if (!extra || row.extra?.element.parentNode !== actions) {
      remove(row, "extra");
      if (extra) {
        const host = el.ownerDocument.createElement("div");
        host.dataset.slot = extra.name;
        actions.append(host);
        row.extra = extra.mountOutlet(host, {
          instanceId:extra.name + ":" + entry.id,
          props:{messageId:entry.id}, focusOnRemoval:() => focusCopy(row),
        });
      }
    }
    if (!before || row.before?.element.parentNode !== el) {
      remove(row, "before");
      if (before) {
        const host = el.ownerDocument.createElement("div");
        host.dataset.slot = before.name;
        el.prepend(host);
        row.before = before.mountOutlet(host, {
          instanceId:before.name + ":" + entry.id, props:{kind:"user", source:"human"},
          onSelection:(_, hadFocus) => { if (hadFocus) focusCopy(row); },
        });
      }
    }
  }
  function updateImages(row: MessageRow) {
    if (!row.entry.files || !row.bodyEl) return;
    const site = mode === "chat" ? "conversation.chat.user.images" : "conversation.trajectory.images";
    if (!mode || mode !== row.renderedMode ||
        (mode === "trajectory" && row.el.firstElementChild?.getAttribute("aria-expanded") !== "true")) {
      return releaseGallery(row);
    }
    const owner = handles[site];
    if (owner && !row.gallery) options.renderImages(row, owner);
  }

  function refresh() {
    const visible = mode === "chat";
    for (const row of rows.values()) {
      if (!row.el.parentNode) continue;
      row.tool?.setMounted(!!mode);
      row.reasoning?.setChat(visible);
      if (row.entry.role === "assistant") updateFences(row);
      if (row.entry.role === "user") {
        if (visible) updateUser(row);
        else releaseUser(row);
        updateImages(row);
      }
      if (visible && enabled) update(row);
      else clearActions(row);
    }
  }
  return {
    hasTurnControls: () => !!turnControls(),
    renderTurn,
    releaseTurn,
    clearTurns() {
      for (const row of mounted.keys()) releaseTurn(row);
    },
    updateImages,
    show(next?: MessageRow["renderedMode"]) {
      if (mode === next) return;
      mode = next;
      const visible = mode === "chat";
      for (const {outlet} of mounted.values()) outlet.show(visible);
      refresh();
    },
    render(row: MessageRow) {
      const visible = mode === "chat";
      row.reasoning?.setChat(visible);
      if (row.entry.role === "assistant") updateFences(row);
      if (row.entry.role === "user") {
        updateUser(row);
        updateImages(row);
      }
      if (enabled && visible) update(row);
    },
    dispose() {
      for (const stop of stops) stop();
    },
  };
}
