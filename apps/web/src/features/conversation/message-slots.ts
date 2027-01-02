import type { SlotAuthorityHandle, SlotOutletController, SlotRegistry } from "../../kernel/slots.ts";
import { createSignal, type Signal } from "../../kernel/store.ts";
import type { SlotName } from "../../kernel/slot-catalog.ts";
import { mountFences } from "./markdown-fences.ts";
import type { MarkdownStream } from "../../plugins/markdown.ts";
import type { createToolDisclosure } from "./tool-output.ts";
import type { PresentedFilesView } from "./presented-files.ts";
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
  displayText?: string;
  stream?: MarkdownStream;
  needsMarkdown?: boolean;
  closing?: TurnTail;
  node?: ReturnType<typeof mountNode>;
  fences?: ReturnType<typeof mountFences>;
  tool?: ReturnType<typeof createToolDisclosure>;
  actions?: HTMLElement;
  bodyEl?: HTMLElement;
  renderedMode?: "chat" | "trajectory";
  gallery?: () => void;
  inlineImages?: ReturnType<typeof mountInlineImages>;
  userContent?: "native" | (() => void);
  stopFit?:()=>void;
  imageScope?: ReturnType<typeof import("./inline-images.ts").rowImages>;
  restoreMasks?: () => void;
  extra?: SlotOutletController;
  before?: SlotOutletController;
}

export function focusCopy(row: MessageRow) {
  const {entry, el} = row;
  let copy = row.actions?.querySelector<HTMLButtonElement>(".rsi-copy-message");
  if (!copy && entry.role === "assistant" && entry.turnId && !el.hasAttribute("data-intermediate-reply")) {
    copy = el.parentElement?.querySelector<HTMLButtonElement>(
      `:scope > [data-turn-tail="${CSS.escape(entry.turnId)}"] > .rsi-entry-actions > .rsi-copy-message`,
    );
  }
  (copy ?? el.closest<HTMLElement>(".rsi-transcript"))?.focus({preventScroll:true});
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
  row.stopFit?.();
  row.stopFit = undefined;
  const release = row.userContent;
  if (typeof release !== "function") return;
  row.userContent = undefined;
  release();
}

export function releaseGallery(row: MessageRow) {
  const release = row.gallery;
  if (!release) return;
  row.gallery = undefined;
  release();
}

function releaseFences(row: MessageRow) {
  if (!row.fences) return;
  if (row.stream) row.stream.fences = undefined;
  row.fences.reset();
  row.fences = undefined;
}

function releaseMarkdown(row: MessageRow) {
  releaseFences(row);
  row.inlineImages?.dispose();
  row.inlineImages = undefined;
}

function releaseNode(row: MessageRow, deferFocus = false): boolean {
  const focused = row.node?.dispose(deferFocus) ?? false;
  row.node = undefined;
  return focused;
}

export function releaseMessage(row: MessageRow) {
  row.imageScope?.dispose();
  row.imageScope = undefined;
  releaseNode(row);
  releaseMarkdown(row);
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

function mountNode(
  row: MessageRow,
  owner: SlotAuthorityHandle,
  conceal: (body: HTMLElement) => void,
  restore: (row: MessageRow) => void,
) {
  const body = row.bodyEl!;
  const kind = row.entry.role === "user" ? "user" : "assistant-step";
  const host = body.ownerDocument.createElement("div");
  let changes: Signal<ConversationEntry> | undefined;
  const outlet = owner.mountOutlet(host, {
    entryKey:kind, instanceId:owner.name + ":" + row.entry.id,
    props(valid) {
      changes = undefined;
      return {
        kind,
        get entry() { return valid() ? row.entry : null; },
        get text() { return valid() ? row.displayText ?? row.entry.text : ""; },
        subscribe(listener: () => void) {
          if (!valid()) return () => {};
          return (changes ??= createSignal(row.entry)).subscribe(listener);
        },
      };
    },
    onSelection(selected, focused) {
      if (selected && !host.parentNode) {
        focused ||= body.contains(body.ownerDocument.activeElement);
        if (kind === "user") {
          conceal(body);
          releaseUser(row);
          row.userContent = undefined;
          row.restoreMasks = undefined;
        } else {
          releaseMarkdown(row);
          row.stream = undefined;
          row.needsMarkdown = true;
        }
        body.replaceChildren(host);
      } else if (!selected && host.parentNode) {
        changes = undefined;
        host.remove();
        restore(row);
      }
      if (focused) focusCopy(row);
    },
  });
  return {
    body, active:() => !!host.parentNode,
    update() {
      try { changes?.set(row.entry); }
      catch { outlet.rejectCurrent(); }
    },
    dispose(deferFocus = false) {
      const focused = host.contains(body.ownerDocument.activeElement);
      outlet.dispose();
      host.remove();
      if (focused && !deferFocus) focusCopy(row);
      return focused;
    },
  };
}

function mountInlineImages(body: HTMLElement, owner: SlotAuthorityHandle, open: (src: string, alt: string) => void) {
  let mounted: Map<HTMLButtonElement, SlotOutletController> | undefined;

  function add(image: HTMLImageElement) {
    const button = image.parentElement;
    if (!(button instanceof HTMLButtonElement) || !button.classList.contains("rsi-md-image-btn") || mounted?.has(button)) return;
    const host = body.ownerDocument.createElement("span");
    let restore = button === body.ownerDocument.activeElement;
    button.before(host);
    const outlet = owner.mountOutlet(host, {
      overlay:true, fallback:button,
      props:valid => ({
        images:[{name:image.alt, src:image.src}], align:"start",
        openImage(index:number) { if (index === 0 && valid()) open(image.src, image.alt); },
      }),
      onSelection:(winner, focused) => {
        if (!restore && !focused) return;
        restore = false;
        if (!winner) return button.focus({preventScroll:true});
        const layer = winner.lastElementChild as HTMLElement;
        const control = layer.querySelector<HTMLElement>("button, a, [tabindex]");
        if (!control) layer.tabIndex = -1;
        (control ?? layer).focus({preventScroll:true});
      },
    });
    (mounted ??= new Map()).set(button, outlet);
  }

  function loaded(event: Event) {
    if (event.target instanceof HTMLImageElement) add(event.target);
  }

  for (const image of body.querySelectorAll<HTMLImageElement>(".rsi-md-image-btn > img")) {
    if (image.complete && image.naturalWidth) add(image);
  }
  body.addEventListener("load", loaded, true);
  function release(button: HTMLButtonElement, outlet: SlotOutletController) {
    const host = outlet.element;
    const focused = host.contains(body.ownerDocument.activeElement);
    outlet.dispose();
    host.replaceWith(button);
    if (focused) button.focus({preventScroll:true});
  }
  return {
    body,
    prune() {
      if (!mounted?.size) return;
      for (const [button, outlet] of mounted) {
        if (body.contains(outlet.element)) continue;
        mounted.delete(button);
        release(button, outlet);
      }
    },
    dispose() {
      body.removeEventListener("load", loaded, true);
      if (mounted) for (const [button, outlet] of mounted) release(button, outlet);
    },
  };
}

export function createMessageSlots(
  registry: SlotRegistry,
  handles: Readonly<Partial<Record<SlotName, SlotAuthorityHandle>>>,
  rows: ReadonlyMap<string, MessageRow>,
  options: {
    refreshTurns(): void;
    openFile(path: string): void;
    openImage(src: string, alt: string): void;
    transcript: HTMLElement;
    renderUser(row: MessageRow, factory: boolean): void;
    renderAssistant(row: MessageRow): void;
    conceal(body: HTMLElement): void;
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
  const assistant = watch("conversation.chat.assistant-actions", options.refreshTurns);
  const decoration = watch("conversation.chat.user.before");
  const hasRenderers = () => !!(user() || decoration());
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

  function refreshMarkdown() {
    if (mode === "chat") refresh();
  }
  const fenceOwner = watch("conversation.chat.markdown.fence", refreshMarkdown);
  const imageOwner = watch("conversation.chat.message.images", refreshMarkdown);
  function updateMarkdown(row: MessageRow) {
    const native = mode === "chat" && row.renderedMode === "chat" && !row.entry.imported;
    const images = native && imageOwner();
    if (row.inlineImages && (!images || row.inlineImages.body !== row.bodyEl)) {
      row.inlineImages.dispose();
      row.inlineImages = undefined;
    }
    if (images && row.bodyEl) {
      if (row.inlineImages) row.inlineImages.prune();
      else row.inlineImages = mountInlineImages(row.bodyEl, images, options.openImage);
    }
    const owner = native && fenceOwner();
    if (row.fences && (!owner || row.fences.body !== row.bodyEl)) releaseFences(row);
    if (!owner || !row.bodyEl) return;
    if (!row.fences) {
      row.fences = mountFences(row.bodyEl, owner, row);
      if (row.stream) row.stream.fences = row.fences;
    } else if (!row.stream) row.fences.finish();
  }

  const nodeName = "conversation.chat.node";
  const nodeHandle = handles[nodeName];
  let userNode = false;
  let assistantNode = false;
  function nodeChanged() {
    const entries = registry.contributionsFor(nodeName);
    const u = entries.some(item => item.key === "user");
    const a = entries.some(item => item.key === "assistant-step");
    if (u === userNode && a === assistantNode) return;
    userNode = u;
    assistantNode = a;
    refreshMarkdown();
  }
  nodeChanged();
  stops.push(registry.subscribe(nodeName, nodeChanged));

  function nativeBody(row: MessageRow) {
    if (row.entry.role === "user") updateUser(row);
    else {
      if (row.needsMarkdown) {
        if (row.entry.streaming) releaseFences(row);
        options.renderAssistant(row);
        if (row.fences && row.fences.body === row.bodyEl) row.fences.mount();
      }
      updateMarkdown(row);
    }
  }

  function renderBody(row: MessageRow) {
    const {role, imported, previewOnly} = row.entry;
    if (!row.bodyEl || (role !== "user" && role !== "assistant")) return;
    const custom = (role === "user" ? userNode : assistantNode) && !imported && !previewOnly
      && row.renderedMode === "chat" && nodeHandle;
    const focusAfterRestore =
      row.node && (!custom || row.node.body !== row.bodyEl) ? releaseNode(row, true) : false;
    if (custom) {
      if (mode !== "chat") {
        if (focusAfterRestore) focusCopy(row);
        return;
      }
      if (row.node) row.node.update();
      else row.node = mountNode(row, custom, options.conceal, nativeBody);
      if (row.node.active()) {
        if (focusAfterRestore) focusCopy(row);
        return;
      }
    }
    nativeBody(row);
    if (focusAfterRestore) focusCopy(row);
  }

  const turnControls = watch("conversation.chat.turnTail", options.refreshTurns);
  const mounted = new Map<HTMLElement, {
    tail: TurnTail; outlet?: SlotOutletController; extra?: SlotOutletController; files?: PresentedFilesView;
  }>();

  const deliveries = watch("deliverables.file.actions", () => {
    if (mode === "chat") for (const {files} of mounted.values()) files?.show(deliveries());
  });

  function releaseTurn(row: HTMLElement) {
    const old = mounted.get(row);
    if (!old) return;
    mounted.delete(row);
    old.files?.show();
    for (const outlet of [old.outlet, old.extra]) {
      if (!outlet) continue;
      const host = outlet.element;
      const focused = host.contains(host.ownerDocument.activeElement);
      outlet.dispose();
      host.remove();
      if (focused) focusTurn(row);
    }
  }

  function focusTurn(row: HTMLElement) {
    const copy = row.querySelector<HTMLElement>(".rsi-copy-message, .rsi-turn-changes");
    (copy ?? options.transcript).focus({preventScroll:true});
  }

  function renderTurn(row: HTMLElement, actions: HTMLElement | undefined, tail?: TurnTail, files?: PresentedFilesView) {
    if (!tail?.seq && !files && !mounted.size) return;
    const previous = mounted.get(row);
    const handle = tail?.seq && turnControls();
    const contribution = tail?.answer && assistant();
    if (previous && tail && previous.tail.turnId === tail.turnId && (!handle || previous.tail.sessionNumber === tail.sessionNumber)
        && previous.tail.seq === tail.seq && previous.files === files
        && !!previous.outlet === !!handle && !!previous.extra === !!contribution
        && (!previous.outlet || previous.outlet.element.parentNode === actions)
        && (!previous.extra || previous.extra.element.parentNode === actions)) return;
    if (previous) releaseTurn(row);
    if (!actions || !tail || (!handle && !files && !contribution)) return;
    if (mode === "chat") files?.show(deliveries());
    let extra:SlotOutletController | undefined;
    if (contribution && tail.answer) {
      const host = row.ownerDocument.createElement("div");
      host.dataset.slot = contribution.name;
      actions.insertBefore(host, actions.querySelector(":scope > time, :scope > .rsi-entry-readings"));
      extra = contribution.mountOutlet(host, {
        visible:mode === "chat", instanceId:contribution.name + ":" + tail.answer.id,
        props:{messageId:tail.answer.id}, focusOnRemoval:() => focusTurn(row),
      });
    }
    if (!handle) {
      mounted.set(row,{tail,extra,files});
      return;
    }
    const host = row.ownerDocument.createElement("div");
    host.dataset.slot = handle.name;
    actions.prepend(host);
    const outlet = handle.mountOutlet(host, {
      visible:mode === "chat", instanceId:handle.name + ":" + tail.turnId,
      props:valid => ({
        turn:{id:tail.turnId,number:tail.sessionNumber}, seq:tail.seq,
        openFile(path: string) { if (valid()) options.openFile(path); },
      }),
      focusOnRemoval:() => focusTurn(row),
    });
    mounted.set(row,{tail,outlet,extra,files});
  }

  function update(row: MessageRow) {
    const {entry, actions, el} = row;
    if (entry.role !== "user" || !actions || !entry.factSeq || entry.imported || entry.streaming || !row.turnNumber) {
      clearActions(row);
      return;
    }
    const extra = user();
    const before = decoration();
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
        (mode === "trajectory" && row.el.querySelector(".rsi-record-toggle")?.getAttribute("aria-expanded") !== "true")) {
      return releaseGallery(row);
    }
    const owner = handles[site];
    if (owner && !row.gallery) options.renderImages(row, owner);
  }

  function refresh() {
    const visible = mode === "chat";
    const imageSlotActive = Boolean(handles["conversation.chat.user.images"] || handles["conversation.trajectory.images"]);
    for (const row of rows.values()) {
      if (!row.el.parentNode) continue;
      if (
        !visible &&
        !row.tool &&
        !row.reasoning &&
        !row.node &&
        typeof row.userContent !== "function" &&
        !row.fences &&
        !row.inlineImages &&
        !row.gallery &&
        !row.extra &&
        !row.before &&
        !(row.entry.files && imageSlotActive)
      ) {
        continue;
      }
      row.tool?.setMounted(!!mode);
      row.reasoning?.setChat(visible);
      if (visible) renderBody(row);
      else {
        releaseNode(row);
        releaseUser(row);
        releaseMarkdown(row);
      }
      if (row.entry.files) updateImages(row);
      if (visible && enabled) update(row);
      else clearActions(row);
    }
  }
  return {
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
      for (const {outlet,extra,files} of mounted.values()) {
        outlet?.show(visible);
        extra?.show(visible);
        files?.show(visible ? deliveries() : undefined);
      }
      refresh();
    },
    render(row: MessageRow) {
      const visible = mode === "chat";
      row.reasoning?.setChat(visible);
      renderBody(row);
      if (row.entry.files) updateImages(row);
      if (enabled && visible) update(row);
    },
    dispose() {
      for (const stop of stops) stop();
    },
  };
}
