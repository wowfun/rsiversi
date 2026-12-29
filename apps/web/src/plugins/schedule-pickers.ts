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
  const name = t(kind === "date" ? "schedule.pickDate" : kind === "zone" ? "schedule.pickZone" : "schedule.pickClock");
  trigger.setAttribute("aria-label", name);
  trigger.setAttribute("aria-haspopup", "dialog");
  trigger.append(icon(doc, kind === "time" ? "clock" : "chevron-down"));
  const host = doc.createElement("div");
  host.className = "rsi-schedule-picker";
  const popup = doc.createElement("div");
  popup.className = "rsi-schedule-picker-content";
  popup.popover = "auto";
  popup.setAttribute("role", "dialog");
  popup.setAttribute("aria-label", name);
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
    search.placeholder = t("schedule.findZone");
    search.setAttribute("aria-label", search.placeholder);
    search.spellcheck = false;
    const choices = doc.createElement("select");
    choices.size = 7;
    choices.setAttribute("aria-label", t("schedule.zone"));
    const selected = input.value;
    let current: HTMLOptionElement | undefined;
    const zones = ["UTC", ...Intl.supportedValuesOf("timeZone")].map(name => {
      const option = doc.createElement("option");
      option.textContent = name;
      choices.append(option);
      if (name === selected) current = option;
      return {option, key:name.toLowerCase()};
    });
    const empty = doc.createElement("option");
    empty.textContent = t("composer.noMatches");
    empty.hidden = empty.disabled = true;
    choices.append(empty);
    choices.selectedIndex = current?.index ?? 0;
    function filter() {
      const query = search.value.toLowerCase().trim().replaceAll(" ", "_");
      let first: HTMLOptionElement | undefined;
      for (const {option, key} of zones) {
        const match = key.includes(query);
        option.toggleAttribute("hidden", !match);
        if (match) first ??= option;
      }
      empty.toggleAttribute("hidden", !!first);
      choices.selectedIndex = current && !current.hidden ? current.index : first?.index ?? -1;
    }
    search.oninput = filter;
    search.onkeydown = choices.onkeydown = event => {
      if (event.isComposing) return;
      if (event.key === "ArrowDown" && event.target === search) {
        event.preventDefault();
        if (choices.value) choices.focus();
      } else if (event.key === "Enter") {
        event.preventDefault();
        if (choices.value) pick(choices.value);
      }
    };
    function chooseRow(event: Event) {
      const row = event.target;
      if (row instanceof HTMLOptionElement && !row.disabled) {
        event.preventDefault();
        pick(row.value);
      }
    }
    choices.onclick = chooseRow;
    choices.onpointerup = event => {
      // A touch scroll cancels the pointer. On a tap Chromium skips the
      // option click, and closing before touchend clicks through the popup.
      if (event.pointerType === "touch") choices.addEventListener("touchend", chooseRow, {once:true});
    };
    popup.classList.add("rsi-schedule-zones");
    popup.replaceChildren(search,choices);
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
    const last = new Date(year, month + 1, 0).getDate();
    let focused = Math.min(current.getDate(), last);
    const language = localeStore.getSnapshot();
    const bar = doc.createElement("header");
    const title = doc.createElement("strong");
    title.textContent = new Intl.DateTimeFormat(language, {year:"numeric",month:"long"}).format(current);
    function step(offset: number) {
      const button = doc.createElement("button");
      button.type = "button";
      button.setAttribute("aria-label", t(offset < 0 ? "schedule.previousMonth" : "schedule.nextMonth"));
      button.append(icon(doc, offset < 0 ? "back" : "chevron-right"));
      button.onclick = () => {
        const last = new Date(year, month + offset + 1, 0).getDate();
        calendar(new Date(year, month + offset, Math.min(focused, last)));
      };
      return button;
    }
    bar.append(step(-1),title,step(1));
    const grid = doc.createElement("div");
    grid.className = "rsi-schedule-calendar";
    const label = new Intl.DateTimeFormat(language,{dateStyle:"full"});
    const {names} = scheduleWeekdays();
    for (const name of names) {
      const day = doc.createElement("span");
      day.textContent = name;
      grid.append(day);
    }
    const today = localParts(new Date()).date;
    const prefix = localParts(current).date.slice(0, 8);
    const date = new Date(current);
    for (let day = 1; day <= last; day++) {
      const cell = doc.createElement("button");
      cell.type = "button";
      date.setDate(day);
      const value = prefix + String(day).padStart(2, "0");
      const weekday = (date.getDay() + 6) % 7;
      cell.dataset.weekday = names[weekday];
      if (value === today) cell.setAttribute("aria-current", "date");
      cell.setAttribute("aria-label", label.format(date));
      cell.setAttribute("aria-pressed", String(input.value === value));
      cell.textContent = String(day);
      cell.tabIndex = day === focused ? 0 : -1;
      if (day === 1) grid.style.setProperty("--first-day", String(weekday + 1));
      cell.onclick = () => pick(value);
      grid.append(cell);
    }
    const days = grid.getElementsByTagName("button");
    grid.onkeydown = event => {
      let delta: number;
      switch (event.key) {
        case "ArrowLeft": delta = -1; break;
        case "ArrowRight": delta = 1; break;
        case "ArrowUp": case "ArrowDown":
          delta = Number(getComputedStyle(grid).getPropertyValue("--columns")) * (event.key === "ArrowUp" ? -1 : 1);
          break;
        default: return;
      }
      event.preventDefault();
      const next = focused + delta;
      const cell = days[next - 1];
      if (!cell) return calendar(new Date(year, month, next));
      days[focused - 1]!.tabIndex = -1;
      focused = next;
      cell.tabIndex = 0;
      cell.focus();
    };
    popup.replaceChildren(bar, grid);
    days[focused - 1]!.focus();
  }
  popup.ontoggle = event => {
    if (event.newState !== "open") { popup.replaceChildren(); return; }
    if (kind === "time") clock();
    else if (kind === "zone") zone();
    else {
      const parsed = new Date(input.value + "T12:00");
      calendar(Number.isFinite(parsed.getTime()) ? parsed : new Date());
    }
  };
  popup.onkeydown = event => { if (event.key === "Escape") event.stopPropagation(); };
}
