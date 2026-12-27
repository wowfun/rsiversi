import type { SessionMetrics } from "../../models/usage.ts";

export function formatTokenCount(value: number): string {
  if (!Number.isFinite(value) || value < 0) return "0";
  const rounded = Math.round(value);
  if (rounded < 1_000) return String(rounded);
  if (rounded < 100_000) return `${(rounded / 1_000).toFixed(1).replace(/\.0$/, "")}K`;
  if (rounded < 1_000_000) return `${Math.round(rounded / 1_000)}K`;
  if (rounded < 100_000_000) return `${(rounded / 1_000_000).toFixed(1).replace(/\.0$/, "")}M`;
  return `${Math.round(rounded / 1_000_000)}M`;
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
