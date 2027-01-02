import {fitUserBubble} from "./user-bubble-fit.ts";
import {rowImages} from "./inline-images.ts";
import type { ChatDockTab, createDockStore } from "../../kernel/dockkit.ts";
import { t } from "../../kernel/i18n.ts";
import type { SlotAuthorityHandle, SlotRegistry } from "../../kernel/slots.ts";
import type { AgentLocation, Subagent, SubagentCatalog } from "../../models/session-observations.ts";
import { isPublished, type ConversationEntry, type SessionViewController, type WorkbenchController } from "../../models/session-store.ts";
import { modelDisplayName, modelRouteKey, type ModelRefWire } from "../../models/setup-store.ts";
import { createSearchableModelPicker } from "../composer/model-selection.ts";
import { icon } from "../../primitives/icon.ts";
import { attachmentThumbnail, createAttachmentRow, installFilePaste } from "../../plugins/attachment-row.ts";
import { createInteractionCards, focusInteraction, interactionTakesComposer } from "../../plugins/interaction-cards.ts";
import { renderSafeMarkdown } from "../../plugins/markdown.ts";
import type { AppendClock } from "../../plugins/message-clock.ts";
import { messageFeedbackActions } from "../../plugins/message-feedback.ts";
import { hasUnsettled } from "../../models/input-queue.ts";
import { createInputQueue } from "../../plugins/input-queue.ts";
import { inboxRows } from "./inbox-rows.ts";
import { createUserText } from "../secret-mask/user-message.ts";
import { agentBreadcrumb } from "./session-activity.ts";
import { createUsageControls } from "./usage-controls.ts";
import { assembleConversationTurns, entryDisplayText, projectFoldedChatItems, type TurnTail } from "./process-folding.ts";
import { syncTurnOutcome, workDisclosures } from "./work-disclosure.ts";
import { renderNotice } from "./recorded-notice.ts";
import { createToolDisclosure } from "./tool-output.ts";
import { copyButton } from "../../primitives/copy-button.ts";
import { stopButton, syncStopPermission } from "./running-status.ts";
import type { createArchiveAction } from "../../plugins/archive-session.ts";

type ArchiveComposer = ReturnType<typeof createArchiveAction>["bindArchiveComposer"];

type Readings = ReturnType<typeof createUsageControls>;

function action(doc: Document, label: string, glyph?: Parameters<typeof icon>[1]) {
  const button = doc.createElement("button");
  button.type = "button";
  button.className = "rsi-btn-ghost";
  if (glyph) {
    button.setAttribute("aria-label", button.title = label);
    button.append(icon(doc, glyph));
  } else button.textContent = label;
  return button;
}

function mountComposer(doc: Document, controller: WorkbenchController, view: SessionViewController,
  statistics:Readings, bindArchive: ArchiveComposer) {
  const {draft} = view.store.getSnapshot();
  const form = doc.createElement("form");
  form.className = "rsi-child-composer";
  const card = doc.createElement("div");
  card.className = "rsi-child-composer-card";
  const input = doc.createElement("textarea");
  const delegated = !!view.parentSessionId;
  input.placeholder = t(delegated ? "childChat.prompt" : "sideChat.prompt");
  input.setAttribute("aria-label", input.placeholder);
  input.rows = 1;
  input.value = draft.text;
  const pickerInput = doc.createElement("input");
  pickerInput.type = "file";
  pickerInput.multiple = true;
  pickerInput.hidden = true;
  const attachments = createAttachmentRow(view, input);
  const plus = action(doc, t("composer.command.file"), "add");
  plus.className = "rsi-composer-icon rsi-child-plus";
  plus.onclick = () => pickerInput.click();
  const available = () => !input.readOnly && form.isConnected && !form.closest("[hidden], [inert]");
  installFilePaste(input, controller, available, view);
  pickerInput.onchange = () => {
    if (available()) {
      if (pickerInput.files) view.attachFiles(pickerInput.files);
      input.focus();
    }
    pickerInput.value = "";
  };
  const model = action(doc, "");
  model.classList.add("rsi-child-model-trigger");
  const modelText = doc.createElement("span");
  model.append(icon(doc, "models"), modelText, icon(doc, "chevron-down"));
  model.setAttribute("aria-expanded", "false");
  const menu = doc.createElement("div");
  menu.className = "rsi-model-menu rsi-child-model-menu";
  menu.popover = "auto";
  model.popoverTargetElement = menu;
  const defaultModel = t(delegated ? "childChat.model" : "sideChat.model");
  const reset = action(doc, defaultModel);
  reset.onclick = () => choose(null);
  menu.append(reset);
  const cancel = stopButton(doc);
  const submit = action(doc, t("composer.send"), "arrow-up");
  submit.type = "submit";
  submit.className = "rsi-composer-icon rsi-send";
  const right = doc.createElement("div");
  right.className = "rsi-child-composer-right";
  right.append(cancel, submit);
  const actions = doc.createElement("div");
  actions.className = "rsi-child-composer-bar";
  actions.append(plus, pickerInput, model, menu, right);
  card.append(attachments.element, input, actions);
  form.append(card, statistics.dock);
  const renderArchive = bindArchive(card, input);
  function syncArchive() {
    const {archivedBy} = view.store.getSnapshot();
    renderArchive(archivedBy, controller.hostOwner.getSnapshot() === true);
    updateSubmit();
  }
  function syncStop() {
    syncStopPermission(cancel, controller.hostOwner.getSnapshot());
  }

  let terminal: string | null | undefined;
  let reading: AbortController | undefined;
  let meter: Awaited<ReturnType<typeof view.readMetrics>> | undefined;
  function showReadings() {
    statistics.update(view.targetSessionId, meter?.summary ?? null,
      controller.preferences.displayStore.getSnapshot().performance_usage);
  }
  function pause() {
    if (picker) menu.hidePopover();
    if (reading) {
      reading.abort();
      reading = undefined;
      terminal = undefined;
    }
  }
  function refreshMeter() {
    const {lastTerminalTurn,activeSessionRunning} = view.store.getSnapshot();
    const settled = lastTerminalTurn ?? null;
    if (activeSessionRunning || form.hidden || terminal === settled) return;
    reading?.abort();
    terminal = settled;
    const request = reading = new AbortController();
    void view.readMetrics(request.signal).then(result => {
      if (request.signal.aborted) return;
      reading = undefined;
      meter = result;
      showReadings();
      showModel();
    });
  }

  let picker: ReturnType<typeof createSearchableModelPicker> | undefined;
  let {configuredModels, modelDisplayNames} = controller.setup.store.getSnapshot();
  function updateSubmit() {
    const {files, uploading} = draft.media.getSnapshot();
    submit.disabled = !!view.store.getSnapshot().archivedBy || !!draft.submitting || !!uploading || !files.every(isPublished) ||
      (!files.length && !/\S/.test(draft.text));
  }
  function showModel() {
    const choice = draft.messageModel ?? meter?.model;
    modelText.textContent = choice
      ? modelDisplayName(modelDisplayNames, choice) : t(delegated ? "childChat.modelShort" : "sideChat.modelShort");
    model.title = choice ? modelRouteKey(choice) : defaultModel;
  }
  function render() {
    const busy = !!draft.submitting;
    input.readOnly = model.disabled = plus.disabled = busy;
    if (input.value !== draft.text) input.value = draft.text;
    showModel();
    reset.hidden = !draft.messageModel;
    model.hidden = !configuredModels.length && reset.hidden;
    if (picker) {
      if (model.hidden || busy) menu.hidePopover();
      else {
        picker.update(configuredModels, draft.messageModel, modelDisplayNames);
        if (picker.container.hidden) reset.focus();
      }
    }
    updateSubmit();
  }
  function syncModels() {
    const next = controller.setup.store.getSnapshot();
    if (configuredModels === next.configuredModels && modelDisplayNames === next.modelDisplayNames) return;
    ({configuredModels, modelDisplayNames} = next);
    render();
  }
  function syncCommand() {
    if (input.readOnly !== !!draft.submitting) render();
    const stopped = !view.runningTurn;
    if (cancel.hidden !== stopped) cancel.hidden = stopped;
  }
  cancel.onclick = async () => {
    if (cancel.ariaDisabled === "true") return;
    cancel.disabled = true;
    try { await view.stop(); }
    catch (error) { view.setError(error); }
    finally { cancel.disabled = false; }
  };
  function choose(ref: ModelRefWire | null) {
    draft.messageModel = ref;
    menu.hidePopover();
    render();
    (model.hidden ? input : model).focus();
  }
  menu.addEventListener("beforetoggle", event => {
    model.setAttribute("aria-expanded", String(event.newState === "open"));
    if (event.newState === "closed") {
      picker?.dispose();
      picker = undefined;
      return;
    }
    picker = createSearchableModelPicker({
      doc, id: "rsi-side-model-" + view.targetSessionId,
      onSelect: choose,
    });
    picker.update(configuredModels, draft.messageModel, modelDisplayNames);
    menu.prepend(picker.container);
  });
  menu.addEventListener("toggle", event => {
    if (event.newState !== "open" || !picker) return;
    if (picker.container.hidden) reset.focus();
    else picker.focusInitial();
  });
  input.oninput = () => {
    draft.text = input.value;
    updateSubmit();
  };
  form.onkeydown = event => {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "Escape" && picker) {
      event.preventDefault();
      event.stopPropagation();
      menu.hidePopover();
      model.focus();
    } else if (event.target === input && event.key === "Enter" && !event.shiftKey &&
      (event.ctrlKey || event.metaKey || controller.preferences.store.getSnapshot().web.submit_key === "enter")) {
      event.preventDefault();
      if (!submit.disabled) form.requestSubmit();
    }
  };
  form.onsubmit = event => {
    event.preventDefault();
    if (submit.disabled || !form.isConnected) return;
    input.focus();
    void view.send();
  };
  function takeOver(active:boolean, header:HTMLElement) {
    if (form.hidden === active) return;
    if (active) {
      pause();
      statistics.release(form);
      header.append(cancel);
    } else right.prepend(cancel);
    form.hidden = active;
  }
  const queue = createInputQueue(doc, view.mux, region => {
    form.before(region);
    return () => region.remove();
  }, () => input.focus(), (target, text) => controller.rescueSideQueueDraft(target, text));
  view.onQueueDraft = render;
  const unwatchMedia = draft.media.subscribe(() => { attachments.update(); updateSubmit(); });
  showReadings();
  syncStop();
  render();
  return {form, input, queue, takeOver, syncCommand, syncModels, syncStop, syncArchive, refreshMeter, showReadings, pause, dispose() {
    view.onQueueDraft = undefined;
    queue.dispose();
    reading?.abort();
    statistics.release(form);
    unwatchMedia();
    attachments.dispose();
    if (picker) menu.hidePopover();
    if (form.hidden) cancel.remove();
    form.remove();
  }};
}

function openChatIds(tabs:readonly ChatDockTab[]) {
  const ids = new Set<string>();
  for (const tab of tabs) ids.add(tab.id);
  return ids;
}

function mountHistory(
  host: HTMLElement, controller: WorkbenchController, view: SessionViewController, slots: SlotRegistry,
  owner: SlotAuthorityHandle | undefined, quote: (text: string) => void,
  dock: ReturnType<typeof createDockStore>, bindArchive: ArchiveComposer, appendClock: AppendClock,
  close: () => void, switchTo: (location:AgentLocation, next:Subagent) => void,
) {
  const doc = host.ownerDocument;
  const copy = (text: string) => controller.desktopBridge?.copyText(text) ?? navigator.clipboard.writeText(text);
  const region = doc.createElement("section");
  region.className = "rsi-child-chat";
  region.dataset.sidebarChat = view.targetSessionId;
  region.setAttribute("aria-label", t(view.parentSessionId ? "childChat.title" : "sideChat.title"));
  const earlier = action(doc, t("childChat.earlier"));
  earlier.setAttribute("aria-label", earlier.title = t("history.earlier"));
  earlier.className = "rsi-btn";
  earlier.onclick = () => {
    setFollow(undefined);
    if (doc.activeElement === earlier) body.focus({preventScroll:true});
    void view.loadEarlierHistory();
  };
  const refresh = action(doc, t("tasks.refresh"), "refresh-sm");
  refresh.onclick = () => void view.refresh();
  const header = doc.createElement("div");
  header.className = "rsi-child-history-actions";
  let trail: HTMLElement | undefined;
  let siblings: Subagent[] | undefined;
  header.append(earlier, refresh);
  const body = doc.createElement("div");
  body.className = "rsi-child-history";
  body.tabIndex = -1;
  const scroll = doc.createElement("ol");
  scroll.className = "rsi-child-messages";
  scroll.setAttribute("role", "list");
  const live = doc.createElement("div");
  live.className = "rsi-child-live";
  const reply = doc.createTextNode("");
  live.append(reply);
  const notice = doc.createElement("p");
  notice.setAttribute("role", "status");
  notice.hidden = true;
  const interactions = doc.createElement("div");
  interactions.className = "rsi-side-interactions";
  interactions.hidden = true;
  const cards = createInteractionCards(interactions, view, slots, plan => dock.openDocument(plan,{split:true}));
  const readOnly = doc.createElement("div");
  readOnly.className = "rsi-subagent-readonly";
  readOnly.setAttribute("role","status");
  readOnly.textContent = t("childChat.readOnly");
  const statistics = createUsageControls(doc, "side");
  region.append(header, body, notice, interactions, readOnly, statistics.popup);
  host.append(region);
  const userText = createUserText();
  const {render: renderUser, conceal} = userText;
  const admitting = inboxRows(live, "before", userText, controller);
  const steering = inboxRows(live, "after", userText, controller);
  let visible: boolean | undefined;
  let pending: Map<ConversationEntry, ReturnType<typeof createToolDisclosure>> | undefined;
  function mountPending(mounted: boolean) {
    if (pending) for (const tool of pending.values()) tool.setMounted(mounted);
  }
  const props = (valid: () => boolean) => {
    mountPending(false);
    statistics.release(scroll, body);
    conceal();
    return {
      childSessionId: view.targetSessionId,
      placeHistory(element: HTMLElement) {
        if (!valid()) return;
        element.append(scroll, live);
        const {inbox} = view.store.getSnapshot();
        admitting(inbox.admitting, true);
        steering(inbox.steering, true);
        mountPending(!!visible);
      },
    };
  };
  const focusOnRemoval = () => (header.hidden || refresh.disabled ? body : refresh).focus({preventScroll:true});
  const mountFallback = (element: HTMLElement) =>
    slots.mountFactory("conversation.content", element, props, {focusOnRemoval});
  const outlet = owner?.mountOutlet(body, {
    props, mountFallback, onSelection(_layer, restore) { if (restore) focusOnRemoval(); },
  });
  const release = outlet ? () => outlet.dispose() : mountFallback(body);
  const disclosures = new Map<string, number | boolean>();
  const tools = new Map<HTMLElement, ReturnType<typeof createToolDisclosure>>();
  let composer: ReturnType<typeof mountComposer> | undefined;
  // Keep the last requested offset. A scroll event for that offset can arrive
  // after the next streamed line has already changed the scroll height.
  let followOffset: number | undefined;
  function setFollow(offset: number | undefined) {
    if (offset === followOffset) return;
    // Native scroll anchoring during reflow can look like the reader scrolled up.
    body.style.overflowAnchor = offset === undefined ? "" : "none";
    followOffset = offset;
  }
  setFollow(0);
  body.onscroll = () => {
    const top = body.scrollTop;
    if (followOffset !== undefined && Math.abs(top - followOffset) <= 4) return;
    const height = body.clientHeight;
    if (height) setFollow(body.scrollHeight - height <= top + 4 ? top : undefined);
  };
  const size = new ResizeObserver(() => {
    if (followOffset === undefined) return;
    const height = body.clientHeight;
    if (!height) return;
    followOffset = body.scrollHeight - height;
    body.scrollTop = followOffset;
  });
  size.observe(body);
  size.observe(scroll);
  size.observe(live);
  let preferences = controller.preferences.displayStore.getSnapshot();
  let previous: ReturnType<typeof view.store.getSnapshot> | undefined;
  type ChatRow = {entry?:ConversationEntry; row:HTMLElement; tail?:TurnTail; outcome?:HTMLElement; failure?:HTMLElement};
  let rows = new Map<string, ChatRow>();
  const releaseRows = new Map<HTMLElement,()=>void>();
  let stopImages: (() => void) | undefined;

  function releaseImages(expired: ReadonlySet<string>) {
    for (const image of scroll.querySelectorAll<HTMLImageElement>(".rsi-attachment-thumb img")) {
      if (!expired.has(image.src)) continue;
      const thumb = image.parentElement!;
      const gallery = thumb.parentElement!;
      if (thumb === doc.activeElement) {
        const copy = gallery.parentElement!.querySelector<HTMLButtonElement>(".rsi-copy-message");
        (copy ?? body).focus({preventScroll:true});
      }
      thumb.remove();
      if (!gallery.childElementCount) gallery.remove();
    }
  }

  function rowFor(entry: ConversationEntry, reasoning: boolean, inherited: boolean, sourceTitle?:string) {
    const row = doc.createElement("li");
    if (entry.notice) renderNotice(row, entry, inherited ? undefined : view);
    else if (entry.role === "tool") {
      const tool = createToolDisclosure(doc, entry, {copy, sourceTitle, view:inherited ? undefined : view});
      row.append(tool.root);
      tool.setMounted(true);
      tools.set(row, tool);
    } else {
      row.className = "rsi-entry-" + entry.role;
      row.setAttribute("aria-label", t("trajectory." + entry.role));
      if (reasoning && entry.reasoning) {
        const text = doc.createElement("div");
        text.className = "rsi-entry-reasoning";
        renderSafeMarkdown(text, entry.reasoning);
        row.append(text);
      }
      const content = doc.createElement("div");
      content.className = "rsi-entry-body";
      if (entry.role === "user") {
        renderUser(content,entry.text);
        const stop = fitUserBubble(content,entry.text);
        if (stop) releaseRows.set(row,stop);
      } else if (!inherited && !entry.imported && entry.text.includes("![")) {
        const images = rowImages(view);
        releaseRows.set(row,images.dispose);
        renderSafeMarkdown(content,entry.text,copy,{image:images.image,open:()=>{}});
      } else renderSafeMarkdown(content, entry.text);
      let gallery: HTMLElement | undefined;
      for (const file of entry.files ?? []) {
        const url = controller.getAttachmentPreviewUrl(file.id);
        if (!url) continue;
        if (!gallery) {
          stopImages ??= controller.onAttachmentPreviewRelease(releaseImages);
          gallery = doc.createElement("div");
          gallery.className = "rsi-message-images";
          row.append(gallery);
        }
        gallery.append(attachmentThumbnail(doc, url, file.name));
      }
      row.append(content);
      if (!entry.text || (entry.role === "assistant" && !inherited && !entry.imported)) return row;
      const actions = doc.createElement("div");
      actions.className = "rsi-entry-actions";
      actions.append(copyButton(doc, "message", () => entry.text, copy));
      if (entry.role === "assistant") {
        appendQuote(actions,entry);
      }
      appendClock(actions, entry.timestampMs);
      row.append(actions);
    }
    return row;
  }

  function appendQuote(actions:HTMLElement, entry:ConversationEntry) {
    const button = action(doc, t("childChat.quote"), "share");
    button.className = "rsi-message-action rsi-quote-answer";
    button.onclick = () => { if (button.isConnected) quote(entry.text); };
    actions.append(button);
  }

  const disclosure = workDisclosures(doc, disclosures, renderHistory, id => view.usage.result(id), appendClock, view);

  function renderHistory() {
    const {entries, inheritedEntries, activeSessionRunning} = view.store.getSnapshot();
    const pref = preferences;
    const turns = assembleConversationTurns(entries, previous?.entries, false, false);
    const detailed = pref.performance_usage === "detailed";
    const projection = projectFoldedChatItems(turns, {
      viewMode:pref.transcript_view, collapseTiming:pref.collapse_timing, foldedReplies:pref.folded_replies,
    }, disclosures, {
      lastTurnRunning:activeSessionRunning, earlierTurns:view.earlierTurns, turnControls:true,
      usageVersion:detailed ? view.usage.version : undefined,
      turnUsage:detailed ? id => view.usage.complete(id) : undefined,
    });
    const next: typeof rows = new Map();
    function retain(key:string, record:ChatRow, tail?:TurnTail) {
      const {row,tail:previous} = record;
      if (tail?.answer !== previous?.answer || tail?.tokens !== previous?.tokens || tail?.sessionNumber !== previous?.sessionNumber) {
        if (previous) {
          statistics.release(row, body);
          record.failure?.remove();
          row.querySelector(".rsi-entry-actions")?.remove();
        }
        if (tail) {
          const actions = doc.createElement("div");
          actions.className = "rsi-entry-actions";
          const {answer} = tail;
          if (answer?.text) {
            actions.append(copyButton(doc, "message", () => answer.text, copy));
            const editor = view.writable && view.feedbackFor(answer);
            if (editor) actions.append(...messageFeedbackActions(region, controller, editor));
            appendQuote(actions,answer);
            appendClock(actions, answer.timestampMs);
          }
          statistics.appendTurnControls(actions,tail);
          row.append(actions);
          record.failure = syncTurnOutcome(actions, undefined, view.usage.result(tail.turnId), "footer");
          if (!actions.childElementCount) actions.remove();
        }
        record.tail = tail;
      }
      next.set(key, record);
    }
    function message(entry:ConversationEntry, reasoning = false, inherited = false, tail?:TurnTail, outcome?:"before"|"after", sourceTitle?:string) {
      const key = sourceTitle ? "source:" + entry.id : reasoning && entry.reasoning ? "reason:" + entry.id : entry.id;
      const old = rows.get(key);
      const record:ChatRow = old?.entry === entry ? old : {entry, row:rowFor(entry, reasoning, inherited,sourceTitle)};
      if (outcome || record.outcome) {
        const result = outcome && entry.turnId ? view.usage.result(entry.turnId) : undefined;
        record.outcome = syncTurnOutcome(record.row, record.outcome, result, outcome);
      }
      retain(key, record, tail);
    }
    for (const entry of inheritedEntries) message(entry, false, true);
    for (const item of projection) {
      if (item.kind === "entry") message(item.entry, item.showReasoning, false, item.tail, item.outcome, entryDisplayText(item));
      else if (item.kind === "turn-tail") {
        let record = rows.get(item.key);
        if (!record) {
          record = {row:doc.createElement("li")};
          record.row.className = "rsi-child-turn-tail";
        }
        retain(item.key, record, item.tail);
      }
      else if (item.kind === "turn-trigger" || item.kind === "turn-fold" || item.kind === "step-fold" || item.kind === "tool-fold") {
        let record = rows.get(item.key);
        const fold = disclosure(item, record?.row.firstElementChild as HTMLElement | undefined);
        if (!record) {
          record = {row:doc.createElement("li")};
          if (item.kind !== "turn-trigger") record.row.className = "rsi-child-fold-item";
        }
        if (fold !== record.row.firstElementChild) record.row.replaceChildren(fold);
        retain(item.key, record);
      }
    }
    for (const [key,{row}] of rows) if (next.get(key)?.row !== row) {
      statistics.release(row, body);
      conceal(row);
      tools.get(row)?.setMounted(false);
      tools.delete(row);
      releaseRows.get(row)?.();
      releaseRows.delete(row);
      row.remove();
    }
    // Remove retired steps before placing rows so unchanged replies keep their selections.
    let before = scroll.firstElementChild;
    for (const {row} of next.values()) {
      if (row === before) before = row.nextElementSibling;
      else scroll.insertBefore(row, before);
    }
    rows = next;
  }
  function updateHeader() {
    const hide = !!view.parentSessionId && (!trail || trail.hidden) && earlier.hidden && !view.store.getSnapshot().lastError;
    if (header.hidden === hide) return;
    const restore = hide && header.contains(doc.activeElement);
    header.hidden = hide;
    if (restore) body.focus({preventScroll:true});
  }
  function dismissLineage() {
    trail?.querySelector<HTMLElement>(":popover-open")?.hidePopover();
  }
  function syncTabs(ids:ReadonlySet<string>) {
    if (!trail || !siblings) return;
    const covered = siblings.length <= ids.size && siblings.every(sibling => ids.has(sibling.sessionId));
    if (covered !== trail.hidden) {
      if (covered) {
        if (trail.contains(doc.activeElement)) body.focus({preventScroll:true});
        dismissLineage();
      }
      trail.hidden = covered;
      updateHeader();
    }
  }
  function updateLineage(location:AgentLocation | undefined) {
    trail?.remove();
    trail = undefined;
    siblings = undefined;
    if (!location) return;
    const {tree,root} = location;
    if (tree.size === 1) {
      siblings = tree.get(root);
      if (!siblings?.[1]) return;
    }
    trail = agentBreadcrumb(doc, location, close, next => switchTo(location,next));
    header.prepend(trail);
    const tabs = dock.store.getSnapshot().chatTabs;
    if (siblings && siblings.length <= tabs.length) syncTabs(openChatIds(tabs));
  }
  let cursor: ConversationEntry["textCursor"];
  function renderLive(entries: readonly ConversationEntry[]) {
    let text = "";
    let nextCursor: typeof cursor;
    let next: typeof pending;
    for (const entry of entries) {
      if (entry.role === "tool") {
        let tool = pending?.get(entry);
        if (!tool) {
          tool = createToolDisclosure(doc, entry, {copy, view});
          tool.setMounted(!!visible && body.contains(live));
        }
        (next ??= new Map()).set(entry, tool);
      } else {
        const value = entry.text || entry.reasoning;
        if (!value) continue;
        nextCursor = text ? undefined : entry.text ? entry.textCursor : entry.reasoningCursor;
        text = text ? text + "\n" + value : value;
      }
    }
    if (nextCursor && nextCursor === cursor) {
      const suffix = text.slice(reply.length);
      if (suffix) reply.appendData(suffix);
    } else if (reply.data !== text) reply.data = text;
    cursor = nextCursor;
    if (pending) for (const [entry, tool] of pending) {
      if (next?.has(entry)) continue;
      if (tool.root.contains(doc.activeElement)) body.focus({preventScroll:true});
      tool.setMounted(false);
      tool.root.remove();
    }
    if (next) {
      let before = live.firstElementChild;
      for (const {root:element} of next.values()) {
        if (element === before) before = before.nextElementSibling;
        else live.insertBefore(element, before);
      }
    }
    pending = next;
  }
  function render(revealing = false) {
    // An eager tab still prepares its first history page.
    if (!visible && previous?.historyLoaded) return;
    const snap = view.store.getSnapshot();
    const display = controller.preferences.displayStore.getSnapshot();
    const displayChanged = display !== preferences;
    preferences = display;
    const {historyLoaded, loadingEarlierHistory, entries, liveEntries, lastError} = snap;
    const changed = entries !== previous?.entries || snap.inheritedEntries !== previous.inheritedEntries ||
      snap.activeSessionRunning !== previous.activeSessionRunning;
    // A hidden pane can receive both earlier and later messages before reveal.
    const anchor = previous?.loadingEarlierHistory && previous.earlierHistoryBefore !== snap.earlierHistoryBefore &&
      followOffset === undefined ? scroll.firstElementChild : null;
    const top = anchor?.getBoundingClientRect().top ?? 0;
    if (changed || displayChanged) renderHistory();
    if (displayChanged) composer?.showReadings();
    if (liveEntries !== previous?.liveEntries) renderLive(liveEntries);
    if (snap.inbox !== previous?.inbox) {
      admitting(snap.inbox.admitting);
      steering(snap.inbox.steering);
    }
    const promptChanged = snap.questions !== previous?.questions || snap.responseApproval !== previous?.responseApproval;
    const answering = promptChanged && composer?.form.hidden && interactions.contains(doc.activeElement);
    if (snap.approvals !== previous?.approvals || promptChanged) cards.render();
    const lineageChanged = snap.lineage !== previous?.lineage;
    if (lineageChanged) updateLineage(snap.lineage);
    if (lineageChanged || historyLoaded !== previous?.historyLoaded ||
        snap.earlierHistoryBefore !== previous?.earlierHistoryBefore ||
        lastError !== previous?.lastError || loadingEarlierHistory !== previous?.loadingEarlierHistory) {
      earlier.hidden = snap.earlierHistoryBefore === null;
      earlier.disabled = loadingEarlierHistory;
      refresh.disabled = !historyLoaded && !lastError;
      updateHeader();
    }
    const writable = view.writable;
    const modeChanged = historyLoaded !== previous?.historyLoaded || writable !== !!composer;
    if (modeChanged) {
      readOnly.hidden = !historyLoaded || writable;
      if (writable) {
        composer = mountComposer(doc, controller, view, statistics, bindArchive);
        region.append(composer.form);
      } else {
        composer?.dispose();
        composer = undefined;
      }
    }
    if (revealing) composer?.syncModels();
    composer?.syncCommand();
    if (composer && (snap.archivedBy !== previous?.archivedBy || modeChanged)) {
      composer.syncArchive();
    }
    if (composer && (modeChanged || snap.inbox !== previous?.inbox || snap.archivedBy !== previous?.archivedBy)) {
      composer.queue.render(snap, !!snap.archivedBy);
    }
    if (composer && (promptChanged || modeChanged)) {
      const asking = interactionTakesComposer(snap);
      const editing = composer.form.contains(doc.activeElement);
      composer.takeOver(asking,header);
      if (asking && editing) focusInteraction(interactions);
      else if (!asking && answering) composer.input.focus({preventScroll:true});
    }
    if (visible && (revealing || promptChanged || snap.lastTerminalTurn !== previous?.lastTerminalTurn ||
        snap.activeSessionRunning !== previous?.activeSessionRunning || historyLoaded !== previous?.historyLoaded)) {
      composer?.refreshMeter();
    }
    const message = lastError ?? (historyLoaded && !rows.size && !liveEntries.length && !hasUnsettled(snap.inbox) ? t("childChat.empty") : "");
    if (notice.textContent !== message) {
      notice.textContent = message;
      notice.hidden = !message;
    }
    if (anchor?.isConnected) body.scrollTop += anchor.getBoundingClientRect().top - top;
    previous = snap;
  }
  const unsubscribe = view.store.subscribe(render);
  const unsubscribeDisplay = controller.preferences.displayStore.subscribe(render);
  const unsubscribeSetup = controller.setup.store.subscribe(() => {
    if (visible) composer?.syncModels();
  });
  const unsubscribeOwner = controller.hostOwner.subscribe(() => {
    composer?.syncStop();
    if (view.store.getSnapshot().archivedBy) composer?.syncArchive();
    cards.render(true);
  });
  function setVisible(shown: boolean) {
    if (visible === shown) return;
    view.setLiveVisible(shown);
    visible = shown;
    if (!previous || shown) render(shown);
    if (pending) mountPending(shown && body.contains(live));
    cards.setVisible(shown);
    if (!shown) {
      dismissLineage();
      conceal();
      statistics.release(region);
      composer?.pause();
    }
  }
  return {syncTabs, setVisible, focus() {
    const switcher = trail && !trail.hidden && trail.querySelector<HTMLButtonElement>(".rsi-agent-switcher");
    (switcher || body).focus({preventScroll:true});
  }, dispose() {
    unsubscribe();
    unsubscribeDisplay();
    unsubscribeSetup();
    unsubscribeOwner();
    stopImages?.();
    size.disconnect();
    composer?.dispose();
    composer = undefined;
    cards.dispose();
    mountPending(false);
    for (const tool of tools.values()) tool.setMounted(false);
    for (const release of releaseRows.values()) release();
    statistics.dispose();
    conceal();
    release();
    region.remove();
  }};
}

export function createSideChat(
  controller: WorkbenchController, slots: SlotRegistry, dock: ReturnType<typeof createDockStore>,
  owner: SlotAuthorityHandle | undefined, quote: (text: string) => void,
  bindArchive: ArchiveComposer, appendClock: AppendClock,
) {
  const records = new Map<string, {
    view: SessionViewController;
    focus?: () => void;
    syncTabs?: (ids: ReadonlySet<string>) => void;
  }>();
  const retained = new Set<string>();
  function open(
    parent: string | undefined, target: string | Subagent, label: string, tree?: SubagentCatalog["byParent"],
    options?: { split?: boolean; replace?: string },
  ) {
    if (parent && controller.store.getSnapshot().activeSessionId !== parent) return;
    const agent = typeof target === "string" ? undefined : target;
    const id = typeof target === "string" ? target : target.sessionId;
    if (!records.has(id)) records.set(id, {view:controller.openSessionView(parent,target,close,tree)});
    const tab = {id, parentId:parent, title:label, readOnly:agent && !agent.continuable};
    if (options?.replace) {
      dock.switchChatTab(options.replace,tab);
      records.get(id)?.focus?.();
    } else dock.openChatTab(tab, options);
  }
  function openSession(id:string, label:string, options?:{split?:boolean}) {
    open(undefined, id, label, undefined, options);
  }
  function release(id:string) {
    retained.delete(id);
    records.get(id)?.view.dispose();
    records.delete(id);
  }
  function close(id?: string) {
    if (id) {
      release(id);
      dock.closeChatTabs(id);
    } else {
      for (const {view} of records.values()) view.dispose();
      records.clear();
      retained.clear();
      dock.closeChatTabs();
    }
  }
  function mountPane(host: HTMLElement, id: string) {
    retained.delete(id);
    const primary = controller.store.getSnapshot().activeSessionId;
    if (!records.has(id)) {
      const tab = dock.store.getSnapshot().chatTabs.find(item => item.id === id);
      if (!tab) return;
      records.set(id, {view: controller.openSessionView(tab.parentId, id, close)});
    }
    const record = records.get(id)!;
    const {view} = record;
    const history = mountHistory(host, controller, view, slots, owner, quote, dock, bindArchive, appendClock,
      () => close(id), ({root,tree}, sibling) =>
        open(root, sibling, sibling.taskName || sibling.sessionId, tree, {replace:id}));
    record.focus = history.focus;
    record.syncTabs = history.syncTabs;
    return {setVisible: history.setVisible, dispose() {
      delete record.focus;
      delete record.syncTabs;
      history.dispose();
      if (records.get(id)?.view !== view) return;
      if (primary === controller.store.getSnapshot().activeSessionId) release(id);
      else {
        view.setLiveVisible(false);
        retained.add(id);
        if (retained.size > 6) release(retained.values().next().value!);
      }
    }};
  }
  function syncTabs(previous: readonly ChatDockTab[]) {
    if (!records.size) return;
    const ids = openChatIds(dock.store.getSnapshot().chatTabs);
    for (const tab of previous) if (!ids.has(tab.id)) release(tab.id);
    for (const record of records.values()) record.syncTabs?.(ids);
  }
  return {open, openSession, close, mountPane, syncTabs};
}
