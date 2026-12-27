import { icon } from "../../primitives/icon.ts";
import { t } from "../../kernel/i18n.ts";
import type { Todo } from "../../models/session-observations.ts";
import type { ConversationEntry, WorkbenchModelState } from "../../models/session-store.ts";

function status(item:Todo) { return t("tool.todo." + item.status); }

function taskRow(doc:Document, item:Todo, change?:string, before?:Todo) {
  const row = doc.createElement("li");
  row.dataset.status = item.status;
  const label = doc.createElement("strong");
  const transition = before && before.status !== item.status;
  label.textContent = transition ? t("todo.changed", {from:status(before), to:status(item)}) : status(item);
  if (change) {
    row.dataset.change = change;
    if (!transition) label.prepend(t("todo." + change) + " · ");
  }
  row.append(label, " ", item.content);
  return row;
}

export function createTodoDock(doc:Document, focusDraft:() => void) {
  const element = doc.createElement("details");
  element.className = "rsi-todo-dock";
  element.hidden = true;
  const summary = doc.createElement("summary");
  const title = doc.createElement("strong");
  const active = doc.createElement("span");
  const progress = doc.createElement("span");
  active.className = "rsi-todo-current";
  progress.className = "rsi-todo-progress";
  summary.append(icon(doc, "list"), title, active, progress, icon(doc, "chevron-down"));
  const list = doc.createElement("ol");
  list.className = "rsi-todos";
  let current:readonly Todo[] | null = null;
  function expand() {
    list.replaceChildren();
    if (!current || !element.open) return;
    for (const item of current) {
      const row = doc.createElement("li");
      row.dataset.status = item.status;
      const dot = doc.createElement("span");
      dot.className = "rsi-state-dot";
      dot.dataset.state = item.status === "in_progress" ? "ongoing" : item.status === "completed" ? "done" : "idle";
      dot.setAttribute("role","img");
      dot.setAttribute("aria-label",dot.title = status(item));
      row.append(dot,item.content);
      list.append(row);
    }
  }
  element.ontoggle = expand;
  function update(items: readonly Todo[] | null) {
    current = items;
    if (!items?.length) {
      if (element.contains(doc.activeElement)) focusDraft();
      element.hidden = true;
      element.open = false;
      active.textContent = progress.textContent = "";
      list.replaceChildren();
      element.replaceChildren();
      return;
    }
    if (!summary.parentNode) element.append(summary, list);
    element.hidden = false;
    title.textContent = t("todo.title");
    const counts = {completed:0, in_progress:0, pending:0};
    let currentTask: string | undefined;
    for (const item of items) {
      counts[item.status]++;
      if (item.status === "in_progress") currentTask ??= item.content;
    }
    active.textContent = currentTask ?? "";
    const parts: string[] = [];
    for (const key of ["completed","in_progress","pending"] as const) {
      if (counts[key]) parts.push(t("todo." + key, {count:counts[key]}));
    }
    progress.textContent = parts.join(" · ");
    expand();
  }
  return {element, update};
}

function tasks(entry: ConversationEntry) {
  if (entry.toolName === "todo_write" && !entry.isError) {
    const list = (entry.toolResult?.value as {todos?:Todo[]})?.todos;
    if (Array.isArray(list)) return list;
  }
}

export function previousTodos(entry:ConversationEntry, state:WorkbenchModelState) {
  const list = state.entries;
  for (let i = list.findLastIndex(row => row === entry) - 1; i >= 0; i--) {
    const prior = tasks(list.at(i)!);
    if (prior) return prior;
  }
  return state.earlierHistoryBefore ? null : undefined;
}

/** A list can contain equal labels. Pair them in occurrence order. */
export function todoChanges(previous:readonly Todo[], current:readonly Todo[]) {
  const positions = new Map<string, number[]>();
  for (let i = previous.length - 1; i >= 0; i--) {
    const title = previous[i]!.content;
    const indices = positions.get(title);
    if (indices) indices.push(i);
    else positions.set(title, [i]);
  }
  const changes: {item:Todo; change:string; before?:Todo}[] = [];
  const same: Todo[] = [];
  for (const [i, item] of current.entries()) {
    const from = positions.get(item.content)?.pop();
    if (from === undefined) changes.push({item, change:"add"});
    else if (previous[from]!.status !== item.status) changes.push({item, before:previous[from], change:"update"});
    else if (from !== i) changes.push({item, change:"move"});
    else same.push(item);
  }
  for (const indices of positions.values()) {
    for (const i of indices) changes.push({item:previous[i]!, change:"remove"});
  }
  return {changes, same};
}

export function renderTodoResult(body:HTMLElement, current:Todo[], previous?:Todo[] | null) {
  const doc = body.ownerDocument;
  const list = doc.createElement("ul");
  list.className = "rsi-todos";
  if (!current.length) {
    const note = doc.createElement("p");
    note.textContent = t("tool.emptyTodos");
    body.append(note);
  }
  if (!previous) {
    if (previous === null) {
      const note = doc.createElement("p");
      note.textContent = t("todo.unknown");
      body.append(note);
    }
    for (const item of current) list.append(taskRow(doc, item));
    if (current.length) body.append(list);
    return;
  }
  const {changes, same} = todoChanges(previous, current);
  for (const {item, change, before} of changes) list.append(taskRow(doc, item, change, before));
  if (changes.length) body.append(list);
  if (same.length) {
    const details = doc.createElement("details");
    const summary = doc.createElement("summary");
    summary.textContent = t("todo.same", {count:same.length});
    details.append(summary);
    details.ontoggle = () => {
      if (!details.open || details.childElementCount > 1) return;
      const unchanged = list.cloneNode(false) as HTMLUListElement;
      for (const item of same) unchanged.append(taskRow(doc, item));
      details.append(unchanged);
    };
    body.append(details);
  }
}
