import { t } from "../kernel/i18n.ts";

export function durationLabel(seconds: number): string {
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor(seconds / 60) % 60;
  return (hours ? hours + t("duration.h") : "") +
    (seconds >= 60 ? minutes + t("duration.m") : "") + seconds % 60 + t("duration.s");
}
