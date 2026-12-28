export function isDecimalU64(value: unknown): value is string {
  return typeof value === "string" && /^(0|[1-9]\d{0,19})$/.test(value)
    && (value.length < 20 || value <= "18446744073709551615");
}
