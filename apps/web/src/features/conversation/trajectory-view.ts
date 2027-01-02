import { noticeLabel, showSource } from "./recorded-notice.ts";
import { syncTurnOutcome } from "./work-disclosure.ts";
import { t } from "../../kernel/i18n.ts";
import type { ConversationEntry, ModelRequest, WorkbenchController } from "../../models/session-store.ts";
import { icon } from "../../primitives/icon.ts";
import { jsonTree } from "../../primitives/json-tree.ts";
import { recordedCode } from "../../primitives/syntax-highlight.ts";

import { mergeRequests, renderRequest, type LedgerEntry as Entry } from "./trajectory-request.ts";
import type { MarkedToken, Token } from "marked";
import { isPlainSingleLineProse } from "../../plugins/markdown-prose.ts";
import { loadMarkdownGrammar } from "../../plugins/markdown.ts";

const {lexMarkdown, decodeHtmlEntities} = await loadMarkdownGrammar();

type RecordBody = {show(open:boolean):void;dispose():void; updateStream(previous?:ConversationEntry):void; tool?:HTMLDetailsElement};
type Present = (host:HTMLElement, entry:ConversationEntry, inherited:boolean)=>RecordBody;
type Summarize = (text:string, limit:number)=>{prefix:string;continued:boolean};
type Source = {entry:Entry; inherited:boolean};
type Boundary = {number:number; first:Entry; multiple?:boolean; duration?:number; issue?:ReturnType<WorkbenchController["turnResult"]>};
type Row = {turn?:Boundary; elapsed?:number};

function kind(entry:Entry) {
  if (entry.role === "request") return "request";
  return entry.notice?.kind === "context" ? "context" : entry.role;
}

function time(ms:number) {
  return ms < 1000 ? t("trajectory.milliseconds", {ms}) : t("trajectory.time", {seconds:ms / 1000});
}

function roleLabel(entry: Entry) {
  return entry.role === "request" ? t("trajectory.request",{number:entry.number}) : t("trajectory." + kind(entry));
}

export function matchesTrajectory(entry: Entry, query: RegExp): boolean {
  if (entry.role === "request") return query.test(entry.text) || query.test(roleLabel(entry));
  if (query.test(entry.text) || (entry.reasoning && query.test(entry.reasoning))
    || (entry.toolName && query.test(entry.toolName))) return true;
  if (entry.notice && query.test(noticeLabel(entry))) return true;
  const content = entry.toolResult?.content;
  return Array.isArray(content) && content.some(block => block?.type === "text"
    && typeof block.text === "string" && query.test(block.text));
}

/** Timing describes settlement order, including concurrent calls. */
export function trajectoryRows(entries:readonly Entry[], result?:(turn:string)=>ReturnType<WorkbenchController["turnResult"]>) {
  const turns = new Map<string,Boundary>();
  const rows = new Map<Entry,Row>();
  let canFoldTurns = false, hasCalls = false, hasSubcalls = false;
  let preceding: number | undefined;
  for (const entry of entries) {
    const id = entry.turnId;
    let turn = id ? turns.get(id) : undefined;
    if (id && !turn && (entry.role === "request" || entry.notice?.kind !== "system_prompt")) {
      turn = {number:turns.size + 1, first:entry};
      const usage = result?.(id);
      if (usage?.end) {
        const {end, admitted_ms:start} = usage;
        if (end.status !== "completed") turn.issue = usage;
        else if (start !== undefined && end.at_ms >= start) turn.duration = end.at_ms - start;
      }
      turns.set(id, turn);
    } else if (turn) {
      turn.multiple = true;
      canFoldTurns = true;
    }
    if (entry.role === "tool") {
      hasCalls = true;
      if (entry.subcall) hasSubcalls = true;
    }
    const at = entry.timestampMs;
    const elapsed = at !== undefined && preceding !== undefined && at >= preceding ? at - preceding : undefined;
    rows.set(entry,{turn,elapsed});
    preceding = at;
  }
  return {rows, canFoldTurns, hasCalls, hasSubcalls};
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
  canvas.setAttribute("aria-description", t("trajectory.timelineHelp"));
  const reset = doc.createElement("button");
  reset.type = "button";
  reset.title = t("trajectory.reset");
  reset.setAttribute("aria-label",reset.title);
  reset.textContent = "1×";
  reset.hidden = true;
  element.append(legend,canvas,reset);
  let start = 0;
  let span = 1;
  let drag: {pointerId:number; from:number; to:number; origin:number; pan:boolean} | undefined;
  let records:readonly Entry[] = [];
  let inherited = 0;
  let offsets: Float64Array | undefined;
  let selected = -1;
  let hovered = -1;
  let width = 0;
  const offset = (i:number) => offsets ? offsets[i]! : i / records.length;
  const pixel = (i:number) => Math.floor((offset(i) - start) / span * canvas.width);
  function at(x:number) {
    if (!offsets) return Math.max(0, Math.min(records.length - 1, Math.floor(x * records.length)));
    let lo = 0, hi = records.length;
    while (lo + 1 < hi) {
      const mid = (lo + hi) >> 1;
      if (offsets[mid]! <= x) lo = mid;
      else hi = mid;
    }
    return lo;
  }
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
    const gap = Math.max(1, Math.round(dpr));
    const barH = Math.max(2, Math.round(8 * dpr));
    const laneTops = [Math.round(7 * dpr), Math.round(21 * dpr), Math.round(35 * dpr)];
    const colors = isDark() ? darkPalette : lightPalette;
    ctx.clearRect(0, 0, canvas.width, canvas.height);
    ctx.globalAlpha = 1;
    let prevLane = -1;
    let prevFill = "";
    let prevRight = -1;
    const last = at(start + span);
    for (let i = at(start); i <= last; i++) {
      const entry = records[i]!;
      const cell = kind(entry);
      const role = cell === "request" ? "assistant" : cell;
      const left = pixel(i);
      const x = left + gap;
      const lane = role === "assistant" ? 1 : role === "tool" ? 2 : 0;
      const barW = Math.max(Math.round(2 * dpr), pixel(i + 1) - left - gap * 2);
      const right = x + barW;
      const fill = entry.isError ? colors.error : colors[role];
      if (lane === prevLane && fill === prevFill && right <= prevRight) continue;
      ctx.fillStyle = fill;
      prevLane = lane;
      prevFill = fill;
      prevRight = right;
      ctx.fillRect(x, laneTops[lane]!, barW, barH);
      if (entry.role === "request" && !entry.isError) {
        const {elapsed_ms:elapsed, first_output_ms:first} = entry.request;
        if (elapsed && first) {
          ctx.fillStyle = colors.assistantTtft;
          ctx.fillRect(x, laneTops[lane]!, barW * Math.min(1,first / elapsed), barH);
        }
      }
    }
    if (drag && !drag.pan) {
      ctx.fillStyle = colors.user;
      ctx.globalAlpha = .25;
      ctx.fillRect(drag.from * canvas.width,0,(drag.to - drag.from) * canvas.width,canvas.height);
      ctx.globalAlpha = 1;
    }
    if (selected >= 0) {
      ctx.fillStyle = colors.user;
      ctx.fillRect(pixel(selected), 0, Math.max(1, Math.round(2 * dpr)), canvas.height);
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
  const themeObserver = typeof MutationObserver !== "undefined"
    ? new MutationObserver(schedulePaint)
    : undefined;
  const resize = new ResizeObserver(([size])=>{
    width = size!.contentRect.width;
    if (!width) return;
    const nextW = Math.round(width * devicePixelRatio);
    const nextH = Math.round(size!.contentRect.height * devicePixelRatio);
    const resized = canvas.width !== nextW || canvas.height !== nextH;
    if (canvas.width !== nextW) canvas.width = nextW;
    if (canvas.height !== nextH) canvas.height = nextH;
    // Changing the backing size clears the bitmap after the frame callbacks.
    if (resized || paintDirty) paint();
  });
  function label(i:number) {
    const entry = records[i]!;
    const stamp = entry.timestampMs;
    const labels = [t("trajectory.record", {number:i + 1}), entry.role === "tool" ? entry.toolName : roleLabel(entry)];
    if (stamp !== undefined) {
      sharedClockFormat ??= new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit", second: "2-digit" });
      labels.push(sharedClockFormat.format(stamp));
    }
    return labels.filter(Boolean).join(" · ");
  }
  function announce() {
    const index = Math.max(0, selected);
    canvas.setAttribute("aria-valuenow", String(index + 1));
    canvas.setAttribute("aria-valuetext", label(index));
  }
  const visible = (x:number) => x >= start && x < start + span;
  function followSelection() {
    const x = offset(selected);
    if (!visible(x)) start = Math.max(0,Math.min(1-span,x-span/2));
  }
  function select(i:number, focus=false) {
    if (!records.length) return;
    selected = Math.max(0,Math.min(records.length-1, i));
    followSelection();
    announce();
    paint();
    reveal({entry:records[selected]!,inherited:selected<inherited}, focus);
  }
  function viewport(left:number, length:number) {
    span = Math.min(1,Math.max(1 / records.length,length));
    start = Math.min(1-span,Math.max(0,left));
    reset.hidden = span === 1;
    schedulePaint();
  }
  function zoom(factor:number, anchor?:number) {
    const next = Math.max(1 / records.length, span * factor);
    const left = anchor === undefined && selected >= 0
      ? offset(selected) - next/2
      : start + (anchor ?? .5) * (span - next);
    viewport(left,next);
  }
  const point = (e:MouseEvent) => Math.max(0,Math.min(1,e.offsetX / width));
  function resetRange() {
    if (drag) {
      canvas.releasePointerCapture(drag.pointerId);
      drag = undefined;
    }
    viewport(0,1);
  }
  reset.onclick = () => { resetRange(); canvas.focus(); };
  canvas.addEventListener("wheel",e => {
    if (e.ctrlKey || e.metaKey) return;
    e.preventDefault();
    zoom(Math.exp(e.deltaY * .0015),point(e));
  }, {passive:false});
  canvas.oncontextmenu = e => {
    if (span < 1 && e.button === 2) e.preventDefault();
  };
  canvas.onpointerdown = e => {
    if (drag || !records.length || (e.button !== 0 && e.button !== 2)) return;
    const pan = e.button === 2 || e.shiftKey;
    if (pan && span === 1) return;
    canvas.setPointerCapture(e.pointerId);
    const from = point(e);
    drag = {pointerId:e.pointerId, from, to:from, origin:start, pan};
  };
  canvas.onpointermove = e => {
    if (drag) {
      if (drag.pointerId !== e.pointerId) return;
      drag.to = point(e);
      if (drag.pan) viewport(drag.origin + (drag.from - drag.to) * span,span);
      else schedulePaint();
      return;
    }
    const i = at(start + point(e) * span);
    if (i !== hovered && records.length) canvas.title = label(hovered = i);
  };
  canvas.onpointercancel = canvas.onlostpointercapture = e => {
    if (drag?.pointerId !== e.pointerId) return;
    drag = undefined;
    schedulePaint();
  };
  canvas.onpointerup = e => {
    if (drag?.pointerId !== e.pointerId) return;
    const {pan,from} = drag;
    drag = undefined;
    if (pan) return;
    const to = point(e);
    if (Math.abs(to-from) * width < 4) select(at(start + to * span), true);
    else viewport(start + Math.min(from,to)*span, Math.abs(to-from)*span);
  };
  canvas.onkeydown = e => {
    if (e.ctrlKey || e.metaKey || e.altKey || e.isComposing) return;
    switch (e.key) {
      case "Escape": case "0":
        if (span === 1 && !drag) return;
        resetRange();
        break;
      case "+": case "=": zoom(.5); break;
      case "-": zoom(2); break;
      case "Home": select(0); break;
      case "End": select(records.length-1); break;
      case "ArrowUp": case "ArrowRight": select(Math.max(0,selected) + 1); break;
      case "ArrowDown": case "ArrowLeft": select(selected - 1); break;
      case "Enter": case " ": select(selected, true); break;
      default: return;
    }
    e.preventDefault();
  };
  return {
    element,
    update(parent:readonly Entry[], local:readonly Entry[], parentRows:Map<Entry,Row>, localRows:Map<Entry,Row>, duration:boolean) {
      const current = records[selected];
      const follow = current && !drag && visible(offset(selected));
      if (current) {
        const inParent = selected < inherited;
        const lane = inParent ? parent : local;
        const index = inParent ? selected : selected - inherited;
        const next = lane[index]?.id === current.id ? index : lane.findIndex(entry => entry.id === current.id);
        selected = next < 0 || inParent ? next : parent.length + next;
      }
      records = parent.length ? parent.concat(local) : local;
      inherited = parent.length;
      hovered = -1;
      canvas.removeAttribute("title");
      if (element.hidden !== !records.length) element.hidden = !records.length;
      if (records.length < 2) {
        start = 0;
        span = 1;
        reset.hidden = true;
      }
      if (duration && records.length > 1) {
        if (offsets?.length !== records.length + 1) offsets = new Float64Array(records.length + 1);
        let total = 0;
        for (let i = 0; i < records.length; i++) {
          // Retain a selectable tick for records sharing a clock value.
          total += Math.max(1, (i < inherited ? parentRows : localRows).get(records[i]!)?.elapsed ?? 0);
          offsets[i + 1] = total;
        }
        for (let i = 1; i <= records.length; i++) offsets[i] = offsets[i]! / total;
      } else offsets = undefined;
      if (!records.length) return;
      if (follow && selected >= 0) followSelection();
      canvas.setAttribute("aria-valuemax",String(records.length));
      announce();
      schedulePaint();
    },
    setActive(visible:boolean) {
      if (visible) {
        paintDirty = true;
        media?.addEventListener?.("change", schedulePaint);
        themeObserver?.observe(doc.documentElement, {attributes:true, attributeFilter:["data-theme", "style"]});
        resize.observe(canvas);
        return;
      }
      width = 0;
      drag = undefined;
      if (paintRaf && typeof doc.defaultView?.cancelAnimationFrame === "function") {
        doc.defaultView.cancelAnimationFrame(paintRaf);
        paintRaf = 0;
      }
      resize.disconnect();
      media?.removeEventListener?.("change", schedulePaint);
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

let sharedClockFormat: Intl.DateTimeFormat | undefined;

export function createTrajectoryView(
  transcript:HTMLElement, onFilter:(text:string)=>void,
  controller:WorkbenchController, reveal:(source:Source, focus:boolean)=>void, refresh:(change:"fold"|"turn")=>void,
  present:Present, summarize:Summarize,
) {
  const doc = transcript.ownerDocument;
  const host = doc.createElement("div");
  host.className = "rsi-trajectory-filter";
  const filter = doc.createElement("input");
  filter.type = "search";
  filter.className = "rsi-input";
  filter.setAttribute("aria-controls", transcript.id);
  filter.oninput = () => onFilter(filter.value.trim());
  const status = doc.createElement("span");
  status.setAttribute("role","status");
  const toolbar = doc.createElement("div");
  toolbar.className = "rsi-trajectory-toolbar";
  toolbar.setAttribute("role","group");
  toolbar.setAttribute("aria-label",t("trajectory.title"));
  const track = timeline(doc, reveal);
  function toggle(id:string, off:string, on:string, change:(pressed:boolean)=>void) {
    const button = doc.createElement("button");
    button.type = "button";
    button.dataset.trajectory = id;
    const actionGlyph = id === "duration" ? undefined : doc.createElement("span");
    if (actionGlyph) {
      actionGlyph.className = "rsi-trajectory-action-icon";
      actionGlyph.setAttribute("aria-hidden", "true");
      button.append(actionGlyph, t("trajectory." + id));
    } else {
      button.append(icon(doc, "clock"), t("trajectory.duration"));
    }
    function reflect(pressed:boolean) {
      if (button.getAttribute("aria-pressed") === String(pressed)) return;
      button.setAttribute("aria-pressed",String(pressed));
      if (actionGlyph) {
        const expand = id === "calls" ? !pressed : pressed;
        actionGlyph.textContent = expand ? "⊞" : "⊟";
      }
      button.title = t("trajectory." + (pressed ? on : off));
    }
    reflect(false);
    button.onclick = () => {
      const pressed = button.getAttribute("aria-pressed") !== "true";
      reflect(pressed);
      change(pressed);
    };
    toolbar.append(button);
    return {button, reflect};
  }
  let duration = false;
  let collapsed = false, searching = false;
  const localTurns = new Set<string>(), parentTurns = new Set<string>();
  let localOpen = false, parentOpen = false;
  function toggleTurn(id:string, inherited:boolean) {
    const choices = inherited ? parentTurns : localTurns;
    if (!choices.delete(id)) choices.add(id);
    refresh("turn");
  }
  let subcallsHidden = false;
  let revealedTools:Set<string> | undefined;
  let callsOpen = false;
  let callOverrides: WeakSet<Entry> | undefined;
  const mounted = new Map<HTMLElement,LedgerRow>();
  const expanded = new WeakSet<Entry>();
  let active:LedgerRow | undefined;
  let wrapped = false;
  function inspect(row:LedgerRow) {
    const previous = active;
    previous?.close();
    active = previous === row ? undefined : row;
    if (!active) return;
    const body = active.open();
    const wrap = doc.createElement("button");
    wrap.type = "button";
    wrap.dataset.trajectory = "wrap";
    wrap.setAttribute("aria-controls", body.id);
    wrap.append(icon(doc, "wrap"), t("review.wrap"));
    function reflect() {
      wrap.setAttribute("aria-pressed", String(wrapped));
      wrap.title = t(wrapped ? "review.nowrap" : "review.wrap");
    }
    reflect();
    wrap.onclick = () => {
      wrapped = !wrapped;
      reflect();
    };
    body.before(wrap);
  }
  let parent:readonly Entry[] = [], local:readonly Entry[] = [];
  let parentInput:readonly Entry[] | undefined, localInput:readonly Entry[] | undefined;
  let localOrdered:readonly Entry[] = [];
  let requestInput:readonly ModelRequest[] | undefined;
  let liveInput:readonly ConversationEntry[] | undefined;
  let tail:ConversationEntry[] = [];
  let changed = false, liveTurn = false;
  const empty = trajectoryRows([]);
  let parentRows = empty, localRows = empty;
  function draw() {
    track.update(parent, local, parentRows.rows, localRows.rows, duration);
    changed = false;
  }
  toggle("duration","durationHelp","equal",value => {
    duration = value;
    transcript.classList.toggle("rsi-actual-time",value);
    draw();
  });
  const turns = toggle("turns","group","ungroup",value => {
    collapsed = value;
    localTurns.clear();
    parentTurns.clear();
    if (!searching) refresh("fold");
  });
  const calls = toggle("calls","openCalls","closeCalls",value => {
    callsOpen = value;
    callOverrides = undefined;
    for (const row of mounted.values()) if (row.tool) row.tool.open = value;
  });
  function openResult(entry:Entry) {
    return entry.role === "tool" && callsOpen !== !!callOverrides?.has(entry);
  }
  function reflectResults() {
    if (callOverrides) calls.reflect(!!(localOrdered.findLast(openResult) || parentInput?.findLast(openResult)));
  }
  function rememberResult(row:LedgerRow) {
    if (!row.tool || row.tool.open === openResult(row.entry)) return;
    if (row.tool.open === callsOpen) callOverrides!.delete(row.entry);
    else (callOverrides ??= new WeakSet()).add(row.entry);
    if (row.tool.open) calls.reflect(true);
    else reflectResults();
  }
  const subcalls = toggle("subcalls","hideSubcalls","showSubcalls",value => {
    subcallsHidden = value;
    revealedTools = undefined;
    if (!searching) refresh("fold");
  });
  const searchBox = doc.createElement("label");
  searchBox.className = "rsi-trajectory-search";
  searchBox.append(icon(doc, "search"), filter);
  toolbar.append(searchBox);
  host.append(toolbar, track.element, status);
  filter.placeholder = t("trajectory.search");
  filter.setAttribute("aria-label", t("trajectory.filter"));
  return {
    filter, status,
    // Called before switching from Chat, so the first projection contains the target.
    reveal(entry:ConversationEntry, inherited:boolean) {
      if (entry.turnId) {
        const choices = inherited ? parentTurns : localTurns;
        if (collapsed) choices.add(entry.turnId);
        else choices.delete(entry.turnId);
      }
      if (subcallsHidden && entry.subcall && !inherited) {
        (revealedTools ??= new Set()).add(entry.subcall.parent_effect_id);
        subcalls.reflect(false);
      }
    },
    // Mutable presentation copies belong to the live tail alone. An assistant delta
    // keeps the virtual index, timeline and every settled disclosure intact.
    updateLive(next:readonly ConversationEntry[], element:(id:string)=>HTMLElement|undefined, query?:RegExp) {
      if (next.length !== tail.length || next.some((entry,i) => entry !== liveInput?.[i] &&
          (!entry.streaming || entry.role !== "assistant" || entry.id !== tail[i]!.id))) return false;
      let reproject = false;
      for (let i = 0; i < next.length; i++) {
        const update = next[i]!;
        const previous = liveInput![i]!;
        if (update === previous) continue;
        const item = tail[i]!;
        const cursor = item.text ? item.textCursor : item.reasoningCursor;
        const refreshPreview = !cursor || cursor !== (update.text ? update.textCursor : update.reasoningCursor)
          || (item.text || item.reasoning || "").length <= previewSourceLimit;
        item.text = update.text;
        item.reasoning = update.reasoning;
        item.textCursor = update.textCursor;
        item.reasoningCursor = update.reasoningCursor;
        // Matches from the live tail are at the end of the filtered list.
        if (query && matchesTrajectory(item,query) !== local.includes(item, -tail.length)) {
          reproject = true;
          continue;
        }
        const el = element(item.id);
        if (el) mounted.get(el)!.updateStream(previous,refreshPreview);
      }
      liveInput = next;
      return !reproject;
    },
    project(entries:readonly ConversationEntry[], inherited:boolean, running:boolean, query?:RegExp, live?:readonly ConversationEntry[]) {
      let ordered: readonly Entry[];
      if (inherited) {
        if (parentInput !== entries) {
          parentInput = entries;
          parentRows = trajectoryRows(entries);
        }
        ordered = entries;
      } else {
        const requests = controller.store.getSnapshot().modelRequests;
        const entriesChanged = localInput !== entries || requestInput !== requests || liveInput !== live;
        if (entriesChanged) {
          localInput = entries;
          requestInput = requests;
          if (liveInput !== live) {
            liveInput = live;
            tail = live?.map(entry => entry.streaming && entry.role === "assistant" ? {...entry} : entry) ?? [];
          }
          const durable = mergeRequests(entries,requests,localOrdered);
          localOrdered = tail.length ? Object.freeze(durable.concat(tail)) : durable;
        }
        if (entriesChanged || liveTurn !== running) {
          liveTurn = running;
          localRows = trajectoryRows(localOrdered, turn => controller.turnResult(turn));
        }
        ordered = localOrdered;
      }
      const {rows} = inherited ? parentRows : localRows;
      const choices = inherited ? parentTurns : localTurns;
      searching = !!query;
      let shown = ordered;
      if (query) shown = Object.freeze(ordered.filter(entry => matchesTrajectory(entry,query)));
      else if (collapsed || localTurns.size || parentTurns.size || subcallsHidden) {
        let open = false;
        shown = Object.freeze(ordered.filter(entry => {
          const group = rows.get(entry)!.turn;
          if (group?.multiple) {
            if (collapsed !== choices.has(entry.turnId!)) return group.first === entry;
            open = true;
          }
          return !subcallsHidden || entry.role !== "tool" || !entry.subcall
            || (!inherited && revealedTools?.has(entry.subcall.parent_effect_id));
        }));
        if (inherited) parentOpen = open;
        else localOpen = open;
      }
      if ((inherited ? parent : local) !== shown) changed = true;
      if (inherited) parent = shown;
      else local = shown;
      return shown;
    },
    sync(hasParent:boolean) {
      if (!hasParent && parentInput) {
        parentInput = undefined;
        parent = [];
        parentRows = empty;
        parentTurns.clear();
        changed = true;
      }
      if (changed) {
        turns.button.toggleAttribute("disabled", !localRows.canFoldTurns && !parentRows.canFoldTurns);
        calls.button.toggleAttribute("disabled", !localRows.hasCalls && !parentRows.hasCalls);
        subcalls.button.toggleAttribute("disabled", !localRows.hasSubcalls && !parentRows.hasSubcalls);
        reflectResults();
        if (!searching) turns.reflect(!!(collapsed || localTurns.size || parentTurns.size)
          && !localOpen && !(hasParent && parentOpen));
        draw();
      }
    },
    render(entry:Entry, inherited:boolean, position:number, el?:HTMLElement) {
      const row = el && mounted.get(el);
      const data = (inherited ? parentRows : localRows).rows.get(entry);
      const fold = data?.turn?.multiple && data.turn.first === entry && !searching
        ? collapsed !== (inherited ? parentTurns : localTurns).has(entry.turnId!) : undefined;
      if (row && row.entry === entry) {
        row.update(position,data,fold);
        return row.article;
      }
      const view = createRow(doc, entry, inherited, controller, present, summarize, expanded, inspect, toggleTurn);
      view.update(position,data,fold);
      if (view.tool) {
        view.tool.open = openResult(entry);
        view.tool.addEventListener("toggle", () => {
          if (mounted.has(view.article)) rememberResult(view);
        });
      }
      mounted.set(view.article,view);
      return view.article;
    },
    unmount(el:HTMLElement) {
      const row = mounted.get(el);
      if (!row) return;
      if (active === row) inspect(row);
      // A filter or scroll can detach the row before the native toggle event.
      rememberResult(row);
      row.dispose();
      mounted.delete(el);
    },
    showAfter(anchor?:HTMLElement) {
      const selected = !!anchor;
      if (selected === !!host.parentElement) return;
      if (anchor) anchor.after(host);
      else host.remove();
      track.setActive(selected);
      transcript.classList.toggle("rsi-actual-time",selected && duration);
    },
    dispose() {
      this.showAfter();
      if (active) inspect(active);
      for (const row of mounted.values()) row.dispose();
      mounted.clear();
    },
  };
}

function sourceView(
  body:HTMLElement, kind:"program"|"source", source:HTMLElement, data:Record<string,unknown>,
) {
  const doc = body.ownerDocument;
  const section = doc.createElement("div");
  section.className = "rsi-record-" + kind;
  const control = doc.createElement("button");
  control.type = "button";
  control.dataset.trajectory = kind;
  control.setAttribute("aria-controls", body.id);
  body.before(control);
  const label = kind === "program" ? "trajectory.code" : "trajectory.source";
  let raw: HTMLElement | undefined;
  function show(json:boolean) {
    control.textContent = json ? t(label) : "{} " + t("trajectory.raw");
    section.replaceChildren(json ? (raw ??= jsonTree(doc,data)) : source);
  }
  control.onclick = () => show(!!source.parentNode);
  show(false);
  return section;
}

function sourceNotice(entry:ConversationEntry) {
  const kind = entry.notice?.kind;
  return entry.role === "system" && (kind === "context" || kind === "system_prompt") ? kind : undefined;
}

async function showFact(
  targetBody:HTMLElement, entry:ConversationEntry, controller:WorkbenchController, inherited:boolean, signal:AbortSignal,
) {
  const doc = targetBody.ownerDocument;
  const seq = inherited ? undefined : entry.role === "tool" ? entry.intentSeq : entry.role === "system" ? entry.factSeq : undefined;
  const script = entry.toolName === "run_code";
  if (!seq) {
    targetBody.append(jsonTree(doc, entry.toolResult ?? entry));
    return;
  }
  targetBody.textContent = t("trajectory.loading");
  try {
    const source = await controller.recordedFact(seq, signal);
    if (signal.aborted) return;
    const notice = sourceNotice(entry);
    if (notice) {
      const text = doc.createElement("div");
      showSource(text,notice,source);
      targetBody.replaceChildren(sourceView(targetBody,"source",text,source));
    } else if (entry.role === "tool") {
      if (source.type !== "tool_intent" || source.effect_id !== entry.effectId) throw new Error();
      const args = source.arguments as Record<string,unknown>;
      const input = script && typeof args?.code === "string"
        ? sourceView(targetBody,"program",recordedCode(doc,args.code,"ts"),args) : jsonTree(doc,args);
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
    if (!signal.aborted) targetBody.textContent = t("trajectory.failed");
  }
}

function tokenText(tokens:Token[]):string {
  let text = "";
  for (const token of tokens as MarkedToken[]) {
    switch (token.type) {
      case "def": case "checkbox": break;
      case "space": case "hr": case "br": text += " "; break;
      case "code": text += token.text + " "; break;
      case "codespan": case "escape": case "html": text += token.text; break;
      case "text":
        text += token.tokens ? tokenText(token.tokens) : token.text.includes("&")
          ? decodeHtmlEntities(token.text) : token.text;
        break;
      case "list": text += tokenText(token.items); break;
      case "table":
        for (const cell of token.header) text += tokenText(cell.tokens) + " ";
        for (const row of token.rows) for (const cell of row) text += tokenText(cell.tokens) + " ";
        break;
      case "paragraph": case "heading": case "blockquote": case "list_item":
        text += tokenText(token.tokens) + " ";
        break;
      default: text += tokenText(token.tokens);
    }
  }
  return text;
}

const previewSourceLimit = 1024;
const previewLimit = 240;
function compact(source:string, continued:boolean) {
  const line = source.replace(/\s+/gu," ").trim();
  const prefix = line.slice(0,previewLimit).replace(/[\uD800-\uDBFF]$/u,"").trimEnd();
  return continued || line.length > previewLimit ? prefix + "…" : prefix;
}

export function trajectoryPreview(text:string) {
  const source = text.slice(0,previewSourceLimit);
  const content = isPlainSingleLineProse(source) ? source : tokenText(lexMarkdown(source,true));
  return compact(content,source.length < text.length);
}

function recordPreview(entry:Entry, summarize:Summarize) {
  if (entry.role === "user") {
    const {prefix,continued} = summarize(entry.text,previewLimit);
    return compact(prefix,continued);
  }
  let source = entry.text;
  if (entry.role !== "request") {
    if (entry.imported && entry.isError) source = t("history." + entry.imported);
    else if (!source && entry.notice) source = noticeLabel(entry);
    else return trajectoryPreview(source || entry.reasoning || "");
  }
  return compact(source.slice(0,previewLimit),source.length > previewLimit);
}

function resizeHandle(doc:Document, body:HTMLElement, signal:AbortSignal) {
  const handle = doc.createElement("div");
  handle.className = "rsi-record-resize";
  handle.setAttribute("role","separator");
  handle.setAttribute("aria-orientation","horizontal");
  handle.setAttribute("aria-label",t("trajectory.resize"));
  handle.title = t("trajectory.resizeHelp");
  handle.setAttribute("aria-description",handle.title);
  handle.setAttribute("aria-controls",body.id);
  handle.tabIndex = 0;
  handle.setAttribute("aria-valuemax","75");
  const height = () => body.getBoundingClientRect().height;
  const observer = new ResizeObserver(() => {
    handle.setAttribute("aria-valuenow",String(Math.round(height() * 100 / doc.documentElement.clientHeight)));
  });
  observer.observe(body);
  observer.observe(doc.documentElement);
  signal.addEventListener("abort",()=>observer.disconnect(),{once:true});

  const reset = () => { body.style.height = ""; };
  const resize = (start:number, delta:number, viewport:number) => {
    const px = Math.min(Math.max(Math.min(80,start),start + delta),viewport * .75);
    body.style.height = px + "px";
  };
  handle.ondblclick = reset;
  handle.onkeydown = e => {
    if (e.key === "Enter") return reset();
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    e.preventDefault();
    resize(height(),e.key === "ArrowDown" ? 24 : -24,doc.documentElement.clientHeight);
  };
  handle.onpointerdown = e => {
    if (e.button || handle.onpointermove) return;
    handle.setPointerCapture(e.pointerId);
    const y = e.clientY;
    const start = height();
    const viewport = doc.documentElement.clientHeight;
    handle.onpointermove = move => {
      if (move.pointerId === e.pointerId) resize(start,move.clientY - y,viewport);
    };
  };
  handle.onlostpointercapture = () => { handle.onpointermove = null; };
  return handle;
}

interface LedgerRow {
  article:HTMLElement;
  entry:Entry;
  update(position:number, data:Row|undefined, folded?:boolean):void;
  updateStream(previous:ConversationEntry, refreshPreview:boolean):void;
  open():HTMLElement;
  close():void;
  readonly tool:HTMLDetailsElement|undefined;
  dispose():void;
}

function createRow(
  doc:Document, entry:Entry, inherited:boolean, controller:WorkbenchController, present:Present,
  summarize:Summarize, expanded:WeakSet<Entry>, inspect:(row:LedgerRow)=>void, toggleTurn:(id:string, inherited:boolean)=>void,
):LedgerRow {
  const article = doc.createElement("article");
  article.className = "rsi-entry rsi-entry-" + entry.role;
  article.dataset.entryId = entry.id;
  article.dataset.recordRole = kind(entry);
  if (entry.turnId) article.dataset.turnId = entry.turnId;
  article.setAttribute("role","row");
  const cell = (name:string) => {
    const el = doc.createElement("div");
    el.className = name;
    el.setAttribute("role","cell");
    article.append(el);
    return el;
  };
  const turnCell = cell("rsi-record-turn");
  let turnButton:HTMLButtonElement|undefined;
  const main = cell("rsi-record-content");
  let outcome:HTMLElement|undefined;
  const stamp = cell("rsi-record-time");
  const more = cell("rsi-record-more");
  let inspectButton:HTMLButtonElement|undefined;
  let inspector:HTMLElement|undefined;
  let details:HTMLElement|undefined;
  let request:AbortController|undefined;
  let content:RecordBody|undefined;
  function show(open:boolean) {
    if ((entry.role === "assistant" || entry.role === "user") && !entry.imported) {
      article.classList.toggle("rsi-record-expanded", open);
    }
    if (open) {
      expanded.add(entry);
      if (entry.role !== "request") {
        if (!content) content = present(main,entry,inherited);
        else if (entry.streaming) content.updateStream();
      }
    } else expanded.delete(entry);
    toggle?.setAttribute("aria-expanded",String(open));
    content?.show(open);
  }
  const inspectOnly = entry.role === "request" || !!sourceNotice(entry);
  let toggle:HTMLButtonElement|undefined;
  let preview:HTMLElement|undefined;
  if (entry.role === "tool") {
    content = present(main,entry,inherited);
  } else {
    toggle = doc.createElement("button");
    toggle.className = "rsi-record-toggle";
    toggle.type = "button";
    const badge = doc.createElement("span");
    const role = kind(entry);
    if (role !== "request") {
      const glyph = doc.createElement("span");
      glyph.className = "rsi-record-role-icon";
      glyph.setAttribute("aria-hidden","true");
      glyph.append(icon(doc,role === "user" ? "role-user" : role === "context" ? "role-info" :
        role === "assistant" ? "role-sparkle" : "settings"));
      badge.append(glyph);
    }
    const label = doc.createElement("span");
    label.className = "rsi-record-role-label";
    label.textContent = roleLabel(entry);
    badge.append(label);
    preview = doc.createElement("span");
    preview.textContent = recordPreview(entry,summarize);
    if (entry.role !== "request" && entry.imported) {
      const source = doc.createElement("small");
      source.className = "rsi-imported-source";
      source.textContent = t("history.imported");
      preview.prepend(source);
    }
    toggle.append(badge,preview);
    main.append(toggle);
    show(entry.role !== "request" && expanded.has(entry));
    toggle.onclick = inspectOnly ? () => inspect(row)
      : () => show(!expanded.has(entry));
  }
  if (entry.role === "request" || (entry.role !== "user" && !entry.streaming)) {
    inspector = doc.createElement("div");
    inspector.className = "rsi-record-inspector";
    more.append(inspector);
    if (inspectOnly) inspectButton = toggle;
    else {
      const script = entry.role === "tool" && entry.toolName === "run_code" && entry.intentSeq;
      inspectButton = doc.createElement("button");
      inspectButton.type = "button";
      inspectButton.textContent = script ? "</>" : "{}";
      inspectButton.title = t(script ? "trajectory.code" : "trajectory.details");
      inspectButton.setAttribute("aria-expanded","false");
      inspectButton.onclick = () => inspect(row);
      inspector.append(inspectButton);
    }
  }
  const row:LedgerRow = {
    article,entry,
    updateStream(previous,refreshPreview) {
      if (content && expanded.has(entry)) content.updateStream(previous);
      if (refreshPreview) {
        const next = recordPreview(entry,summarize);
        if (preview!.textContent !== next) preview!.textContent = next;
      }
    },
    update(position,data,folded) {
      const index = String(position);
      if (article.ariaRowIndex !== index) {
        article.ariaRowIndex = index;
        if (inspectButton && inspectButton !== toggle) {
          inspectButton.ariaLabel = inspectButton.title + " · " + t("trajectory.record",{number:position});
        }
      }
      const turn = data?.turn;
      const first = turn?.first === entry;
      const issue = first ? turn.issue : undefined;
      if (issue || outcome) outcome = syncTurnOutcome(main, outcome, issue, "record");
      if (first && folded !== undefined) {
        if (!turnButton) {
          turnButton = doc.createElement("button");
          turnButton.type = "button";
          turnButton.onclick = () => toggleTurn(entry.turnId!,inherited);
          turnCell.replaceChildren(turnButton);
          turnCell.removeAttribute("aria-label");
        }
        if (turnButton.ariaExpanded !== String(!folded)) turnButton.ariaExpanded = String(!folded);
      } else if (turnButton) {
        turnButton = undefined;
        turnCell.replaceChildren();
      }
      if (first) {
        const label = turnButton ?? turnCell;
        const number = "#" + turn.number;
        if (label.textContent !== number) {
          label.textContent = number;
          label.setAttribute("aria-label",t("trajectory.turn",{number:turn.number}));
        }
      } else if (turnCell.hasChildNodes()) {
        turnCell.textContent = "";
        turnCell.removeAttribute("aria-label");
      }
      const total = first && turn.duration !== undefined;
      const elapsed = total ? turn.duration : data?.elapsed;
      if (elapsed !== undefined) {
        const title = t(total ? "trajectory.total" : "trajectory.elapsed");
        const value = time(elapsed);
        if (stamp.title !== title) stamp.title = title;
        if (stamp.textContent !== value) stamp.textContent = value;
      } else if (stamp.hasChildNodes()) {
        stamp.removeAttribute("title");
        stamp.textContent = "";
      }
    },
    open() {
      inspectButton!.setAttribute("aria-expanded","true");
      details = doc.createElement("div");
      request = new AbortController();
      const body = doc.createElement("div");
      body.id = "rsi-trajectory-detail";
      inspectButton!.setAttribute("aria-controls",body.id);
      body.className = "rsi-record-detail";
      details.append(body,resizeHandle(doc,body,request.signal));
      inspector!.append(details);
      if (entry.role === "request") renderRequest(body,entry,controller,request.signal);
      else void showFact(body,entry,controller,inherited,request.signal);
      return body;
    },
    close() {
      request?.abort();
      request = undefined;
      details?.remove();
      details = undefined;
      inspectButton?.removeAttribute("aria-controls");
      inspectButton?.setAttribute("aria-expanded","false");
    },
    tool:content?.tool,
    dispose() {
      content?.dispose();
    },
  };
  return row;
}
