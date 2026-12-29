import type { SessionMetrics } from "../../models/usage.ts";

export function formatTokenCount(value: number): string {
  if (value < 1_000) return String(value);
  const unit = value < 1_000_000 ? 1_000 : 1_000_000;
  const count = value < 100 * unit ? Math.round(value / (unit / 10)) / 10 : Math.round(value / unit);
  return count + (unit === 1_000 ? "K" : "M");
}

// Both supported locales group decimal counts in threes.
const countsFormat = new Intl.NumberFormat("en");
export const formatGroupedCount = countsFormat.format;

export function contextReading({used, window}: NonNullable<SessionMetrics["context"]>) {
  const percent = Math.min(100, used / window * 100);
  const rounded = Math.round(percent);
  const label = rounded === 0 && used > 0 ? "<1" : rounded === 100 && used < window ? ">99" : String(rounded);
  const counts = formatGroupedCount(used) + " / " + formatGroupedCount(window);
  return {percent, label, counts};
}
