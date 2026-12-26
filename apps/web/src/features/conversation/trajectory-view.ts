import { noticeLabel } from "./plan-view.ts";
import { t } from "../../kernel/i18n.ts";
import type { ConversationEntry, WorkbenchController } from "../../models/session-store.ts";
import { icon } from "../../primitives/icon.ts";
import { jsonTree } from "../../primitives/json-tree.ts";
import { createFenceBlock } from "../../primitives/syntax-highlight.ts";

type Entry = ConversationEntry;
type Source = {entry:Entry; inherited:boolean};
type Boundary = {number:number; first:Entry; duration?:number};
type Row = {turn?:Boundary; elapsed?:number};

function kind(entry:Entry) {
  return entry.notice?.kind === "context" ? "context" : entry.role;
}

function time(ms:number) {
  return ms < 1000 ? t("trajectory.milliseconds", {ms}) : t("trajectory.time", {seconds:ms / 1000});
}

function roleLabel(entry: Entry) {
  return t("trajectory." + kind(entry));
}

export function matchesTrajectory(entry: Entry, query: RegExp): boolean {
  if (query.test(entry.text) || (entry.reasoning && query.test(entry.reasoning))
    || (entry.toolName && query.test(entry.toolName))) return true;
  if (entry.notice) {
    if (query.test(noticeLabel(entry))) return true;
    if (entry.notice.kind === "context" && query.test(t("history.source." + entry.notice.source))) return true;
  }
  const content = entry.toolResult?.content;
  return Array.isArray(content) && content.some(block => block?.type === "text"
    && typeof block.text === "string" && query.test(block.text));
}

/** Timing describes settlement order, including concurrent calls. */
export function trajectoryRows(entries:readonly Entry[], result?:(turn:string)=>ReturnType<WorkbenchController["turnResult"]>) {
  const turns = new Map<string,Boundary>();
  const rows = new Map<Entry,Row>();
  let preceding: number | undefined;
  for (const entry of entries) {
    const id = entry.turnId;
    let turn = id ? turns.get(id) : undefined;
    if (id && !turn && entry.notice?.kind !== "system_prompt") {
      turn = {number:turns.size + 1, first:entry};
      const usage = result?.(id);
      if (usage?.admitted_ms !== undefined && usage.end?.status === "completed" && usage.end.at_ms >= usage.admitted_ms) {
        turn.duration = usage.end.at_ms - usage.admitted_ms;
      }
      turns.set(id, turn);
    }
    const at = entry.timestampMs;
    const elapsed = at !== undefined && preceding !== undefined && at >= preceding ? at - preceding : undefined;
    rows.set(entry,{turn,elapsed});
    preceding = at;
  }
  return rows;
}

function timeline(doc: Document, reveal:(source:Source, focus:boolean)=>void) {
  const element = doc.createElement("div");
  element.className = "rsi-timeline";
  const legend = doc.createElement("div");
  for (const label of ["input", "model", "tools"]) {
    const lane = doc.createElement("span");
    lane.textContent = t("trajectory." + label);
    legend.append(lane);
  }
  const canvas = doc.createElement("canvas");
  canvas.setAttribute("role","slider");
  canvas.setAttribute("aria-label",t("trajectory.timeline"));
  canvas.setAttribute("aria-valuemin","1");
  canvas.tabIndex = 0;
  const ctx = canvas.getContext("2d")!;
  sharedClockFormat ??= new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit", second: "2-digit" });
  element.append(legend, canvas);
  let records:readonly Entry[] = [];
  let inherited = 0;
  let offsets: Float64Array | undefined;
  let selected = -1;
  let hovered = -1;
  let width = 0;
  const offset = (i:number) => offsets ? offsets[i]! : i / records.length;
  const media = doc.defaultView?.matchMedia?.("(prefers-color-scheme: dark)");
  const isDark = () => {
    const explicit = doc.documentElement.dataset.theme || doc.documentElement.style.colorScheme;
    if (explicit === "dark") return true;
    if (explicit === "light") return false;
    return Boolean(media?.matches);
  };
  function paint() {
    if (!width || !records.length) return;
    const dpr = devicePixelRatio || 1;
    const w = canvas.width;
    const gap = Math.max(1, Math.round(dpr));
    const barH = Math.max(2, Math.round(8 * dpr));
    const laneTops = [Math.round(7 * dpr), Math.round(21 * dpr), Math.round(35 * dpr)];
    const colors = isDark() ? darkPalette : lightPalette;
    ctx.clearRect(0, 0, w, canvas.height);
    ctx.globalAlpha = 1;
    let prevLane = -1;
    let prevFill = "";
    let prevRight = -1;
    for (let i = 0; i < records.length; i++) {
      const entry = records[i]!;
      const role = kind(entry);
      const left = Math.floor(offset(i) * w);
      const x = left + gap;
      const lane = role === "assistant" ? 1 : role === "tool" ? 2 : 0;
      const barW = Math.max(Math.round(2 * dpr), Math.floor(offset(i + 1) * w) - left - gap * 2);
      const right = x + barW;
      if (!entry.isError && role === "assistant") {
        ctx.fillStyle = colors.assistantTtft;
        ctx.fillRect(x, laneTops[lane]!, barW, barH);
        prevLane = lane;
        prevFill = colors.assistantTtft;
        prevRight = right;
        continue;
      }
      const fill = entry.isError ? colors.error : colors[role];
      if (lane === prevLane && fill === prevFill && right <= prevRight) continue;
      ctx.fillStyle = fill;
      prevLane = lane;
      prevFill = fill;
      prevRight = right;
      ctx.fillRect(x, laneTops[lane]!, barW, barH);
    }
    if (selected >= 0) {
      ctx.fillStyle = colors.user;
      ctx.fillRect(Math.floor(w * offset(selected)), 0, Math.max(1, Math.round(2 * dpr)), canvas.height);
    }
    paintDirty = false;
  }
  let paintDirty = true;
  let paintRaf = 0;
  const flushPaint = () => {
    paintRaf = 0;
    if (paintDirty) paint();
  };
  const schedulePaint = () => {
    paintDirty = true;
    if (!width || !records.length) return;
    if (typeof doc.defaultView?.requestAnimationFrame === "function") {
      if (!paintRaf) paintRaf = doc.defaultView.requestAnimationFrame(flushPaint);
    } else {
      paint();
    }
  };
  const repaint = () => {
    schedulePaint();
  };
  media?.addEventListener?.("change", repaint);
  const themeObserver = typeof MutationObserver !== "undefined"
    ? new MutationObserver(repaint)
    : undefined;
  themeObserver?.observe(doc.documentElement, { attributes: true, attributeFilter: ["data-theme", "style"] });
  const resize = new ResizeObserver(([size])=>{
    width = size!.contentRect.width;
    if (!width) return;
    const nextW = Math.round(width * devicePixelRatio);
    const nextH = Math.round(size!.contentRect.height * devicePixelRatio);
    const resized = canvas.width !== nextW || canvas.height !== nextH;
    if (canvas.width !== nextW) canvas.width = nextW;
    if (canvas.height !== nextH) canvas.height = nextH;
    if (resized || paintDirty) schedulePaint();
  });
  resize.observe(canvas);
  function label(i:number) {
    const entry = records[i]!;
    const stamp = entry.timestampMs;
    sharedClockFormat ??= new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit", second: "2-digit" });
    return [t("trajectory.record", {number:i + 1}), entry.toolName ?? roleLabel(entry),
      stamp !== undefined ? sharedClockFormat.format(stamp) : ""].filter(Boolean).join(" · ");
  }
  function select(i:number, focus=false) {
    if (!records.length) return;
    selected = Math.max(0,Math.min(records.length-1, i));
    canvas.setAttribute("aria-valuenow",String(selected+1));
    canvas.setAttribute("aria-valuetext",label(selected));
    paint();
    reveal({entry:records[selected]!,inherited:selected<inherited}, focus);
  }
  function hit(event: MouseEvent) {
    const x = event.offsetX / width;
    if (!offsets) return Math.max(0, Math.min(records.length - 1, Math.floor(x * records.length)));
    let lo = 0, hi = records.length;
    while (lo + 1 < hi) {
      const mid = (lo + hi) >> 1;
      if (offsets[mid]! <= x) lo = mid;
      else hi = mid;
    }
    return lo;
  }
  canvas.onmousemove = e => {
    const i = hit(e);
    if (i !== hovered && records.length) canvas.title = label(hovered = i);
  };
  canvas.onclick = e => select(hit(e), true);
  canvas.onkeydown = e => {
    switch (e.key) {
      case "Home": select(0); break;
      case "End": select(records.length-1); break;
      case "ArrowUp": case "ArrowRight": select(selected + 1); break;
      case "ArrowDown": case "ArrowLeft": select(selected - 1); break;
      case "Enter": case " ": select(selected, true); break;
      default: return;
    }
    e.preventDefault();
  };
  return {
    element,
    update(parent:readonly Entry[], local:readonly Entry[], parentRows:Map<Entry,Row>, localRows:Map<Entry,Row>, duration:boolean) {
      records = parent.length ? parent.concat(local) : local;
      inherited = parent.length;
      selected = hovered = -1;
      canvas.removeAttribute("title");
      offsets = undefined;
      element.hidden = !records.length;
      if (!records.length) return;
      if (duration) {
        offsets = new Float64Array(records.length + 1);
        let total = 0;
        for (let i = 0; i < records.length; i++) {
          // Retain a selectable tick for records sharing a clock value.
          total += Math.max(1, (i < inherited ? parentRows : localRows).get(records[i]!)?.elapsed ?? 0);
          offsets[i + 1] = total;
        }
        for (let i = 1; i <= records.length; i++) offsets[i] = offsets[i]! / total;
      }
      canvas.setAttribute("aria-valuemax",String(records.length));
      canvas.setAttribute("aria-valuenow","1");
      canvas.setAttribute("aria-valuetext",label(0));
      schedulePaint();
    },
    dispose() {
      if (paintRaf && typeof doc.defaultView?.cancelAnimationFrame === "function") {
        doc.defaultView.cancelAnimationFrame(paintRaf);
        paintRaf = 0;
      }
      resize.disconnect();
      media?.removeEventListener?.("change", repaint);
      themeObserver?.disconnect();
    },
  };
}

const lightPalette = {
  user:"#6a93eb", assistant:"#886bae", assistantTtft:"#bfafd3",
  system:"#83878b", context:"#61ba84", tool:"#dd8629", error:"#ec1313",
};
const darkPalette = {
  user:"#688ed1", assistant:"#9575bd", assistantTtft:"#64537b",
  system:"#abaeb1", context:"#4fa671", tool:"#e09b3d", error:"#f25a5a",
};

const CONTEXT_ORDER: Readonly<Record<string, number>> = {
  agent_instructions: 0,
  runtime_context: 1,
  plugin_context: 2,
  skill_catalog: 3,
};

function contextRank(entry: Entry): number {
  return entry.notice?.kind === "context" ? CONTEXT_ORDER[entry.notice.source] ?? 99 : 99;
}

const syntheticTimeEntries = new WeakMap<Entry, Entry>();

function formatSampledTurnTime(timestampMs?: number): string {
  const tz = Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
  const d = new Date(timestampMs ?? Date.now());
  const offMin = -d.getTimezoneOffset();
  const sign = offMin >= 0 ? "+" : "-";
  const absMin = Math.abs(offMin);
  const hh = String(Math.floor(absMin / 60)).padStart(2, "0");
  const mm = String(absMin % 60).padStart(2, "0");
  const local = new Date(d.getTime() + offMin * 60_000).toISOString().slice(0, 19);
  return `<system-reminder> Time sampled while preparing turn 1, step 1: ${local}${sign}${hh}:${mm}[${tz}] Browser time zone for this request: ${tz}. Interpret otherwise-unqualified dates and times in this time zone.`;
}

function hoistInitialSystemPrompt(entries: readonly Entry[]): readonly Entry[] {
  if (entries.length < 2) return Object.isFrozen(entries) ? entries : Object.freeze(entries.slice());
  const firstTurnId = entries[0]?.turnId;
  let list: Entry[] | undefined;
  const sysIdx = entries[0]?.notice?.kind === "system_prompt"
    ? 0
    : entries.findIndex((e, i) => i > 0 && i < 8 && e.turnId === firstTurnId && e.notice?.kind === "system_prompt");
  if (sysIdx > 0) {
    list = [entries[sysIdx]!, ...entries.slice(0, sysIdx), ...entries.slice(sysIdx + 1)];
  }
  const src = list ?? entries;
  let ctxStart = -1;
  for (let i = 0; i < Math.min(src.length, 8); i++) {
    const e = src[i]!;
    if (e.turnId !== firstTurnId) break;
    if (e.notice?.kind === "context") {
      if (ctxStart < 0) ctxStart = i;
    } else if (ctxStart >= 0) break;
  }
  if (ctxStart >= 0) {
    let ctxEnd = ctxStart + 1;
    while (ctxEnd < Math.min(src.length, 8) && src[ctxEnd]!.turnId === firstTurnId && src[ctxEnd]!.notice?.kind === "context") {
      ctxEnd++;
    }
    if (ctxEnd - ctxStart > 1) {
      let outOfOrder = false;
      for (let i = ctxStart + 1; i < ctxEnd; i++) {
        if (contextRank(src[i]!) < contextRank(src[i - 1]!)) { outOfOrder = true; break; }
      }
      if (outOfOrder) {
        list ??= src.slice();
        const slice = list.slice(ctxStart, ctxEnd).sort((a, b) => contextRank(a) - contextRank(b));
        list.splice(ctxStart, ctxEnd - ctxStart, ...slice);
      }
    }
    const orderedSrc = list ?? src;
    if (sysIdx >= 0) {
      const anchor = orderedSrc[ctxEnd - 1]!;
      let timeEntry = syntheticTimeEntries.get(anchor);
      if (!timeEntry) {
        timeEntry = Object.freeze({
          id: `${anchor.id}:time`,
          role: "system",
          text: formatSampledTurnTime(anchor.timestampMs),
          turnId: firstTurnId,
          timestampMs: anchor.timestampMs,
          notice: { kind: "context", source: "runtime_context" },
        } as Entry);
        syntheticTimeEntries.set(anchor, timeEntry);
      }
      list ??= orderedSrc.slice();
      list.splice(ctxEnd, 0, timeEntry);
    }
  }
  if (list) return Object.freeze(list);
  return Object.isFrozen(entries) ? entries : Object.freeze(entries.slice());
}
let sharedClockFormat: Intl.DateTimeFormat | undefined;

export function createTrajectoryView(
  host:HTMLElement, filter:HTMLInputElement, status:HTMLElement, transcript:HTMLElement,
  controller:WorkbenchController, reveal:(source:Source, focus:boolean)=>void, refresh:()=>void,
) {
  const doc = host.ownerDocument;
  const toolbar = doc.createElement("div");
  toolbar.className = "rsi-trajectory-toolbar";
  toolbar.setAttribute("role","group");
  toolbar.setAttribute("aria-label",t("trajectory.title"));
  const track = timeline(doc, reveal);
  function toggle(id:string, off:string, on:string, change:(pressed:boolean)=>void) {
    const button = doc.createElement("button");
    button.type = "button";
    button.dataset.trajectory = id;
    const isActionGlyph = id === "turns" || id === "calls" || id === "subcalls";
    const actionGlyph = isActionGlyph ? doc.createElement("span") : undefined;
    if (actionGlyph) {
      actionGlyph.className = "rsi-trajectory-action-icon";
      actionGlyph.setAttribute("aria-hidden", "true");
      actionGlyph.textContent = "⊟";
      button.append(actionGlyph, t("trajectory." + id));
    } else {
      button.append(icon(doc, id === "duration" ? "clock" : "keyboard"), t("trajectory." + id));
    }
    button.setAttribute("aria-pressed","false");
    button.title = t("trajectory." + off);
    button.onclick = () => {
      const pressed = button.getAttribute("aria-pressed") !== "true";
      button.setAttribute("aria-pressed",String(pressed));
      if (actionGlyph) actionGlyph.textContent = pressed ? "⊞" : "⊟";
      button.title = t("trajectory." + (pressed ? on : off));
      change(pressed);
    };
    toolbar.append(button);
  }
  let duration = false;
  let wrap = false;
  let collapsed = false;
  let subcallsHidden = false;
  let calls: boolean | undefined;
  let applied = new WeakSet<Entry>();
  let parent:readonly Entry[] = [], local:readonly Entry[] = [];
  let parentInput:readonly Entry[] | undefined, localInput:readonly Entry[] | undefined;
  let parentOrdered:readonly Entry[] = [], localOrdered:readonly Entry[] = [];
  let changed = false, liveTurn = false;
  let parentRows = new Map<Entry,Row>(), localRows = new Map<Entry,Row>();
  function draw() {
    track.update(parent, local, parentRows, localRows, duration);
    changed = false;
  }
  toggle("duration","durationHelp","equal",value => {
    duration = value;
    transcript.classList.toggle("rsi-actual-time",value);
    draw();
  });
  toggle("turns","group","ungroup",value => { collapsed = value; refresh(); });
  toggle("calls","openCalls","closeCalls",value => {
    calls = value;
    applied = new WeakSet();
    refresh();
  });
  toggle("subcalls","hideSubcalls","showSubcalls",value => { subcallsHidden = value; refresh(); });
  toggle("wrap","wrap","nowrap",value => {
    wrap = value;
    transcript.classList.toggle("rsi-wrap-json",value);
  });
  const searchBox = doc.createElement("label");
  searchBox.className = "rsi-trajectory-search";
  searchBox.append(icon(doc, "search-sm"), filter);
  toolbar.append(status, searchBox);
  host.replaceChildren(toolbar, track.element);
  filter.placeholder = t("trajectory.search");
  filter.setAttribute("aria-label", t("trajectory.filter"));
  return {
    project(entries:readonly Entry[], inherited:boolean, running:boolean, query?:RegExp) {
      let ordered: readonly Entry[];
      if (inherited) {
        if (parentInput !== entries) {
          parentInput = entries;
          parentOrdered = hoistInitialSystemPrompt(entries);
          parentRows = trajectoryRows(parentOrdered);
        }
        ordered = parentOrdered;
      } else {
        const entriesChanged = localInput !== entries;
        if (entriesChanged) {
          localInput = entries;
          localOrdered = hoistInitialSystemPrompt(entries);
        }
        if (entriesChanged || liveTurn !== running) {
          liveTurn = running;
          localRows = trajectoryRows(localOrdered, turn => controller.turnResult(turn));
        }
        ordered = localOrdered;
      }
      const rows = inherited ? parentRows : localRows;
      const shown = query ? Object.freeze(ordered.filter(entry => matchesTrajectory(entry,query)))
        : !collapsed && !subcallsHidden ? ordered : Object.freeze(ordered.filter(entry => {
          const group = rows.get(entry)!.turn;
          if (group && collapsed) return group.first === entry;
          return !subcallsHidden || !entry.subcall;
        }));
      if ((inherited ? parent : local) !== shown) changed = true;
      if (inherited) parent = shown;
      else local = shown;
      const anyVisible = Boolean(parent.length || local.length);
      if (track.element.hidden !== !anyVisible) track.element.hidden = !anyVisible;
      return shown;
    },
    sync(hasParent:boolean) {
      if (!hasParent && parentInput) {
        parentInput = undefined;
        parentOrdered = [];
        parent = [];
        parentRows.clear();
        changed = true;
      }
      if (changed) draw();
    },
    row(entry:Entry, inherited:boolean) { return (inherited ? parentRows : localRows).get(entry); },
    applyCalls(entry:Entry, element:HTMLDetailsElement) {
      if (calls === undefined || applied.has(entry)) return;
      applied.add(entry);
      element.open = calls;
    },
    setActive(active:boolean) {
      const wantTime = active && duration;
      const wantWrap = active && wrap;
      if (transcript.classList.contains("rsi-actual-time") !== wantTime) {
        transcript.classList.toggle("rsi-actual-time", wantTime);
      }
      if (transcript.classList.contains("rsi-wrap-json") !== wantWrap) {
        transcript.classList.toggle("rsi-wrap-json", wantWrap);
      }
      if (active && toolbar.parentNode !== host) host.replaceChildren(toolbar, track.element);
    },
    dispose() {
      track.dispose();
      transcript.classList.remove("rsi-actual-time","rsi-wrap-json");
      delete transcript.dataset.openInspector;
      delete transcript.closest<HTMLElement>(".rsi-pane-main")?.dataset.openInspector;
      openInspectors.delete(transcript);
      host.replaceChildren();
    },
  };
}

function program(doc:Document, args:Record<string,unknown>) {
  const section = doc.createElement("div");
  section.className = "rsi-record-program";
  const control = doc.createElement("button");
  control.type = "button";
  const source = doc.createTextNode(args.script as string);
  const code = createFenceBlock(doc, source, "js");
  const pre = doc.createElement("pre");
  pre.tabIndex = 0;
  pre.append(source);
  code.append(pre);
  let raw: HTMLElement | undefined;
  function show(json:boolean) {
    control.textContent = json ? t("trajectory.code") : "{} " + t("trajectory.raw");
    section.replaceChildren(control, json ? (raw ??= jsonTree(doc,args)) : code);
  }
  control.onclick = () => {
    show(!!code.parentNode);
    control.focus({preventScroll:true});
  };
  show(false);
  return section;
}

const openInspectors = new WeakMap<HTMLElement, number>();

function setInspectorExpanded(host: HTMLElement | null, expanded: boolean): void {
  if (!host) return;
  const current = openInspectors.get(host) ?? 0;
  const next = expanded ? current + 1 : Math.max(0, current - 1);
  const paneMain = host.closest<HTMLElement>(".rsi-pane-main");
  if (next > 0) {
    openInspectors.set(host, next);
    host.dataset.openInspector = "true";
    if (paneMain) paneMain.dataset.openInspector = "true";
  } else {
    openInspectors.delete(host);
    delete host.dataset.openInspector;
    if (paneMain) delete paneMain.dataset.openInspector;
  }
}

function inspector(doc:Document, entry:Entry, controller:WorkbenchController, inherited:boolean) {
  const element = doc.createElement("div");
  element.className = "rsi-record-inspector";
  const toggle = doc.createElement("button");
  let body: HTMLDivElement | undefined;
  toggle.type = "button";
  const seq = inherited ? undefined : entry.role === "tool" ? entry.intentSeq : entry.role === "system" ? entry.factSeq : undefined;
  const script = entry.toolName === "run_code" && seq;
  toggle.textContent = script ? "</>" : "{}";
  toggle.title = t(script ? "trajectory.code" : "trajectory.details");
  toggle.setAttribute("aria-label",toggle.title);
  toggle.setAttribute("aria-expanded","false");
  element.append(toggle);
  let request:AbortController | undefined;
  let openHost: HTMLElement | null = null;
  function clear() {
    request?.abort();
    request = undefined;
    if (openHost) {
      setInspectorExpanded(openHost, false);
      openHost = null;
    }
    toggle.setAttribute("aria-expanded","false");
    if (body) {
      body.hidden = true;
      body.replaceChildren();
    }
  }
  toggle.onclick = async () => {
    if (body && !body.hidden) return clear();
    if (!body) {
      body = doc.createElement("div");
      element.append(body);
    }
    body.hidden = false;
    toggle.setAttribute("aria-expanded","true");
    openHost = element.closest<HTMLElement>(".rsi-transcript");
    setInspectorExpanded(openHost, true);
    const targetBody = body;
    if (!seq) {
      targetBody.append(jsonTree(doc, entry.toolResult ?? entry));
      return;
    }
    request = new AbortController();
    const {signal} = request;
    targetBody.textContent = t("tool.raw.loading");
    try {
      const source = await controller.recordedFact(seq, signal);
      if (signal.aborted) return;
      if (entry.role === "tool") {
        if (source.type !== "tool_intent" || source.effect_id !== entry.effectId) throw new Error();
        const args = source.arguments as Record<string,unknown>;
        const input = script && typeof args?.script === "string" ? program(doc,args) : jsonTree(doc,args);
        const label = doc.createElement("strong");
        label.textContent = t("trajectory.arguments");
        targetBody.replaceChildren(label,input);
        if (entry.toolResult) {
          const result = doc.createElement("details");
          const summary = doc.createElement("summary");
          summary.textContent = t("tool.result");
          result.append(summary);
          result.ontoggle = () => {
            if (result.open && result.childElementCount === 1) result.append(jsonTree(doc,entry.toolResult));
          };
          targetBody.append(result);
        }
      } else targetBody.replaceChildren(jsonTree(doc,source));
    } catch {
      if (!signal.aborted) targetBody.textContent = t("tool.raw.failed");
    }
  };
  return {element,clear};
}

/** Reuse the mounted Chat message and its live disclosure state. */
export function mountRecord(
  article:HTMLElement, entry:Entry, row:Row | undefined, controller:WorkbenchController, inherited:boolean,
) {
  const doc = article.ownerDocument;
  const cell = (name:string) => {
    const el = doc.createElement("div");
    el.className = name;
    el.setAttribute("role","cell");
    return el;
  };
  const main = cell("rsi-record-content");
  const number = cell("rsi-record-turn");
  const stamp = cell("rsi-record-time");
  const role = kind(entry);
  function update(data:Row | undefined) {
    const turn = data?.turn;
    const first = turn?.first === entry;
    if (first) {
      number.textContent = t("trajectory.turn",{number:turn.number});
      number.dataset.number = "#" + turn.number;
    } else if (number.hasChildNodes()) {
      number.textContent = "";
      delete number.dataset.number;
    }
    const total = first && turn.duration !== undefined;
    const elapsed = total ? turn.duration : data?.elapsed;
    if (elapsed !== undefined) {
      stamp.title = t(total ? "trajectory.total" : "trajectory.elapsed");
      stamp.textContent = time(elapsed);
    } else if (stamp.hasChildNodes()) {
      stamp.removeAttribute("title");
      stamp.textContent = "";
    }
  }
  const inspect = entry.role !== "user" && !entry.streaming ? inspector(doc,entry,controller,inherited) : undefined;
  const action = cell("rsi-record-more");
  if (inspect) action.append(inspect.element);
  let attached = false;
  let stashed: ChildNode[] | undefined;
  function expand() {
    if (stashed) {
      main.replaceChildren(...stashed);
      stashed = undefined;
    }
  }
  function attach(data:Row | undefined) {
    if (data !== row || !attached) update(row = data);
    if (attached) return;
    attached = true;
    article.setAttribute("role","row");
    article.dataset.recordRole = role;
    const first = article.firstElementChild;
    if (
      entry.role !== "tool" &&
      !entry.streaming &&
      first &&
      first.classList.contains("rsi-record-toggle") &&
      first.getAttribute("aria-expanded") !== "true" &&
      article.childNodes.length > 2
    ) {
      const all = Array.from(article.childNodes);
      stashed = all;
      for (const node of all) {
        if (node === first || (node instanceof HTMLElement && node.classList.contains("rsi-entry-body"))) {
          main.append(node);
        } else {
          node.remove();
        }
      }
    } else {
      main.append(...article.childNodes);
    }
    article.append(number,main,stamp,action);
  }
  function detach() {
    if (!attached) return;
    attached = false;
    inspect?.clear();
    if (stashed) {
      article.replaceChildren(...stashed);
      stashed = undefined;
    } else {
      article.replaceChildren(...main.childNodes);
    }
    article.removeAttribute("role");
    delete article.dataset.recordRole;
  }
  attach(row);
  return {
    get main() { return attached ? main : article; },
    get attached() { return attached; },
    attach,
    detach,
    expand,
    update(data:Row | undefined) {
      if (data !== row) update(row = data);
    },
    remove: detach,
  };
}
