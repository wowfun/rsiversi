import { t } from "../kernel/i18n.ts";

function formatClock(date: Date, today: Date): string {
  const hour = String(date.getHours()).padStart(2, "0");
  const minute = String(date.getMinutes()).padStart(2, "0");
  const clock = `${hour}:${minute}`;
  const y = date.getFullYear(), m = date.getMonth() + 1, d = date.getDate();
  const sameYear = y === today.getFullYear();
  if (sameYear && m === today.getMonth() + 1 && d === today.getDate()) return clock;
  return `${t(sameYear ? "message.monthDay" : "message.yearMonthDay", { y, m, d })} ${clock}`;
}

export type AppendClock = ReturnType<typeof transcriptClocks>["append"];

export function transcriptClocks(shell: HTMLElement) {
  let today: Date;
  let timer: ReturnType<typeof setTimeout> | undefined;
  function schedule() {
    today = new Date();
    const midnight = new Date(today);
    midnight.setHours(24, 0, 0, 0);
    timer = setTimeout(() => {
      timer = undefined;
      const clocks = shell.querySelectorAll<HTMLTimeElement>(".rsi-entry-actions > time, .rsi-entry-readings > time, .rsi-turn-trigger-title > time");
      if (!clocks.length) return;
      schedule();
      for (const clock of clocks) {
        const label = formatClock(new Date(clock.dateTime), today);
        if (clock.textContent !== label) clock.textContent = label;
      }
    }, midnight.getTime() - today.getTime());
  }
  return {
    append(actions: HTMLElement, timestampMs?: number) {
      if (timestampMs === undefined) return;
      const date = new Date(timestampMs);
      if (Number.isNaN(date.getTime())) return;
      if (timer === undefined) schedule();
      const clock = actions.ownerDocument.createElement("time");
      clock.dateTime = date.toISOString();
      clock.textContent = formatClock(date, today);
      actions.append(clock);
    },
    dispose() { clearTimeout(timer); },
  };
}
