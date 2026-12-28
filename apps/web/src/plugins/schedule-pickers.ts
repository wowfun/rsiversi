import { localeStore, t } from "../kernel/i18n.ts";
import { icon } from "../primitives/icon.ts";

let week: { language: string; names: readonly string[]; separator: string } | undefined;

export function scheduleWeekdays() {
  const language = localeStore.getSnapshot();
  if (week?.language === language) return week;
  const weekday = new Intl.DateTimeFormat(language, {weekday:"short", timeZone:"UTC"});
  // The rule's low bit is Monday. Start at a Monday regardless of the browser zone.
  const names = Array.from({length:7}, (_, index) => weekday.format(Date.UTC(2024, 0, 1 + index)));
  week = {language, names, separator: language === "zh-CN" ? "、" : ", "};
  return week;
}

/** Position within the visible workbench, including the narrow-screen drawer. */
export function placeSchedulePopover(trigger: HTMLElement, popover: HTMLElement) {
  const rect = trigger.getBoundingClientRect();
  const {clientWidth, clientHeight} = trigger.ownerDocument.documentElement;
  const above = rect.bottom + 6 + popover.offsetHeight > clientHeight - 8 && rect.top > clientHeight - rect.bottom;
  popover.style.top = Math.max(8, above ? rect.top - popover.offsetHeight - 6 : rect.bottom + 6) + "px";
  popover.style.left = Math.max(8, Math.min(rect.right - popover.offsetWidth, clientWidth - popover.offsetWidth - 8)) + "px";
}

export function localParts(date: Date) {
  const [day, clock] = new Date(date.getTime() - date.getTimezoneOffset() * 60000).toISOString().split("T");
  return {date: day!, time: clock!.slice(0, 5)};
}

export function schedulePicker(input: HTMLInputElement, kind: "date" | "time" | "zone") {
  const doc = input.ownerDocument;
  const trigger = doc.createElement("button");
  trigger.type = "button";
  trigger.className = "rsi-btn-ghost";
  trigger.dataset.action = "pick-" + kind;
  trigger.setAttribute("aria-label", t(kind === "date" ? "schedule.pickDate" : kind === "zone" ? "schedule.pickZone" : "schedule.pickClock"));
  trigger.append(icon(doc, kind === "time" ? "clock" : "chevron-down"));
  const host = doc.createElement("div");
  host.className = "rsi-schedule-picker";
  const popup = doc.createElement("div");
  popup.className = "rsi-schedule-picker-content";
  popup.popover = "auto";
  trigger.popoverTargetElement = popup;
  input.replaceWith(host);
  host.append(input, trigger, popup);
  if (kind === "zone") {
    input.spellcheck = false;
    input.autocomplete = "off";
  } else {
    input.placeholder = kind === "date" ? "YYYY-MM-DD" : "HH:MM";
    input.pattern = kind === "date" ? "[0-9]{4}-[0-9]{2}-[0-9]{2}" : "([01][0-9]|2[0-3]):[0-5][0-9]";
  }
  popup.oninput = event => event.stopPropagation();
  function pick(value: string) {
    input.value = value;
    input.dispatchEvent(new Event("input", {bubbles:true}));
    popup.hidePopover();
    trigger.focus();
  }
  function zone() {
    const search = doc.createElement("input");
    search.type = "search";
    search.setAttribute("aria-label", t("schedule.pickZone"));
    const choices = doc.createElement("select");
    choices.size = 7;
    choices.setAttribute("aria-label", t("schedule.zone"));
    const all = ["UTC", ...Intl.supportedValuesOf("timeZone")];
    function filter() {
      const query = search.value.toLowerCase().trim().replaceAll(" ", "_");
      choices.replaceChildren();
      for (const name of all) {
        if (query && !name.toLowerCase().includes(query)) continue;
        const option = doc.createElement("option");
        option.textContent = name;
        option.selected = name === input.value;
        choices.append(option);
      }
      if (choices.selectedIndex < 0 && choices.length) choices.selectedIndex = 0;
    }
    search.oninput = filter;
    search.onkeydown = event => {
      if (event.key === "ArrowDown") {
        event.preventDefault();
        choices.focus();
      } else if (event.key === "Enter") {
        event.preventDefault();
        if (choices.value) pick(choices.value);
      }
    };
    choices.onkeydown = event => {
      if (event.key === "Enter") {
        event.preventDefault();
        if (choices.value) pick(choices.value);
      }
    };
    choices.onclick = () => { if (choices.value) pick(choices.value); };
    popup.classList.add("rsi-schedule-zones");
    popup.replaceChildren(search,choices);
    filter();
    search.focus();
  }
  function clock() {
    const controls = doc.createElement("div");
    controls.className = "rsi-schedule-clock";
    const values = input.value.split(":");
    const [hour, minute] = [24, 60].map((count, index) => {
      const part = doc.createElement("select");
      part.size = 5;
      part.setAttribute("aria-label", t(index ? "schedule.minute" : "schedule.hour"));
      for (let n = 0; n < count; n++) {
        const value = String(n).padStart(2, "0");
        const option = doc.createElement("option");
        option.textContent = value;
        option.selected = value === values[index];
        part.append(option);
      }
      controls.append(part);
      return part;
    });
    const done = doc.createElement("button");
    done.type = "button";
    done.className = "rsi-btn";
    done.textContent = t("schedule.pickClock");
    done.onclick = () => pick(hour!.value + ":" + minute!.value);
    controls.onkeydown = event => {
      if (event.key === "Enter") {event.preventDefault(); done.click();}
    };
    popup.replaceChildren(controls, done);
    hour!.focus();
  }
  function calendar(current: Date) {
    const year = current.getFullYear(), month = current.getMonth();
    const language = localeStore.getSnapshot();
    const bar = doc.createElement("header");
    const title = doc.createElement("strong");
    title.textContent = new Intl.DateTimeFormat(language, {year:"numeric",month:"long"}).format(current);
    function step(offset: number) {
      const button = doc.createElement("button");
      button.type = "button";
      button.setAttribute("aria-label", t(offset < 0 ? "schedule.previousMonth" : "schedule.nextMonth"));
      button.append(icon(doc, offset < 0 ? "back" : "chevron-right"));
      button.onclick = () => calendar(new Date(year, month + offset, 1));
      return button;
    }
    bar.append(step(-1),title,step(1));
    const grid = doc.createElement("div");
    grid.className = "rsi-schedule-calendar";
    const label = new Intl.DateTimeFormat(language,{dateStyle:"full"});
    for (const name of scheduleWeekdays().names) {
      const day = doc.createElement("span");
      day.textContent = name;
      grid.append(day);
    }
    const last = new Date(year, month + 1, 0).getDate();
    for (let day = 1; day <= last; day++) {
      const cell = doc.createElement("button");
      cell.type = "button";
      const date = new Date(year, month, day);
      const value = localParts(date).date;
      cell.setAttribute("aria-label", label.format(date));
      cell.setAttribute("aria-pressed", String(input.value === value));
      cell.textContent = String(day);
      cell.tabIndex = day === Math.min(current.getDate(), last) ? 0 : -1;
      if (day === 1) cell.style.gridColumnStart = String((date.getDay() + 6) % 7 + 1);
      cell.onclick = () => pick(value);
      grid.append(cell);
    }
    grid.onkeydown = event => {
      const delta = ({ArrowLeft:-1,ArrowRight:1,ArrowUp:-7,ArrowDown:7} as Record<string,number>)[event.key];
      if (!delta) return;
      event.preventDefault();
      calendar(new Date(year, month, Number((event.target as HTMLElement).textContent) + delta));
    };
    popup.replaceChildren(bar, grid);
    grid.querySelector<HTMLButtonElement>("button[tabindex='0']")?.focus({preventScroll:true});
  }
  popup.ontoggle = event => {
    if (event.newState !== "open") { popup.replaceChildren(); return; }
    if (kind === "time") clock();
    else if (kind === "zone") zone();
    else {
      const parsed = new Date(input.value + "T12:00");
      calendar(Number.isFinite(parsed.getTime()) ? parsed : new Date());
    }
    placeSchedulePopover(trigger,popup);
  };
  popup.onkeydown = event => { if (event.key === "Escape") event.stopPropagation(); };
}
