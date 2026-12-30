/** Inclusive provider counts. Cache and reasoning are subsets of input and output. */
export interface TokenCounts {
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens?: number | null;
  cache_write_tokens?: number | null;
  reasoning_tokens?: number | null;
}

export function isCount(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

export function readTokenCounts(value: unknown): TokenCounts | undefined {
  if (!value || typeof value !== "object") return;
  const tokens = value as TokenCounts;
  const {input_tokens:input, output_tokens:output, cache_read_tokens:read, cache_write_tokens:write,
    reasoning_tokens:reasoning} = tokens;
  if (isCount(input) && isCount(output) && Number.isSafeInteger(input + output) &&
      (read == null || isCount(read)) && (write == null || isCount(write)) &&
      (read ?? 0) + (write ?? 0) <= input &&
      (reasoning == null || (isCount(reasoning) && reasoning <= output))) return tokens;
}

function addSubset(a?: number | null, b?: number | null) {
  return a == null || b == null ? undefined : a + b;
}

function sum(a: TokenCounts, b: TokenCounts): TokenCounts | undefined {
  const input_tokens = a.input_tokens + b.input_tokens;
  const output_tokens = a.output_tokens + b.output_tokens;
  if (!Number.isSafeInteger(input_tokens + output_tokens)) return;
  return {
    input_tokens, output_tokens,
    cache_read_tokens: addSubset(a.cache_read_tokens, b.cache_read_tokens),
    cache_write_tokens: addSubset(a.cache_write_tokens, b.cache_write_tokens),
    reasoning_tokens: addSubset(a.reasoning_tokens, b.reasoning_tokens),
  };
}

export type TurnEnd = {status:"completed"; at_ms:number} |
  {status:"failed" | "partial_failed"; code:string; diagnostic?:string} |
  {status:"blocked" | "cancelled" | "interrupted" | "max_tokens"};

export function branchable(end?:TurnEnd) {
  switch (end?.status) {
    case "completed": case "cancelled": case "failed": case "partial_failed":
    case "max_tokens": case "blocked": return true;
    case "interrupted": case undefined: return false;
  }
}

export interface TurnUsagePart {
  admitted_ms?: number;
  end?: TurnEnd;
  started: number;
  settled: number;
  tokens?: TokenCounts;
}
export type TurnUsagePage = Record<string, TurnUsagePart>;

function combine(part: TurnUsagePart, settled: number, tokens?: TokenCounts) {
  if (!settled) return;
  part.tokens = part.settled === 0 ? tokens : part.tokens && tokens && sum(part.tokens, tokens);
  part.settled += settled;
}

/** One selection's contiguous history, extended backwards by pages and forwards by durable Facts. */
export class TurnUsageWindow {
  readonly #parts = new Map<string, TurnUsagePart & {invalid?: true}>();

  #version = 0;
  get version() { return this.#version; }

  clear() {
    if (this.#parts.size) {
      this.#parts.clear();
      this.#version++;
    }
  }

  #part(turn: string) {
    this.#version++;
    let part = this.#parts.get(turn);
    if (!part) {
      part = {started:0, settled:0};
      this.#parts.set(turn, part);
    }
    return part;
  }

  include(page?: TurnUsagePage) {
    if (!page) return;
    for (const [turn, row] of Object.entries(page)) {
      const part = this.#part(turn);
      if (!row || !isCount(row.started) || !isCount(row.settled)) {
        part.invalid = true;
        continue;
      }
      part.admitted_ms ??= row.admitted_ms;
      part.end ??= row.end;
      part.started += row.started;
      combine(part, row.settled, readTokenCounts(row.tokens));
    }
  }

  admit(turn: string, at: number) { this.#part(turn).admitted_ms = at; }

  start(turn: string) { this.#part(turn).started++; }

  settle(turn: string, tokens?: TokenCounts) { combine(this.#part(turn), 1, tokens); }

  finish(turn: string, end: TurnEnd) { this.#part(turn).end = end; }

  result(turn: string): Readonly<TurnUsagePart> | undefined { return this.#parts.get(turn); }

  answered(turn: string) {
    const part = this.#parts.get(turn);
    return part?.end?.status === "completed" && part.admitted_ms !== undefined;
  }

  complete(turn: string) {
    const part = this.#parts.get(turn);
    if (part?.admitted_ms !== undefined && !part.invalid && part.end && part.started === part.settled) return part.tokens;
  }
}

export interface SessionTiming {
  turns: number;
  timed_attempts: number;
  model_ms: number;
  first_token_attempts: number;
  first_token_ms: number;
  decode_ms: number;
  decode_output_tokens: number;
}

export interface ContextComposition {
  system: number;
  tools: number;
  messages: number;
}

export interface SessionMetrics {
  sessionId: string;
  context?: {used: number; window: number; composition?:ContextComposition};
  tokens?: TokenCounts;
  timing?: SessionTiming;
  attempts?: number;
  failedAttempts?: number;
  incomplete?: boolean;
}

export interface MetricsRead {
  complete: boolean;
  summary: {
    through_seq: number;
    attempts: number;
    reported_attempts: number;
    failed_attempts: number;
    tokens: TokenCounts;
    timing: SessionTiming;
    last_context?: {
      input_tokens: number;
      composition?:ContextComposition;
      description: {profile: {context_window_tokens: number}};
    } | null;
  };
}

export function outputSpeed(timing?: SessionTiming): number | undefined {
  if (timing && isCount(timing.decode_ms) && timing.decode_ms > 0 && isCount(timing.decode_output_tokens)) {
    return timing.decode_output_tokens / timing.decode_ms * 1000;
  }
}

export function cacheHitPercent(tokens: TokenCounts, places: 0 | 1 = 0): string | undefined {
  const {input_tokens: total, cache_read_tokens: hits} = tokens;
  if (!total || hits == null) return;
  if (hits === total) return "100";

  const scale = places ? 1000 : 100;
  if (total * scale * 2 <= Number.MAX_SAFE_INTEGER) {
    const rounded = Math.round(hits * scale / total);
    if (rounded < scale) return String(rounded / (scale / 100));
  }

  // Large totals and near-full hits need exact half-up rounding. Increase
  // precision only until the missed tokens affect the displayed percentage.
  const numerator = BigInt(hits);
  const denominator = BigInt(total);
  let units = BigInt(scale);
  for (let digits: number = places; ; digits++, units *= 10n) {
    const rounded = (numerator * units + denominator / 2n) / denominator;
    if (rounded === units) continue;
    const text = String(rounded).padStart(digits + 1, "0");
    if (!digits) return text;
    return (text.slice(0, -digits) + "." + text.slice(-digits)).replace(/\.0$/, "");
  }
}
