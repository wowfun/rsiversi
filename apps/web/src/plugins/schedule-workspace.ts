import { localeStore, t } from "../kernel/i18n.ts";
import type { MuxClient } from "../kernel/mux-client.ts";
import { SESSION_API } from "../models/session-store.ts";
import { schedulePresets } from "./schedule-presets.ts";
import { icon } from "../primitives/icon.ts";

type Filter = "active" | "paused" | "ended" | "all";
type Rule = {
  id: string;
  prompt: string;
  active: boolean;
  consumed: boolean;
  due_ms: number;
  recurrence: {kind: "once"} | {kind: "every"; interval_ms: number} |
    {kind: "cron"; expression: string; time_zone: string};
};
type Group = {position: {session_id: string}; archived: boolean; exhausted: boolean;
  reminders: {rule: Rule; executing: boolean}[]};
type Update = {kind: "page"; index: number; sessions: Group[]} | {kind: "complete"; pages: number};
type Entry = {group: Group; rule: Rule; executing: boolean};
const api = `/api/v2/${SESSION_API}/session/`;

export function mountScheduleWorkspace(root: HTMLElement, mux: MuxClient, navigation: HTMLButtonElement, close: () => void,
  create: (prompt: string) => void, openSession: (id: string) => void) {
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
  const start = button("new-reminder", () => create(t("schedule.prompt")));
  header.append(navigation, back, title, start);
  const filters = doc.createElement("div");
  filters.className = "rsi-schedule-filters";
  filters.setAttribute("role", "group");
  let filter: Filter = "active";
  const tabs = (["active", "paused", "ended", "all"] as const).map(value => {
    const tab = button("filter-" + value, () => {
      if (filter === value) return;
      filter = value;
      select(null);
      renderList();
    }, "rsi-btn-ghost");
    filters.append(tab);
    return {tab, value};
  });
  const field = doc.createElement("label");
  field.className = "rsi-schedule-search";
  const search = doc.createElement("input");
  search.type = "search";
  search.oninput = () => { select(null); renderList(); };
  field.append(icon(doc, "search"), search);
  const notice = doc.createElement("p");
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
  const emptyGlyph = icon(doc, "reminders-empty");
  emptyGlyph.classList.add("rsi-schedule-empty-glyph");
  column.append(header, filters, field, emptyGlyph, notice, retry, list, suggestions);
  pane.append(column);

  const detail = doc.createElement("section");
  detail.className = "rsi-schedule-detail";
  detail.id = "rsi-reminder-detail";
  const detailBack = button("close-reminder", () => {
    const opener = selected?.row;
    select(null);
    if (opener) opener.focus(); else search.focus();
  }, "rsi-btn-ghost");
  detailBack.append(icon(doc, "back"));
  const name = doc.createElement("h2");
  name.id = "rsi-selected-reminder";
  name.tabIndex = -1;
  detail.setAttribute("aria-labelledby", name.id);
  const info = doc.createElement("p");
  const session = button("open-reminder-session", () => {
    if (selected) openSession(selected.entry.group.position.session_id);
  });
  const run = button("run-reminder", () => void mutate("run"));
  const remove = button("delete-reminder", () => {
    confirming.hidden = false;
    remove.hidden = true;
    cancel.focus();
  });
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
  detail.append(detailBack, name, info, session, run, remove, confirming, feedback);
  detail.hidden = confirming.hidden = true;
  root.replaceChildren(pane, detail);

  const pages: Group[][] = [];
  let stop: (() => void) | undefined;
  let ready = false;
  let failure = "";
  type Row = ReturnType<typeof makeRow>;
  let selected: Row | null = null;
  const pending = new Set<string>();
  let date: Intl.DateTimeFormat;
  const units = new Map<string, Intl.NumberFormat>();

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
    if (rule.active && !group.archived && !group.exhausted) {
      const next = new Date(rule.due_ms);
      if (Number.isFinite(next.getTime())) parts.push(t("schedule.next", {date: date.format(next)}));
    }
    return parts.join(" · ");
  }
  function select(view: Row | null) {
    if (view === selected) return;
    selected?.row.removeAttribute("aria-current");
    selected = view;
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
  }
  function syncActions() {
    const before = selected && !ready ? session : list;
    if (retry.parentNode !== before.parentNode) before.before(notice, retry);
    if (!selected) return;
    const {group, executing} = selected.entry;
    const busy = !ready || pending.has(selected.key);
    session.disabled = group.archived;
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
  const rows = new Map<string, Row>();
  function renderList(relabel = false) {
    for (const {tab, value} of tabs) tab.setAttribute("aria-pressed", String(value === filter));
    const needle = search.value.trim().toLocaleLowerCase();
    const focused = doc.activeElement;
    const hadRowFocus = list.contains(focused);
    const hadDetailFocus = detail.contains(focused);
    let cursor = list.firstElementChild;
    for (const page of pages) for (const group of page) for (const {rule, executing} of group.reminders) {
      const state = rule.consumed ? "ended" : rule.active ? "active" : "paused";
      if ((filter !== "all" && filter !== state) || (needle && !rule.prompt.toLocaleLowerCase().includes(needle))) continue;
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
    else syncActions();
    if (hadRowFocus && doc.activeElement !== focused) {
      (focused instanceof HTMLElement && focused.isConnected ? focused : search).focus();
    } else if (hadDetailFocus && !selected) search.focus();
    list.setAttribute("aria-busy", String(!ready && !failure));
    notice.textContent = failure || (!ready ? t("files.loading") : list.childElementCount ? ""
      : needle ? t("composer.noMatches") : t("schedule.empty." + filter));
    notice.hidden = !notice.textContent;
    retry.hidden = !failure;
    const offerPresets = ready && !needle && !list.childElementCount && (filter === "active" || filter === "all");
    emptyGlyph.toggleAttribute("hidden", !offerPresets);
    notice.classList.toggle("rsi-schedule-empty", offerPresets);
    if (offerPresets && !suggestions.firstChild) suggestions.append(schedulePresets(doc, create, lifetime.signal));
    if (!offerPresets && suggestions.firstChild) suggestions.replaceChildren();
  }
  function observe() {
    stop?.();
    ready = false;
    failure = "";
    renderList();
    const changes = new Map<number, Group[]>();
    function failed(message: string) {
      changes.clear();
      failure = message;
      ready = false;
      renderList();
    }
    try {
      stop = mux.subscribe<Update>(api + "scheduled-tasks-observe/4/stream", null, {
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
  async function mutate(action: "delete" | "run") {
    if (!selected || !ready || pending.has(selected.key)) return;
    const {key, entry} = selected;
    pending.add(key);
    syncActions();
    try {
      const changed = await mux.call<boolean>(api + action + "-scheduled-task/1/mutation",
        {id: entry.rule.id, session_id: entry.group.position.session_id});
      if (selected?.key === key) {
        feedback.textContent = t(!changed ? "schedule.gone" : action === "run" ? "schedule.queued" : "schedule.deleted");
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
    navigation.title = t("nav.toggle");
    navigation.setAttribute("aria-label", navigation.title);
    back.setAttribute("aria-label", t("plugins.back"));
    start.textContent = t("schedule.new");
    filters.setAttribute("aria-label", t("schedule.filter"));
    for (const {tab, value} of tabs) tab.textContent = t("schedule." + value);
    search.placeholder = t("schedule.search");
    search.setAttribute("aria-label", search.placeholder);
    detailBack.setAttribute("aria-label", t("workspace.back"));
    session.textContent = t("schedule.openSession");
    run.textContent = t("schedule.run");
    remove.textContent = confirm.textContent = t("files.delete");
    cancel.textContent = t("common.cancel");
    question.textContent = t("schedule.confirm");
    retry.textContent = t("tasks.retry");
  }
  localize();
  observe();
  title.focus();
  const stopLocale = localeStore.subscribe(() => { localize(); renderList(true); });
  return {dispose() { lifetime.abort(); stop?.(); stopLocale(); root.replaceChildren(); }};
}
