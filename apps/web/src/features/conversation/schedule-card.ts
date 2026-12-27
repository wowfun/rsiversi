import { localeStore, t } from "../../kernel/i18n.ts";
import type { ConversationEntry } from "../../models/session-store.ts";
import { icon } from "../../primitives/icon.ts";

export type CreatedTask = {id:string; title?:string; due_ms:number; armed:boolean};

export function createdTask(entry:ConversationEntry): CreatedTask | undefined {
  if (entry.toolName !== "schedule_create" || entry.isError) return;
  const result = entry.toolResult?.value as {status:string; task?:CreatedTask} | undefined;
  const task = result?.task;
  if (!task || typeof task.id !== "string" || !Number.isFinite(task.due_ms)) return;
  return {id:task.id, title:task.title, due_ms:task.due_ms, armed:result?.status==="created_armed"};
}

export function scheduleCard(doc:Document, task:CreatedTask, open:(id:string)=>void) {
  const button=doc.createElement("button");
  button.type="button";
  button.className="rsi-schedule-card";
  button.dataset.action="open-created-task";
  const text=doc.createElement("span");
  const title=doc.createElement("strong");
  title.textContent=task.title || t("schedule.fromSchedule");
  const detail=doc.createElement("small");
  const date=new Date(task.due_ms).toLocaleString(localeStore.getSnapshot(),{dateStyle:"medium",timeStyle:"short"});
  detail.textContent=t("schedule.created")+" · "+(task.armed?t("schedule.due",{date}):t("schedule.paused"));
  text.append(title,detail);
  button.append(icon(doc,"clock"),text,t("schedule.viewTask"));
  button.onclick=()=>open(task.id);
  return button;
}
