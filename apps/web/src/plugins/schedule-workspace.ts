import { showConfirmation } from "../features/composer/confirmation.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import { selectStore } from "../kernel/store.ts";
import { openScheduleEditor, reminderCommand, type Reminder, type ReminderDelivery, type ScheduleGroup } from "./schedule-editor.ts";
import { SESSION_API, type WorkbenchController } from "../models/session-store.ts";
import { schedulePresets } from "./schedule-presets.ts";
import { icon } from "../primitives/icon.ts";
import { moveMenuFocus } from "../primitives/menu-navigation.ts";

type Filter = "active" | "paused" | "ended" | "all";
type Update = {kind: "page"; index: number; sessions: ScheduleGroup[]} | {kind: "complete"; pages: number};
type Entry = {group: ScheduleGroup; rule: Reminder; executing: boolean};
const api = `/api/v2/${SESSION_API}/session/`;

export function mountScheduleWorkspace(root: HTMLElement, controller: WorkbenchController, slots: SlotRegistry,
  navigation: HTMLElement | null, close: () => void,
  create: (prompt: string) => void, openSession: (id: string) => void,
  pickWorkspace: (picked: (id: string) => void) => HTMLDialogElement) {
  const {mux} = controller;
  const owner = selectStore(controller.store, state => state.canArchive);
  const doc = root.ownerDocument;
  const lifetime = new AbortController();
  function button(action: string, callback: () => void, style = "rsi-btn") {
    const element = doc.createElement("button");
    element.type = "button";
    element.className = style;
    element.dataset.action = action;
    element.addEventListener("click", callback, {signal: lifetime.signal});
    return element;
  }
  const pane = doc.createElement("div");
  pane.className = "rsi-schedule-list-pane";
  const column = doc.createElement("div");
  column.className = "rsi-schedule-column";
  const header = doc.createElement("header");
  const back = button("close-schedules", close, "rsi-btn-ghost");
  back.append(icon(doc, "back"));
  const title = doc.createElement("h1");
  title.id = "rsi-schedules-title";
  title.tabIndex = -1;
  const newGroup = doc.createElement("div");
  newGroup.className = "rsi-schedule-new";
  const ask = () => create(t("schedule.prompt"));
  const start = button("new-reminder", ask, "rsi-btn rsi-btn-primary");
  const options = doc.createElement("button");
  options.className = "rsi-btn rsi-btn-primary";
  options.dataset.action = "reminder-options";
  options.append(icon(doc, "chevron-down"));
  const menu = doc.createElement("div");
  menu.className = "rsi-schedule-options";
  menu.popover = "auto";
  options.popoverTargetElement = menu;
  const chat = button("chat-reminder", ask, "rsi-btn-ghost");
  const manual = button("manual-reminder", () => {
    menu.hidePopover();
    options.focus();
    showEditor();
  }, "rsi-btn-ghost");
  chat.autofocus = true;
  menu.onkeydown = moveMenuFocus;
  menu.append(chat, manual);
  menu.ontoggle = event => {
    if (event.newState !== "open") return;
    const rect = options.getBoundingClientRect();
    menu.style.top = rect.bottom + 4 + "px";
    menu.style.left = Math.max(8, rect.right - menu.offsetWidth) + "px";
  };
  newGroup.append(start, options, menu);
  if (navigation) header.append(navigation);
  header.append(title, newGroup, back);
  const filters = doc.createElement("div");
  filters.className = "rsi-schedule-filters";
  filters.setAttribute("role", "group");
  let filter: Filter = "active";
  const tabs = (["active", "paused", "ended", "all"] as const).map(value => {
    const tab = button("filter-" + value, () => {
      if (filter === value) return;
      filter = value;
      clearStatus.hidden = true;
      select(null);
      renderList();
    }, "rsi-btn-ghost");
    filters.append(tab);
    return {tab, value};
  });
  const searchTools = doc.createElement("div");
  searchTools.className = "rsi-schedule-search-tools";
  const field = doc.createElement("label");
  field.className = "rsi-list-search";
  const search = doc.createElement("input");
  search.type = "search";
  search.oninput = () => { clearStatus.hidden = true; select(null); renderList(); };
  field.append(icon(doc, "search"), search);
  searchTools.append(field);
  const notice = doc.createElement("p");
  notice.className = "rsi-schedule-empty";
  notice.setAttribute("role", "status");
  const retry = button("retry-schedules", () => {
    confirming.hidden = true;
    remove.hidden = false;
    observe();
    (selected ? name : search).focus();
  });
  const list = doc.createElement("ul");
  list.className = "rsi-schedule-rows";
  const suggestions = doc.createElement("div");
  const emptyBox = doc.createElement("div");
  emptyBox.className = "rsi-schedule-empty-box";
  const emptyGlyph = icon(doc, "reminders-empty");
  emptyGlyph.classList.add("rsi-schedule-empty-glyph");
  const setup = button("create-reminder", () => showEditor());
  const clear = button("clear-completed", confirmClear, "rsi-btn-ghost");
  const clearStatus = doc.createElement("p");
  clearStatus.setAttribute("role", "status");
  clearStatus.hidden = true;
  emptyBox.append(emptyGlyph, notice, setup);
  column.append(header, filters, searchTools, clear, clearStatus, emptyBox, retry, list, suggestions);
  pane.append(column);

  const detail = doc.createElement("section");
  detail.className = "rsi-schedule-detail";
  detail.id = "rsi-reminder-detail";
  const detailBar = doc.createElement("div");
  detailBar.className = "rsi-schedule-detail-bar";
  const detailTabs = doc.createElement("div");
  detailTabs.className = "rsi-schedule-detail-tabs";
  detailTabs.setAttribute("role", "tablist");
  const rulesTab = doc.createElement("button");
  rulesTab.type = "button";
  rulesTab.setAttribute("role", "tab");
  rulesTab.setAttribute("aria-selected", "true");
  const recordsTab = doc.createElement("button");
  recordsTab.type = "button";
  recordsTab.setAttribute("role", "tab");
  recordsTab.setAttribute("aria-selected", "false");
  detailTabs.append(rulesTab, recordsTab);
  const detailActions = doc.createElement("div");
  detailActions.className = "rsi-schedule-detail-actions";
  const detailBack = button("close-reminder", () => {
    const opener = selected?.row;
    select(null);
    if (opener) opener.focus(); else search.focus();
  }, "rsi-btn-ghost");
  detailBack.append(icon(doc, "close"));
  const name = doc.createElement("h2");
  name.id = "rsi-selected-reminder";
  name.tabIndex = -1;
  detail.setAttribute("aria-labelledby", name.id);
  const info = doc.createElement("p");
  const session = button("open-reminder-session", () => {
    if (selected) openSession(selected.entry.group.position.session_id);
  });
  const edit = button("edit-reminder", () => showEditor(selected?.entry));
  const toggle = button("toggle-reminder", () => void mutate("toggle"));
  const run = button("run-reminder", () => void mutate("run"));
  const remove = button("delete-reminder", () => {
    confirming.hidden = false;
    remove.hidden = true;
    cancel.focus();
  });
  detailActions.append(toggle, run, edit, remove, detailBack);
  detailBar.append(detailTabs, detailActions);
  const confirming = doc.createElement("div");
  const question = doc.createElement("p");
  const cancel = button("cancel-delete-reminder", () => {
    confirming.hidden = true;
    remove.hidden = false;
    remove.focus();
  });
  const confirm = button("confirm-delete-reminder", () => void mutate("delete"));
  confirming.append(question, cancel, confirm);
  detail.addEventListener("keydown", event => {
    if (event.key !== "Escape" || event.isComposing || event.defaultPrevented) return;
    event.preventDefault();
    if (!confirming.hidden) cancel.click(); else detailBack.click();
  });
  const feedback = doc.createElement("p");
  feedback.setAttribute("role", "status");
  const history = doc.createElement("details");
  history.className = "rsi-delivery-history";
  const historyTitle = doc.createElement("summary");
  const records = doc.createElement("ol");
  const historyStatus = doc.createElement("p");
  historyStatus.setAttribute("role", "status");
  const retryHistory = button("retry-history", () => void loadHistory());
  history.append(historyTitle, historyStatus, retryHistory, records);
  history.ontoggle = () => { if (history.open) void loadHistory(); };
  const detailBody = doc.createElement("div");
  detailBody.className = "rsi-schedule-detail-body";
  const rulesView = doc.createElement("div");
  rulesView.append(name, info, session, confirming, feedback);
  detailBody.append(rulesView, history);
  function setDetailTab(which: "rules" | "records") {
    const isRecords = which === "records";
    rulesTab.setAttribute("aria-selected", String(!isRecords));
    recordsTab.setAttribute("aria-selected", String(isRecords));
    rulesView.hidden = isRecords;
    if (isRecords) {
      history.hidden = false;
      history.open = true;
      void loadHistory();
    } else if (selected) {
      history.hidden = !selected.entry.rule.last_delivery;
    }
  }
  rulesTab.addEventListener("click", () => setDetailTab("rules"), {signal: lifetime.signal});
  recordsTab.addEventListener("click", () => setDetailTab("records"), {signal: lifetime.signal});
  detail.append(detailBar, detailBody);
  detail.hidden = confirming.hidden = true;
  root.replaceChildren(pane, detail);

  const pages: ScheduleGroup[][] = [];
  let stop: (() => void) | undefined;
  let ready = false;
  let failure = "";
  type Row = ReturnType<typeof makeRow>;
  let selected: Row | null = null;
  const pending = new Set<string>();
  let clearing = false;
  let canClear = false;
  let clearDialog: HTMLDialogElement | undefined;
  let historyRequest: AbortController | undefined;
  let lastShown: string | undefined;
  let date: Intl.DateTimeFormat;
  const units = new Map<string, Intl.NumberFormat>();

  let editor: ReturnType<typeof openScheduleEditor> | undefined;
  function showEditor(entry?: Entry) {
    const source = doc.activeElement;
    editor = openScheduleEditor(root, controller, entry
      ? {rule: entry.rule, session: entry.group.position.session_id}
      : {pages, slots, pickWorkspace, created() {
          filter = "active";
          search.value = "";
          select(null);
          renderList();
        }});
    editor.dialog.onclose = event => {
      (event.target as HTMLDialogElement).remove();
      editor = undefined;
      if (lifetime.signal.aborted) return;
      if (source instanceof HTMLElement && source.getClientRects().length) source.focus();
      else (selected ? name : search).focus();
    };
  }
  function summary({rule, executing, group}: Entry) {
    const status = executing ? "delivering" : rule.consumed ? "delivered" : !rule.active ? "paused"
      : group.archived ? "archived" : group.exhausted ? "exhausted" : "scheduled";
    const {recurrence} = rule;
    let cadence: string;
    if (recurrence.kind === "cron") cadence = recurrence.expression + " · " + recurrence.time_zone;
    else if (recurrence.kind === "once") cadence = t("schedule.once");
    else {
      const interval = recurrence.interval_ms;
      const [divisor, unit] = ([[86400000, "day"], [3600000, "hour"], [60000, "minute"],
        [1000, "second"], [1, "millisecond"]] as const).find(([n]) => interval % n === 0)!;
      let formatter = units.get(unit);
      if (!formatter) {
        formatter = new Intl.NumberFormat(localeStore.getSnapshot(), {style: "unit", unit, unitDisplay: "long"});
        units.set(unit, formatter);
      }
      cadence = t("schedule.every", {interval: formatter.format(interval / divisor)});
    }
    const parts = [t("tasks." + status), cadence];
    if (rule.new_session_interval_secs) parts.push(t("schedule.freshSummary"));
    if (!rule.consumed && !(rule.active && (group.archived || group.exhausted))) {
      const next = new Date(Math.max(rule.due_ms, rule.last_delivery?.available_ms ?? 0));
      if (Number.isFinite(next.getTime())) parts.push(t(rule.active ? "schedule.next" : "schedule.due", {date: date.format(next)}));
    }
    return parts.join(" · ");
  }
  function select(view: Row | null) {
    if (view === selected) return;
    selected?.row.removeAttribute("aria-current");
    selected = view;
    rulesTab.setAttribute("aria-selected", "true");
    recordsTab.setAttribute("aria-selected", "false");
    rulesView.hidden = false;
    history.open = false;
    resetHistory();
    detail.hidden = !view;
    confirming.hidden = true;
    remove.hidden = false;
    feedback.textContent = "";
    if (view) {
      view.row.setAttribute("aria-current", "true");
      showText(view);
    }
    syncActions();
  }
  function showText(view: Row) {
    name.textContent = view.entry.rule.prompt;
    info.textContent = view.metadata.textContent;
    const rule = view.entry.rule;
    session.textContent = t(rule.new_session_interval_secs ? "schedule.openSource" : "schedule.openSession");
    history.hidden = !rule.last_delivery;
    if (rule.last_delivery?.message_id !== lastShown) {
      resetHistory();
      lastShown = rule.last_delivery?.message_id;
      if (history.open) void loadHistory();
    }
  }
  function syncActions() {
    const before = selected && !ready ? session : list;
    if (retry.parentNode !== before.parentNode) before.before( retry);
    if (!offerPresetsRef && notice.parentNode !== before.parentNode) before.before(notice);
    else if (offerPresetsRef && notice.parentNode !== emptyBox) emptyBox.insertBefore(notice, setup);
    const author = owner.getSnapshot();
    options.hidden = !author;
    clear.hidden = !author || filter !== "ended" || !rows.size;
    clear.disabled = !ready || clearing || !canClear;
    manual.disabled = !ready;
    setup.hidden = !author || emptyGlyph.hasAttribute("hidden");
    emptyBox.hidden = emptyGlyph.hasAttribute("hidden") && (notice.parentNode !== emptyBox || notice.hidden);
    editor?.setAvailable(author && ready);
    if (!selected) return;
    const {group, executing, rule} = selected.entry;
    const busy = !ready || pending.has(selected.key) || (clearing && rule.consumed) ||
      (executing && !!rule.new_session_interval_secs);
    session.disabled = group.archived;
    edit.hidden = toggle.hidden = !author || rule.consumed;
    edit.disabled = busy;
    toggle.disabled = busy || !rule.active && group.exhausted;
    const label = t(rule.active ? "schedule.pause" : "schedule.resume");
    if (toggle.textContent !== label) toggle.textContent = label;
    run.disabled = busy || executing || group.archived;
    remove.disabled = confirm.disabled = busy;
  }
  function makeRow(key: string, entry: Entry) {
    const li = doc.createElement("li");
    li.dataset.key = key;
    const row = button("select-reminder", () => {
      select(view);
      name.focus();
    }, "rsi-schedule-row");
    row.setAttribute("aria-controls", detail.id);
    const content = doc.createElement("span");
    const label = doc.createElement("strong");
    const metadata = doc.createElement("small");
    content.append(label, metadata);
    row.append(icon(doc, "clock"), content);
    li.append(row);
    const view = {key, li, row, label, metadata, entry};
    return view;
  }
  let offerPresetsRef = false;
  const rows = new Map<string, Row>();
  function renderList(relabel = false) {
    for (const {tab, value} of tabs) tab.setAttribute("aria-pressed", String(value === filter));
    const needle = search.value.trim().toLocaleLowerCase();
    const focused = doc.activeElement;
    const hadRowFocus = list.contains(focused);
    const hadDetailFocus = detail.contains(focused);
    canClear = false;
    let cursor = list.firstElementChild;
    for (const page of pages) for (const group of page) for (const {rule, executing} of group.reminders) {
      const state = rule.consumed ? "ended" : rule.active ? "active" : "paused";
      if ((filter !== "all" && filter !== state) || (needle && !rule.prompt.toLocaleLowerCase().includes(needle))) continue;
      if (rule.consumed && !executing) canClear = true;
      const key = group.position.session_id + "\0" + rule.id;
      let view = rows.get(key);
      if (!view || view.entry.group !== group || relabel) {
        const entry = {group, rule, executing};
        if (!view) {
          view = makeRow(key, entry);
          rows.set(key, view);
        }
        view.entry = entry;
        view.label.textContent = rule.prompt;
        view.metadata.textContent = summary(entry);
        if (view === selected) showText(view);
      }
      if (view.li === cursor) cursor = cursor.nextElementSibling;
      else list.insertBefore(view.li, cursor);
    }
    while (cursor) {
      const next = cursor.nextElementSibling;
      rows.delete((cursor as HTMLLIElement).dataset.key!);
      cursor.remove();
      cursor = next;
    }
    if (selected && !selected.li.isConnected) select(null);
    if (hadRowFocus && doc.activeElement !== focused) {
      (focused instanceof HTMLElement && focused.isConnected ? focused : search).focus();
    } else if (hadDetailFocus && !selected) search.focus();
    list.setAttribute("aria-busy", String(!ready && !failure));
    notice.textContent = failure || (!ready ? t("files.loading") : list.childElementCount ? ""
      : needle ? t("composer.noMatches") : t("schedule.empty." + filter));
    notice.hidden = !notice.textContent;
    retry.hidden = !failure;
    const offerPresets = ready && !needle && !list.childElementCount && (filter === "active" || filter === "all");
    offerPresetsRef = offerPresets;
    emptyGlyph.toggleAttribute("hidden", !offerPresets);
    syncActions();
    notice.classList.toggle("rsi-schedule-empty", offerPresets);
    if (offerPresets && !suggestions.firstChild) suggestions.append(schedulePresets(doc, create, lifetime.signal));
    if (!offerPresets && suggestions.firstChild) suggestions.replaceChildren();
  }
  function resetHistory() {
    historyRequest?.abort();
    historyRequest = undefined;
    lastShown = undefined;
    records.replaceChildren();
    historyStatus.hidden = retryHistory.hidden = true;
  }
  async function loadHistory() {
    if (!selected || !lastShown || historyRequest || records.childElementCount) return;
    const {group, rule} = selected.entry;
    const source = group.position.session_id;
    const request = historyRequest = new AbortController();
    retryHistory.hidden = true;
    historyStatus.hidden = false;
    historyStatus.textContent = t("files.loading");
    try {
      const result = await mux.call<{deliveries: ReminderDelivery[]}>(api + "scheduled-task-history/1/read",
        {session_id: source, id: rule.id}, request.signal);
      if (request.signal.aborted) return;
      historyStatus.hidden = true;
      for (const delivery of result.deliveries) {
        const li = doc.createElement("li");
        const open = doc.createElement("button");
        open.type = "button";
        open.dataset.action = "open-delivery";
        open.onclick = () => openSession(delivery.target_session_id ?? source);
        const label = delivery.lifetime_round
          ? t("schedule.automatic") : t("schedule.manualRun");
        const stamp = date.format(delivery.delivered_ms);
        const time = doc.createElement("time");
        time.dateTime = new Date(delivery.delivered_ms).toISOString();
        time.textContent = stamp;
        open.setAttribute("aria-label", [t("schedule.openSession"), label, stamp].join(" · "));
        open.append(label, time, icon(doc, "open-external"));
        li.append(open);
        records.append(li);
      }
    } catch (error) {
      if (request.signal.aborted) return;
      retryHistory.hidden = false;
      historyStatus.textContent = error instanceof Error ? error.message : String(error);
    } finally {
      if (historyRequest === request) historyRequest = undefined;
    }
  }
  function confirmClear() {
    const groups = new Map<string, string[]>();
    let count = 0;
    for (const {entry} of rows.values()) {
      if (!entry.rule.consumed || entry.executing) continue;
      const source = entry.group.position.session_id;
      const ids = groups.get(source);
      if (ids) ids.push(entry.rule.id);
      else groups.set(source, [entry.rule.id]);
      count++;
    }
    if (!count) return;
    clearDialog = showConfirmation(doc, {
      action: "confirm-clear-completed", title: t("schedule.clearConfirm"), danger: true,
      message: t("schedule.clearHint", {count}), confirm: t("schedule.clear"),
    }, async confirmed => {
      clearDialog = undefined;
      if (!confirmed || !ready || !owner.getSnapshot() || lifetime.signal.aborted) return;
      clearing = true;
      clearStatus.hidden = true;
      syncActions();
      try {
        const deleted = await mux.call<number>(api + "delete-inactive-schedules/1/mutation",
          Array.from(groups, ([session_id, ids]) => ({session_id, ids})));
        clearStatus.textContent = t("schedule.cleared", {count: deleted});
      } catch {
        if (lifetime.signal.aborted) return;
        clearStatus.textContent = t("schedule.clearFailed");
        observe();
      } finally {
        clearing = false;
        clearStatus.hidden = false;
        if (!lifetime.signal.aborted) {
          syncActions();
          (clear.hidden ? search : clear).focus();
        }
      }
    });
  }
  function observe() {
    stop?.();
    ready = false;
    failure = "";
    renderList();
    const changes = new Map<number, ScheduleGroup[]>();
    function failed(message: string) {
      changes.clear();
      failure = message;
      ready = false;
      renderList();
    }
    try {
      stop = mux.subscribe<Update>(api + "scheduled-tasks-observe/5/stream", null, {
        onItem(update) {
          if (update.kind === "page") { changes.set(update.index, update.sessions); return; }
          for (const [index, groups] of changes) pages[index] = groups;
          changes.clear();
          pages.length = update.pages;
          ready = true;
          renderList();
        },
        onError: error => failed(error.message),
        onEnd: () => failed(t("schedule.disconnected")),
      });
    } catch (error) { failed(error instanceof Error ? error.message : String(error)); }
  }
  async function mutate(action: "delete" | "run" | "toggle") {
    if (!selected || !ready || pending.has(selected.key)) return;
    const {key, entry} = selected;
    pending.add(key);
    syncActions();
    try {
      if (action === "toggle") {
        const target = entry.group.position.session_id;
        const command = await reminderCommand(controller, target, {
          action:"edit", expected:entry.rule, active:!entry.rule.active,
        });
        await controller.dispatchSessionCommand(target, command);
        if (selected?.key === key) feedback.textContent = "";
        return;
      }
      const changed = await mux.call<boolean>(api + action + "-scheduled-task/1/mutation",
        {id: entry.rule.id, session_id: entry.group.position.session_id});
      if (selected?.key === key) {
        feedback.textContent = t(!changed ? "schedule.gone" : action === "delete" ? "schedule.deleted"
          : entry.rule.new_session_interval_secs ? "schedule.freshQueued" : "schedule.queued");
        confirming.hidden = true;
        remove.hidden = false;
      }
    } catch (error) {
      if (selected?.key === key) feedback.textContent = error instanceof Error ? error.message : String(error);
    } finally {
      pending.delete(key);
      if (selected?.key === key) syncActions();
    }
  }
  function localize() {
    date = new Intl.DateTimeFormat(localeStore.getSnapshot(), {year: "numeric", month: "short", day: "numeric",
      hour: "numeric", minute: "2-digit", timeZoneName: "short"});
    units.clear();
    suggestions.replaceChildren();
    title.textContent = t("tasks.schedules");
    back.setAttribute("aria-label", t("plugins.back"));
    start.replaceChildren(icon(doc, "plus-sm"), t("schedule.short"));
    start.title = t("schedule.chat");
    chat.replaceChildren(icon(doc, "new-chat"), t("schedule.chat"));
    start.setAttribute("aria-label", start.title);
    options.setAttribute("aria-label", t("schedule.options"));
    manual.replaceChildren(icon(doc, "sliders"), t("schedule.manual"));
    setup.textContent = t("schedule.new");
    edit.textContent = t("schedule.edit");
    rulesTab.textContent = t("schedule.rulesTab");
    recordsTab.textContent = t("schedule.recordsTab");
    filters.setAttribute("aria-label", t("schedule.filter"));
    for (const {tab, value} of tabs) tab.textContent = t("schedule." + value);
    search.placeholder = t("schedule.search");
    search.setAttribute("aria-label", search.placeholder);
    detailBack.setAttribute("aria-label", t("workspace.back"));
    historyTitle.textContent = t("schedule.history");
    clear.textContent = t("schedule.clear");
    run.textContent = t("schedule.run");
    remove.textContent = confirm.textContent = t("files.delete");
    cancel.textContent = t("common.cancel");
    question.textContent = t("schedule.confirm");
    retryHistory.textContent = retry.textContent = t("tasks.retry");
  }
  localize();
  observe();
  title.focus();
  const stopLocale = localeStore.subscribe(() => { localize(); resetHistory(); renderList(true); });
  const stopOwner = owner.subscribe(syncActions);
  return {dispose() { lifetime.abort(); historyRequest?.abort(); clearDialog?.close(); editor?.dialog.close(); stop?.(); stopLocale(); stopOwner(); root.replaceChildren(); }};
}
