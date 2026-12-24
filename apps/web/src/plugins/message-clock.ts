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

export function formatTimestampClock(timestampMs?: number): { dateTime: string; label: string } | undefined {
  if (timestampMs === undefined) return undefined;
  const date = new Date(timestampMs);
  if (Number.isNaN(date.getTime())) return undefined;
  return { dateTime: date.toISOString(), label: formatClock(date, new Date()) };
}

export function transcriptClocks(transcript: HTMLElement) {
  let today: Date;
  let timer: ReturnType<typeof setTimeout> | undefined;
  function schedule() {
    today = new Date();
    const midnight = new Date(today);
    midnight.setHours(24, 0, 0, 0);
    timer = setTimeout(() => {
      timer = undefined;
      const clocks = transcript.querySelectorAll<HTMLTimeElement>(".rsi-entry-actions time");
      if (!clocks.length) return;
      schedule();
      for (const clock of clocks) clock.textContent = formatClock(new Date(clock.dateTime), today);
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
