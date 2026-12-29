import { showConfirmation } from "../features/composer/confirmation.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import { scheduleEditor, reminderCommand, taskRejection, workspaceSchedule, type Draft } from "./schedule-editor.ts";
import { conversationTitle } from "../models/navigation.ts";
import { orderedTasks, reflectCatalog, sameTaskVersion, type TaskEntry as Entry, type ScheduleLink, type ReminderDelivery, type ScheduleGroup, type WorkspaceTask } from "../models/schedule.ts";
import { scheduleWeekdays } from "./schedule-pickers.ts";
import { SESSION_API, type WorkbenchController } from "../models/session-store.ts";
import { schedulePresets } from "./schedule-presets.ts";
import { icon } from "../primitives/icon.ts";
import { moveMenuFocus } from "../primitives/menu-navigation.ts";

type Filter = "active" | "paused" | "ended" | "all";
type Update = {kind: "page"; index: number; sessions: ScheduleGroup[]} | {kind: "complete"; pages: number};
type SavedHistory = {prompt:string; prompts:string[]; records:{delivery:ReminderDelivery; manual:boolean; prompt?:number}[]; limit:number};
const api = `/api/v2/${SESSION_API}/session/`;

function linkedSession({group, workspace, delivery}: Entry) {
  if (group) return group.position.session_id;
  return workspace?.target === "new_once" ? workspace.reused_session_id : delivery?.target_session_id;
}

function archivedTarget({archived,workspace}: Entry) {
  return archived && workspace?.target !== "new";
}

export function mountScheduleWorkspace(root: HTMLElement, controller: WorkbenchController, slots: SlotRegistry,
  navigation: HTMLElement | null, close: () => void,
  create: (prompt: string) => void, openSession: (id: string) => void,
  pickWorkspace: (picked: (id: string) => void) => HTMLDialogElement, reveal?:ScheduleLink) {
  const {mux} = controller;
  const {deviceId} = mux;
  let {canArchive, workspaces, sessions}=controller.store.getSnapshot();
  const doc = root.ownerDocument;
  let disposed = false;
  function button(action: string, callback: (() => void) | undefined, style = "rsi-btn") {
    const element = doc.createElement("button");
    element.type = "button";
    element.className = style;
    element.dataset.action = action;
    if (callback) element.onclick = () => { if (root.contains(element)) callback(); };
    return element;
  }
  const pane = doc.createElement("div");
  pane.className = "rsi-schedule-list-pane";
  const column = doc.createElement("div");
  column.className = "rsi-schedule-column";
  const header = doc.createElement("header");
  const back = button("close-schedules", close, "rsi-btn-ghost");
  back.append(icon(doc, "close"));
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
    startEditor();
  }, "rsi-btn-ghost");
  chat.autofocus = true;
  menu.onkeydown = moveMenuFocus;
  menu.append(chat, manual);
  newGroup.append(start, options, menu);
  if (navigation) header.append(navigation);
  header.append(title, newGroup, back);
  const filters = doc.createElement("div");
  filters.className = "rsi-schedule-filters";
  filters.setAttribute("role", "group");
  let filter: Filter = reveal ? "all" : "active";
  const tabs = (["active", "paused", "ended", "all"] as const).map(value => {
    const tab = button("filter-" + value, () => filterRows(value), "rsi-btn-ghost");
    filters.append(tab);
    return {tab, value};
  });
  const searchTools = doc.createElement("div");
  searchTools.className = "rsi-schedule-search-tools";
  const field = doc.createElement("div");
  field.className = "rsi-list-search";
  const label = doc.createElement("label");
  const search = doc.createElement("input");
  search.type = "search";
  const clearQuery = button("clear-reminder-search", clearSearch, "rsi-btn-ghost");
  clearQuery.append(icon(doc, "close"));
  clearQuery.hidden = true;
  function filterRows(status?: Filter) {
    if (status === filter) return;
    if (creating || reveal) select(null);
    else clearStatus.toggleAttribute("hidden",true);
    if (status) {
      filter = status;
      renderList();
    } else renderRows();
  }
  function clearSearch() {
    search.value = "";
    filterRows();
    search.focus();
  }
  search.oninput = () => filterRows();
  search.onkeydown = event => {
    if (event.key !== "Escape" || event.isComposing || event.defaultPrevented || !search.value) return;
    event.preventDefault();
    clearSearch();
  };
  label.append(icon(doc, "search"), search);
  field.append(label, clearQuery);
  searchTools.append(field);
  const catalogStatus = doc.createElement("div");
  catalogStatus.className = "rsi-schedule-feedback";
  const notice = doc.createElement("p");
  notice.id = "rsi-schedule-status";
  notice.setAttribute("role", "status");
  const retry = button("retry-schedules", () => {
    confirming.hidden = true;
    actionsMenu.trigger.hidden = false;
    if (catalog !== "offline") observe();
    else if (mux.connected) void controller.refreshRecentSessions();
    else void mux.connect().catch(() => { /* The connection indicator offers Retry. */ });
    (detail.hidden ? search : name).focus();
  });
  retry.setAttribute("aria-describedby", notice.id);
  catalogStatus.append(notice, retry);
  const list = doc.createElement("ul");
  list.className = "rsi-schedule-rows";
  let suggestions: HTMLElement | undefined;
  const emptyBox = doc.createElement("div");
  emptyBox.className = "rsi-schedule-empty-box";
  const emptyGlyph = icon(doc, "reminders-empty");
  emptyGlyph.classList.add("rsi-schedule-empty-glyph");
  const setup = button("create-reminder", () => startEditor());
  function moreMenu(key:string, label:string) {
    const trigger = button(key,undefined,"rsi-schedule-more-btn");
    trigger.setAttribute("aria-label",t(label));
    trigger.append(icon(doc,"more"));
    const popover = doc.createElement("div");
    popover.className="rsi-schedule-options";
    popover.popover="auto";
    trigger.popoverTargetElement=popover;
    popover.onkeydown=event=>{
      if(event.key==="Escape") event.stopPropagation();
      else moveMenuFocus(event);
    };
    popover.ontoggle=event=>{
      if(event.newState==="open"){
        popover.querySelector<HTMLButtonElement>("button:enabled")?.focus();
      }
    };
    popover.onclick=()=>popover.hidePopover();
    return {trigger,popover};
  }
  const cleanup=moreMenu("schedule-actions","schedule.moreActions");
  const clear = button("clear-completed", confirmClear, "rsi-btn-ghost");
  cleanup.popover.append(clear);
  searchTools.append(cleanup.trigger,cleanup.popover);
  const clearStatus = doc.createElement("p");
  clearStatus.setAttribute("role", "status");
  clearStatus.hidden = true;
  emptyBox.append(emptyGlyph, catalogStatus, setup);
  column.append(header, filters, searchTools, clearStatus, emptyBox, list);
  pane.append(column);

  const detail = doc.createElement("aside");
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
  recordsTab.tabIndex = -1;
  detailTabs.append(rulesTab, recordsTab);
  const detailActions = doc.createElement("div");
  detailActions.className = "rsi-schedule-detail-actions";
  const detailBack = button("close-reminder", () => {
    const opener = selected?.row;
    select(null);
    if (opener?.isConnected) opener.focus(); else search.focus();
  }, "rsi-btn-ghost");
  detailBack.append(icon(doc, "close"));
  const name = doc.createElement("h2");
  name.id = "rsi-selected-reminder";
  name.tabIndex = -1;
  detail.setAttribute("aria-labelledby", name.id);
  const info = doc.createElement("p");
  info.setAttribute("role", "status");
  const session = button("open-reminder-session", () => {
    const target = selected && linkedSession(selected.entry);
    if (target) openSession(target);
  });
  const actionsMenu=moreMenu("reminder-actions","schedule.taskActions");
  const toggle = button("toggle-reminder", () => void mutate("toggle"));
  const run = button("run-reminder", () => void mutate("run"));
  let runTimer:number|undefined;
  actionsMenu.popover.onbeforetoggle=event=>{
    if(event.newState==="open") syncActions(true);
    else clearTimeout(runTimer);
  };
  const remove = button("delete-reminder", () => {
    const {title,prompt}=selected!.entry.rule;
    excerpt.textContent=title && title!==prompt ? prompt : "";
    feedback.textContent="";
    confirming.hidden = false;
    actionsMenu.trigger.hidden = true;
    cancel.focus();
  });
  actionsMenu.popover.append(run,remove);
  detailActions.append(toggle,actionsMenu.trigger,actionsMenu.popover,detailBack);
  detailBar.append(detailTabs, detailActions);
  const confirming = doc.createElement("div");
  confirming.className="rsi-schedule-confirm";
  confirming.setAttribute("role","group");
  const question = doc.createElement("p");
  question.id="rsi-schedule-delete-question";
  confirming.setAttribute("aria-labelledby",question.id+" "+name.id);
  const excerpt=doc.createElement("p");
  excerpt.className="rsi-schedule-excerpt";
  function dismissDelete(restoreFocus=true) {
    confirming.hidden = true;
    actionsMenu.trigger.hidden = false;
    if (restoreFocus) actionsMenu.trigger.focus();
  }
  const cancel = button("cancel-delete-reminder", dismissDelete, "rsi-btn-ghost");
  const confirm = button("confirm-delete-reminder", () => {
    void mutate("delete");
    dismissDelete();
  }, "rsi-btn rsi-btn-danger");
  confirming.append(question, excerpt, cancel, confirm);
  detail.addEventListener("keydown", event => {
    if (event.key !== "Escape" || event.isComposing || event.defaultPrevented) return;
    event.preventDefault();
    if (!confirming.hidden) cancel.click(); else detailBack.click();
  });
  const feedback = doc.createElement("p");
  feedback.setAttribute("role", "status");
  const history = doc.createElement("section");
  history.className = "rsi-delivery-history";
  const historyTitle = doc.createElement("h3");
  const retention = button("record-retention",undefined,"rsi-btn-ghost");
  const retentionText=doc.createElement("p");
  retentionText.popover="auto";
  retentionText.className="rsi-retention-info";
  retention.popoverTargetElement=retentionText;
  retentionText.onkeydown=event=>{if(event.key==="Escape")event.stopPropagation();};
  const records = doc.createElement("ol");
  const historyStatus = doc.createElement("p");
  historyStatus.setAttribute("role", "status");
  const retryHistory = button("retry-history", () => void loadHistory());
  history.append(historyTitle, retention,retentionText,historyStatus,retryHistory,records);
  const detailBody=doc.createElement("div");
  detailBody.className="rsi-schedule-detail-body";
  const rulesView=doc.createElement("section");
  const editorHost=doc.createElement("div");
  rulesView.append(session,editorHost);
  const tabsByPanel = [[rulesView,rulesTab],[history,recordsTab]] as const;
  for(const [panel,tab] of tabsByPanel) {
    panel.id=panel===history?"rsi-task-records":"rsi-task-rules";
    tab.id=panel.id+"-tab";
    tab.setAttribute("aria-controls",panel.id);
    panel.setAttribute("role","tabpanel");
    panel.setAttribute("aria-labelledby",tab.id);
    tab.onclick=()=>setDetailTab(panel===history);
  }
  detailTabs.onkeydown=event=>{
    if(!["ArrowLeft","ArrowRight","Home","End"].includes(event.key)) return;
    event.preventDefault();
    const records=event.key==="End" || event.key!=="Home" && !!history.hidden;
    if(records && recordsTab.disabled) return;
    setDetailTab(records);
    (records?recordsTab:rulesTab).focus();
  };
  function setDetailTab(showRecords:boolean) {
    for(const [panel,tab] of tabsByPanel) {
      const visible=(panel===history)===showRecords;
      panel.hidden=!visible;
      tab.setAttribute("aria-selected",String(visible));
      tab.tabIndex=visible?0:-1;
    }
    if (editor) editor.actions.hidden=showRecords;
    if (showRecords) void loadHistory();
  }
  detailBody.append(feedback,name,info,confirming,rulesView,history);
  detail.append(detailBar,detailBody);
  detail.hidden=history.hidden=confirming.hidden=true;
  root.replaceChildren(pane,detail);

  let workspaceTasks:WorkspaceTask[]=[];
  const pages: ScheduleGroup[][] = [];
  let entries: Entry[] = [];
  let stop: (() => void) | undefined;
  let stopWorkspace:(()=>void)|undefined;
  type CatalogIssue = "offline" | "failed" | "unavailable";
  let catalog: "loading" | "ready" | CatalogIssue = "loading";
  type Row = ReturnType<typeof makeRow>;
  let selected: Row | null = null;
  type TaskAction = "delete" | "run" | "toggle";
  const pending = new Map<string, TaskAction>();
  let clearing = false;
  let canClear = false;
  let clearDialog: HTMLDialogElement | undefined;
  let historyRequest: AbortController | undefined;
  let lastShown: string | undefined;
  let date: Intl.DateTimeFormat;
  const units = new Map<string, Intl.NumberFormat>();

  const drafts=new Map<string,Draft>();
  function waitingForCatalog(draft:Draft) {
    if (!draft.entry) return creating && !!reveal;
    const base=draft.entry.workspace;
    return base && workspaceTasks.some(task=>task.reminder.id===base.reminder.id && task.revision===base.revision);
  }
  function rowKey(id:string,session="") {return session+"\0"+id;}
  let editor:ReturnType<typeof scheduleEditor>|undefined;
  let creating=false;
  let removed=false;
  function rebuildEditor() {
    const active=doc.activeElement;
    const focused=editor?.contains(active);
    const field=active?.getAttribute("name");
    const text=active instanceof HTMLInputElement || active instanceof HTMLTextAreaElement ? active : null;
    mountEditor();
    if (!focused) return;
    const target=field && editor?.form.elements.namedItem(field);
    if (!(target instanceof HTMLElement)) return editor?.focus();
    target.focus();
    if (text?.selectionStart!=null && (target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement)) {
      target.setSelectionRange(text.selectionStart,text.selectionEnd,text.selectionDirection ?? undefined);
    }
  }
  function mountEditor(keepFields=false) {
    const key=selected?.key??"new";
    const entry=selected?.entry;
    const show=canArchive && (creating || entry && (!entry.rule.consumed || drafts.has(key)));
    if (!show || !keepFields) {
      editor?.dispose();
      editor=undefined;
    }
    if (!show) return;
    editor=scheduleEditor(doc,controller,{
      entry,draft:drafts.get(key),slots,pages,pickWorkspace,
      retain(draft){
        const changed=drafts.has(key)!==!!draft;
        if(draft) drafts.set(key,draft);else drafts.delete(key);
        if(changed && selected?.key===key) syncActions();
      },
      replaceDraft(draft){
        if(draft) drafts.set(key,draft);else drafts.delete(key);
        if(creating || removed) {detailBack.click();return;}
        rebuildEditor();
        syncActions();
      },
      checkTasks() {
        select(null);
        showTasks("all");
        search.focus();
      },
      settled(draft,id){
        if(disposed || drafts.get(key)!==draft || removed && selected?.key===key) return;
        const saved=draft.failure===undefined;
        if(saved) {
          if(creating && key==="new" && id) reveal={id};
          if(waitingForCatalog(draft)) draft.saving="catalog";
          else drafts.delete(key);
        }
        if(key!==(creating?"new":selected?.key)) return;
        // Disabling the submitting control can return focus to the document.
        const restoreFocus=doc.activeElement===doc.body || editor?.contains(doc.activeElement);
        if(creating && saved) {
          const view=id ? rows.get(rowKey(id)) : undefined;
          if(id && !view) {
            name.textContent=draft.values.title || draft.values.task;
            info.hidden=false;
            info.textContent=t("schedule.awaitingCatalog");
          } else select(view ?? null);
          showTasks(id?"all":"active");
          if(restoreFocus) (selected||creating?name:search).focus();
        } else {
          if(draft.saving!=="catalog") {
            if (saved) mountEditor();
            else {
              editor?.refreshConversations();
              editor?.observe(selected?.entry);
            }
            syncActions();
          }
          if(restoreFocus) (saved?name:editor)?.focus();
        }
      },
    },editor);
    if (!editor.form.parentNode) {
      editorHost.append(editor.form);
      editor.actions.hidden=rulesView.hidden;
      detail.append(editor.actions);
    }
  }
  function showTasks(target: Filter) {
    if (filter === target && !search.value) return placeFeedback();
    filter = target;
    search.value = "";
    renderList();
  }
  function startEditor() {
    if(creating && !reveal){editor?.focus();return;}
    select(null);
    creating=true;
    detail.hidden=false;
    pane.classList.add("is-detail-open");
    recordsTab.disabled=true;
    name.textContent=t("schedule.new");
    info.hidden=session.hidden=true;
    mountEditor();
    syncActions();
    editor?.focus();
  }
  function summary(entry: Entry) {
    const {rule, nextRun, executing, group, workspace} = entry;
    const archived = archivedTarget(entry);
    const status = executing ? "delivering" : rule.consumed ? "delivered" : !rule.active ? "paused"
      : archived ? "archived" : group?.exhausted ? "exhausted" : "scheduled";
    const {recurrence} = rule;
    let cadence: string;
    if (recurrence.kind === "cron") cadence = recurrence.expression + " · " + recurrence.time_zone;
    else if (recurrence.kind === "once") cadence = t("schedule.once");
    else if(recurrence.kind==="rrule") cadence=recurrence.rrule.split("\n")[1]?.replace(/^RRULE:/,"")??t("schedule.rrule");
    else if(recurrence.kind==="weekly" || recurrence.kind==="monthly") {
      let label: string;
      if (recurrence.kind==="monthly") label=t("schedule.monthly")+" · "+recurrence.day;
      else if (recurrence.weekdays_mask===127) label=t("schedule.daily");
      else if (recurrence.weekdays_mask===31) label=t("schedule.weekdays");
      else {
        const {names, separator}=scheduleWeekdays();
        label=names.filter((_,n)=>recurrence.weekdays_mask & 1<<n).join(separator);
      }
      cadence=label+" · "+recurrence.time+" · "+recurrence.time_zone;
    }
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
    const parts = [workspace?.suspended?t("schedule."+workspace.suspended):t("tasks." + status), cadence];
    if (rule.new_session_interval_secs) parts.push(t("schedule.freshSummary"));
    if (!rule.consumed && !workspace?.suspended && !(rule.active && (archived || group?.exhausted))) {
      const next = new Date(nextRun);
      if (Number.isFinite(next.getTime())) parts.push(t(rule.active ? "schedule.next" : "schedule.due", {date: date.format(next)}));
    }
    return parts.join(" · ");
  }
  function select(view: Row | null) {
    clearStatus.toggleAttribute("hidden",true);
    if (!updateDetail(view)) return;
    placeFeedback();
    syncActions();
  }
  function updateDetail(view: Row | null) {
    const created=creating && !!reveal && view?.entry.workspace?.reminder.id===reveal.id;
    if (creating && reveal) drafts.delete("new");
    reveal=undefined;
    if (view === selected && !creating) return false;
    if (removed && selected) {
      drafts.delete(selected.key);
      removed=false;
    }
    selected?.row.removeAttribute("aria-current");
    selected = view;
    creating=false;
    recordsTab.disabled=false;
    if (!history.hidden) setDetailTab(false);
    resetHistory();
    detail.hidden = !view;
    pane.classList.toggle("is-detail-open",!!view);
    confirming.toggleAttribute("hidden",true);
    feedback.textContent = "";
    if (view) {
      view.row.setAttribute("aria-current", "true");
      showText(view);
    }
    mountEditor(created);
    return true;
  }
  function showSession(entry: Entry) {
    const target = linkedSession(entry);
    let label = "";
    if (target) {
      const row = sessions.find(item => item.sessionId === target);
      const title = row ? conversationTitle(row.title, row.draftKind) : conversationTitle(target);
      const action = entry.group && entry.rule.new_session_interval_secs ? "schedule.openSource" : "schedule.openSession";
      label = t(action) + " · " + title;
    }
    if (session.hidden !== !target) session.hidden = !target;
    if (session.title !== label) session.title = session.textContent = label;
  }
  function showText(view: Row) {
    const {rule,delivery}=view.entry;
    const heading=rule.title || rule.prompt;
    if (name.textContent!==heading) name.textContent=heading;
    info.hidden=false;
    if (info.textContent!==view.metadata.textContent) info.textContent=view.metadata.textContent;
    showSession(view.entry);
    if (delivery?.message_id !== lastShown) {
      resetHistory();
      lastShown = delivery?.message_id;
      if (!history.hidden) void loadHistory();
    }
  }
  function placeFeedback() {
    catalogStatus.toggleAttribute("hidden",!notice.textContent || catalog==="ready" && creating && !!reveal);
    const before = !emptyBox.hidden ? setup : !detail.hidden && catalog !== "ready" ? feedback : list;
    if (catalogStatus.parentNode !== before.parentNode) before.before(catalogStatus);
  }
  function syncActions(opening=false) {
    const ready = catalog === "ready";
    clear.toggleAttribute("disabled",!ready || clearing || !canClear);
    if (removed) {
      const hadFocus=detail.contains(doc.activeElement);
      if (!recordsTab.disabled) {
        actionsMenu.popover.hidePopover();
        if (!history.hidden) setDetailTab(false);
        resetHistory();
        recordsTab.disabled=info.hidden=session.hidden=true;
        toggle.hidden=actionsMenu.trigger.hidden=true;
        feedback.textContent="";
      }
      editor?.setAvailability("removed");
      if (hadFocus && (doc.activeElement===doc.body || doc.activeElement?.closest("[hidden], :disabled"))) editor?.focus();
      return;
    }
    actionsMenu.trigger.toggleAttribute("hidden",!selected || !confirming.hidden);
    if(!selected) {
      toggle.toggleAttribute("hidden",true);
      editor?.setAvailability(canArchive && ready ? "ready" : "blocked");
      return;
    }
    const {group, executing, rule, archived, workspace} = selected.entry;
    const unavailable=workspace && !workspaces.some(item=>item.id===workspace.workspace_id);
    const action = pending.get(selected.key);
    const busy = !ready || !!action || (clearing && rule.consumed) ||
      (executing && !!rule.new_session_interval_secs);
    session.toggleAttribute("disabled",archived);
    editor?.setAvailability(action==="delete" ? "deleting" : canArchive && !busy && !workspace?.pending ? "ready" : "blocked");
    const held=busy || drafts.has(selected.key);
    toggle.toggleAttribute("hidden",!canArchive || rule.consumed);
    // Native disabling would drop focus on the button that started this request.
    const toggling=action==="toggle";
    const heldToggle=toggling ? "true" : null;
    if (toggle.ariaDisabled!==heldToggle) toggle.ariaDisabled=heldToggle;
    toggle.toggleAttribute("disabled",!toggling && (held || !!workspace?.pending || !rule.active && (!!group?.exhausted || !!unavailable)));
    const label = t(rule.active ? "schedule.pause" : "schedule.resume");
    if (toggle.textContent !== label) toggle.textContent = label;
    let runDisabled=held || executing || !!unavailable || archivedTarget(selected.entry);
    if(opening || actionsMenu.popover.matches(":popover-open")) {
      clearTimeout(runTimer);
      const last=selected.entry.delivery;
      const now=Date.now();
      let runLabel=t(workspace?.pending && workspace.suspended ? "tasks.retry" : "schedule.run");
      if(!runDisabled && last && last.delivered_ms<=now && now<last.available_ms) {
        const time=new Date(last.available_ms).toLocaleString(localeStore.getSnapshot(),{
          month:"short",day:"numeric",hour:"numeric",minute:"2-digit",second:"2-digit",
        });
        runDisabled=true;
        runLabel=t("schedule.runAfter",{time});
        runTimer=window.setTimeout(syncActions,last.available_ms-now);
      }
      if(run.textContent!==runLabel) run.textContent=runLabel;
    }
    run.toggleAttribute("disabled",runDisabled);
    const deleteDisabled=held || !!workspace?.pending;
    remove.toggleAttribute("disabled",deleteDisabled);
    confirm.toggleAttribute("disabled",deleteDisabled);
  }
  function makeRow(key: string, entry: Entry) {
    const li = doc.createElement("li");
    li.dataset.key = key;
    li.dataset.taskId = entry.rule.id;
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
    for (const {tab, value} of tabs) {
      const pressed = String(value === filter);
      if (tab.ariaPressed !== pressed) tab.ariaPressed = pressed;
    }
    renderRows(relabel);
    const busy=String(catalog === "loading");
    if (list.ariaBusy!==busy) list.ariaBusy=busy;
    retry.toggleAttribute("hidden",catalog === "ready" || catalog === "loading" || controller.store.getSnapshot().signInRequired);
    options.toggleAttribute("hidden",!canArchive);
    setup.toggleAttribute("hidden",!canArchive);
    manual.toggleAttribute("disabled",catalog !== "ready");
    cleanup.trigger.toggleAttribute("hidden",!canArchive || filter==="active" || !canClear);
    syncActions();
  }
  function renderRows(relabel = false) {
    if (clearQuery.hidden !== !search.value) clearQuery.hidden = !search.value;
    const needle = search.value.trim().toLocaleLowerCase();
    const focused = doc.activeElement;
    const hadRowFocus = list.contains(focused);
    const hadDetailFocus = detail.contains(focused);
    canClear = false;
    let cursor = list.firstElementChild;
    for (const entry of entries){
      const {rule,executing,workspace,group}=entry;
      if(rule.consumed && !executing && !workspace?.pending) canClear=true;
      const state = rule.consumed ? "ended" : rule.active ? "active" : "paused";
      if (filter !== "all" && filter !== state) continue;
      if (needle && !rule.title?.toLocaleLowerCase().includes(needle)
        && !linkedSession(entry)?.toLocaleLowerCase().includes(needle)
        && !rule.prompt.toLocaleLowerCase().includes(needle)) continue;
      const key=rowKey(rule.id,group?.position.session_id);
      let view = rows.get(key);
      const previous = view?.entry;
      const changed = !previous || !sameTaskVersion(previous,entry);
      if (view) view.entry = entry;
      else {
        view = makeRow(key, entry);
        rows.set(key, view);
      }
      if (changed) {
        const label = rule.title || rule.prompt;
        if (view.label.textContent !== label) view.label.textContent = label;
      }
      if (changed || relabel || previous.executing !== executing || previous.archived !== entry.archived ||
          previous.group?.exhausted !== group?.exhausted) {
        const text = summary(entry);
        if (view.metadata.textContent !== text) view.metadata.textContent = text;
        if (view === selected) {
          if (changed || relabel) showText(view);
          else if (info.textContent !== text) info.textContent = text;
          if (changed) {
            if (!confirming.hidden) {
              feedback.textContent=t("schedule.reviewDelete");
              dismissDelete(confirming.contains(focused));
            }
            if (drafts.has(key)) editor?.observe(entry);
            else mountEditor(true);
          }
        }
      }
      if(reveal?.id===rule.id && reveal.session===group?.position.session_id) updateDetail(view);
      if (view.li === cursor) cursor = cursor.nextElementSibling;
      else list.insertBefore(view.li, cursor);
    }
    while (cursor) {
      const next = cursor.nextElementSibling;
      rows.delete((cursor as HTMLLIElement).dataset.key!);
      cursor.remove();
      cursor = next;
    }
    if (selected && !selected.li.isConnected && !removed) {
      // Only a catalog removal leaves the draft without a way to reopen it.
      const {key,entry:{rule,group}}=selected;
      removed=drafts.has(key) && !entries.some(entry=>entry.rule.id===rule.id &&
        entry.group?.position.session_id===group?.position.session_id);
      if (!removed) updateDetail(null);
    }
    const message = catalog === "offline" ? t("schedule.disconnected")
      : catalog === "unavailable" ? t("schedule.unavailable")
      : catalog === "failed" ? t("schedule.loadFailed")
      : list.childElementCount ? "" : catalog === "loading" ? t("files.loading")
      : needle ? t("composer.noMatches") : t("schedule.empty." + filter);
    if (notice.textContent !== message) notice.textContent = message;
    const offerPresets = catalog === "ready" && !needle && !list.childElementCount && (filter === "active" || filter === "all");
    if (emptyBox.hidden === offerPresets) emptyBox.hidden = !offerPresets;
    placeFeedback();
    if (offerPresets) {
      suggestions ??= schedulePresets(doc, create);
      if (!suggestions.parentNode) column.append(suggestions);
    } else suggestions?.remove();
    if (hadRowFocus && doc.activeElement !== focused) {
      (focused instanceof HTMLElement && focused.isConnected ? focused : search).focus();
    } else if (hadDetailFocus && !selected && !creating) search.focus();
  }
  function resetHistory() {
    historyRequest?.abort();
    historyRequest = undefined;
    lastShown = undefined;
    records.replaceChildren();
    historyStatus.toggleAttribute("hidden",true);
    retryHistory.toggleAttribute("hidden",true);
  }
  async function loadHistory() {
    if(!selected || historyRequest || records.childElementCount) return;
    if(!lastShown) {
      historyStatus.hidden=false;
      historyStatus.textContent=t("schedule.noRecords");
      return;
    }
    const {group,rule,workspace}=selected.entry;
    const source=group?.position.session_id;
    const request = historyRequest = new AbortController();
    retryHistory.hidden = true;
    historyStatus.hidden = false;
    historyStatus.textContent = t("files.loading");
    try {
      const saved=workspace?await mux.call<SavedHistory>(workspaceSchedule+"history/1/read",{id:rule.id},request.signal):undefined;
      const results=saved?saved.records.slice().reverse().map(item=>({...item,prompt:item.prompt==null?saved.prompt:saved.prompts[item.prompt]}))
        :(await mux.call<{deliveries:ReminderDelivery[]}>(api+"scheduled-task-history/1/read",{session_id:source,id:rule.id},request.signal))
          .deliveries.map(delivery=>({delivery,manual:!delivery.lifetime_round,prompt:undefined}));
      if(request.signal.aborted) return;
      retentionText.textContent=t("schedule.retentionInfo",{count:saved?.limit??20});
      historyStatus.hidden=true;
      for (const {delivery,manual,prompt} of results) {
        const li = doc.createElement("li");
        const open = button("open-delivery", () => openSession(delivery.target_session_id ?? source!), "");
        const label = !manual
          ? t("schedule.automatic") : t("schedule.manualRun");
        const stamp = date.format(delivery.delivered_ms);
        const time = doc.createElement("time");
        time.dateTime = new Date(delivery.delivered_ms).toISOString();
        time.textContent = stamp;
        open.setAttribute("aria-label", [t("schedule.openSession"), label, stamp].join(" · "));
        open.append(label, time, icon(doc, "open-external"));
        li.append(open);
        if(prompt) {
          const details=doc.createElement("details");
          const toggle=doc.createElement("summary");
          toggle.textContent=t("schedule.savedPrompt");
          const instruction=doc.createElement("p");
          instruction.textContent=prompt;
          details.append(toggle,instruction);
          li.append(details);
        }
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
    const tasks:{id:string;revision:number}[]=[];
    for (const entry of entries) {
      if (!entry.rule.consumed || entry.executing || entry.workspace?.pending) continue;
      if(entry.workspace){
        tasks.push({id:entry.rule.id,revision:entry.workspace.revision});
        count++;
        continue;
      }
      const source = entry.group!.position.session_id;
      const ids = groups.get(source);
      if (ids) ids.push(entry.rule.id);
      else groups.set(source, [entry.rule.id]);
      count++;
    }
    if (!count) return;
    clearDialog = showConfirmation(doc, {
      action: "confirm-clear-completed", title:t("schedule.clearEndedTitle",{count}), danger: true,
      message:t("schedule.clearEndedDesc"),confirm:t("schedule.clearEndedConfirm"),
    }, async confirmed => {
      clearDialog = undefined;
      if (!confirmed || catalog !== "ready" || !canArchive || disposed) return;
      clearing = true;
      clearStatus.hidden = true;
      syncActions();
      try {
        let deleted=groups.size?await mux.call<number>(api+"delete-inactive-schedules/1/mutation",
          Array.from(groups,([session_id,ids])=>({session_id,ids}))):0;
        if(tasks.length) deleted+=(await mux.call<{deleted:number}>(workspaceSchedule+"change/1/mutation",{action:"clear_ended",tasks})).deleted;
        clearStatus.textContent = t("schedule.cleared", {count: deleted});
      } catch {
        if (disposed) return;
        clearStatus.textContent = t("schedule.clearFailed");
        observe();
      } finally {
        clearing = false;
        clearStatus.hidden = false;
        if (!disposed) {
          syncActions();
          (clear.hidden ? search : clear).focus();
        }
      }
    });
  }
  function stopCatalog() {
    stop?.();
    stopWorkspace?.();
    stop = stopWorkspace = undefined;
  }
  function interrupted(reason: CatalogIssue) {
    if (catalog === reason) return;
    catalog = reason;
    stopCatalog();
    if (reason === "offline") confirming.hidden = true;
    clearDialog?.close();
    renderList();
  }
  function observe() {
    if (!mux.connected) return interrupted("offline");
    stopCatalog();
    // A subscription that predates a save can still publish older snapshots.
    const requested=reveal;
    let catalogReady=false;
    let workspaceReady=!canArchive;
    catalog = "loading";
    renderList();
    function received(previousWorkspace?:WorkspaceTask[]) {
      if (!catalogReady || !workspaceReady) return;
      if (catalog !== "ready" || previousWorkspace) for (const [key,draft] of drafts) {
        if (draft.saving==="catalog" && !waitingForCatalog(draft)) drafts.delete(key);
      }
      catalog = "ready";
      entries = orderedTasks(pages, workspaceTasks);
      reflectCatalog(controller, entries, previousWorkspace);
      renderList();
      if (reveal && reveal===requested) {
        const hadFocus=detail.contains(doc.activeElement);
        select(null);
        clearStatus.textContent=t("schedule.gone");
        clearStatus.hidden=false;
        if (hadFocus) search.focus();
      }
    }
    const changes = new Map<number, ScheduleGroup[]>();
    function failed() {
      interrupted(mux.connected ? "failed" : "offline");
    }
    try {
      if(!workspaceReady) stopWorkspace=mux.subscribe<WorkspaceTask[]>(workspaceSchedule+"observe/2/stream",{},{
        onItem(tasks) {
          // A durable deletion receipt may have already applied this list.
          if (workspaceReady && tasks.length === workspaceTasks.length && tasks.every((task, index) => {
            const previous = workspaceTasks[index]!;
            return task.reminder.id === previous.reminder.id &&
              task.revision === previous.revision && task.running === previous.running &&
              task.archived === previous.archived;
          })) return;
          const previous = workspaceReady ? workspaceTasks : undefined;
          workspaceTasks = tasks;
          workspaceReady = true;
          received(previous);
        },
        onError(error) {
          if (error.kind==="api" && (error.detail as {code?:string})?.code==="unknown_operation") interrupted("unavailable");
          else failed();
        },
        onEnd:failed,
      });
      stop = mux.subscribe<Update>(api + "scheduled-tasks-observe/6/stream", null, {
        onItem(update) {
          if (update.kind === "page") { changes.set(update.index, update.sessions); return; }
          for (const [index, groups] of changes) pages[index] = groups;
          changes.clear();
          pages.length = update.pages;
          editor?.refreshConversations();
          catalogReady=true;
          received();
        },
        onError:failed,
        onEnd:failed,
      });
    } catch { failed(); }
  }
  async function mutate(action: TaskAction) {
    if (!selected || removed || catalog !== "ready" || pending.has(selected.key)) return;
    const {key, entry} = selected;
    pending.set(key,action);
    syncActions();
    try {
      if(entry.workspace) {
        const {revision}=entry.workspace;
        await mux.call(workspaceSchedule+"change/1/mutation",{
          id:entry.rule.id,revision,...(action==="toggle"?{action:"edit",patch:{active:!entry.rule.active}}:{action}),
        });
        if (disposed) return;
        if (selected?.key===key) feedback.textContent="";
        if (action === "delete") {
          // The published catalog can arrive before the durable receipt.
          const index = workspaceTasks.findIndex(task => task.reminder.id === entry.rule.id);
          if (index >= 0) {
            workspaceTasks.splice(index, 1);
            entries = entries.filter(task => task.workspace?.reminder.id !== entry.rule.id);
            if (entry.workspace.reused_session_id) reflectCatalog(controller, entries, [entry.workspace]);
            renderList();
          }
        }
        return;
      }
      if (action === "toggle") {
        const target = entry.group!.position.session_id;
        const command = await reminderCommand(controller, target, {
          action:"edit", expected:entry.rule, active:!entry.rule.active,
        });
        await controller.dispatchSessionCommand(target, command);
        if (selected?.key === key) feedback.textContent = "";
        return;
      }
      const session_id = entry.group!.position.session_id;
      const changed = action === "delete"
        ? await mux.call<boolean>(api + "delete-scheduled-task/2/mutation", {session_id, expected: entry.rule})
        : await mux.call<boolean>(api + "run-scheduled-task/1/mutation", {session_id, id: entry.rule.id});
      if (selected?.key === key) {
        feedback.textContent = t(!changed ? "schedule.gone" : action === "delete" ? "schedule.deleted"
          : entry.rule.new_session_interval_secs ? "schedule.freshQueued" : "schedule.queued");
      }
    } catch (error) {
      if (selected?.key === key) {
        const rejected = action === "delete" && taskRejection(error);
        feedback.textContent = rejected ? t("schedule.deleteRejected") : error instanceof Error ? error.message : String(error);
      }
    } finally {
      pending.delete(key);
      if (selected?.key === key) syncActions();
    }
  }
  function localize() {
    date = new Intl.DateTimeFormat(localeStore.getSnapshot(), {year: "numeric", month: "short", day: "numeric",
      hour: "numeric", minute: "2-digit", timeZoneName: "short"});
    units.clear();
    suggestions?.remove();
    suggestions = undefined;
    title.textContent = t("tasks.schedules");
    back.title = t("plugins.back");
    back.setAttribute("aria-label", back.title);
    start.replaceChildren(icon(doc, "plus-sm"), t("schedule.short"));
    start.title = t("schedule.chat");
    chat.replaceChildren(icon(doc, "new-chat"), t("schedule.chat"));
    start.setAttribute("aria-label", start.title);
    options.setAttribute("aria-label", t("schedule.options"));
    manual.replaceChildren(icon(doc, "sliders"), t("schedule.manual"));
    setup.textContent = t("schedule.new");
    retention.textContent=t("schedule.retention");
    retentionText.textContent=t("schedule.retentionInfo",{count:20});
    rulesTab.textContent = t("schedule.rulesTab");
    recordsTab.textContent = t("schedule.recordsTab");
    filters.setAttribute("aria-label", t("schedule.filter"));
    for (const {tab, value} of tabs) tab.textContent = t("schedule." + value);
    search.placeholder = t("schedule.search");
    search.setAttribute("aria-label", search.placeholder);
    clearQuery.title = t("nav.searchClear");
    clearQuery.setAttribute("aria-label", clearQuery.title);
    detailBack.title = t("schedule.closeDetails");
    detailBack.setAttribute("aria-label", detailBack.title);
    historyTitle.textContent = t("schedule.history");
    clear.textContent=t("schedule.clearEndedAction");
    run.textContent = t("schedule.run");
    remove.textContent = confirm.textContent = t("files.delete");
    cancel.textContent = t("common.cancel");
    question.textContent = t("schedule.confirm");
    retryHistory.textContent = retry.textContent = t("tasks.retry");
  }
  localize();
  observe();
  title.focus();
  const stopLocale = localeStore.subscribe(() => {
    localize();
    if (creating) {
      if (reveal) info.textContent=t("schedule.awaitingCatalog");
      else name.textContent=t("schedule.new");
    }
    if (editor) rebuildEditor();
    resetHistory();
    renderList(true);
  });
  const stopDirectory=controller.store.subscribe(()=>{
    const state=controller.store.getSnapshot();
    if (!state.connected) {
      interrupted("offline");
      if (state.signInRequired) retry.hidden = true;
      return;
    }
    if (catalog === "offline") {
      if (deviceId && mux.deviceId !== deviceId) return close();
      // While offline, canArchive is false regardless of the last known role.
      if (!state.canArchive && controller.hostOwner.getSnapshot() !== false) return;
    }
    if(catalog === "offline" || canArchive!==state.canArchive) {
      if(canArchive && !state.canArchive) {
        workspaceTasks = [];
        entries = entries.filter(task => !task.workspace);
        drafts.clear();
        select(null);
      }
      canArchive=state.canArchive;
      observe();
    }
    if (sessions !== state.sessions) {
      sessions = state.sessions;
      editor?.refreshConversations();
      if (selected && !removed) showSession(selected.entry);
    }
    if(workspaces!==state.workspaces) {
      workspaces=state.workspaces;
      editor?.refreshWorkspaces();
      syncActions();
    }
  });
  return {dispose() {
    disposed = true;
    clearTimeout(runTimer);
    historyRequest?.abort();
    clearDialog?.close();
    editor?.dispose();
    stopCatalog();
    stopLocale();
    stopDirectory();
    root.replaceChildren();
  }};
}
