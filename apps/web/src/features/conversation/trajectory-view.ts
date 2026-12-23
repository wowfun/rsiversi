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
    if (id && !turn) {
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
  element.append(legend, canvas);
  let records:readonly Entry[] = [];
  let inherited = 0;
  let offsets: Float64Array | undefined;
  let selected = -1;
  let hovered = -1;
  let width = 0;
  const offset = (i:number) => offsets ? offsets[i]! : i / records.length;
  function paint() {
    if (!width || !records.length) return;
    const ctx = canvas.getContext("2d")!;
    const w = canvas.width, h = canvas.height / 3;
    const barH = Math.round(h * 0.6);
    ctx.clearRect(0,0,w,canvas.height);
    let lastFill = "";
    let prevLane = -1;
    let prevRight = -1;
    for (let i = 0; i < records.length; i++) {
      const entry = records[i]!;
      const role = kind(entry);
      const x = Math.floor(offset(i) * w);
      const lane = role === "assistant" ? 1 : role === "tool" ? 2 : 0;
      const fill = entry.isError ? "#db5757" : palette[role];
      const barW = Math.max(1, Math.floor(offset(i + 1) * w) - x - 2);
      const right = x + barW;
      if (lane === prevLane && fill === lastFill && right <= prevRight) continue;
      if (fill !== lastFill) {
        ctx.fillStyle = fill;
        lastFill = fill;
      }
      prevLane = lane;
      prevRight = right;
      ctx.fillRect(x, Math.round(lane * h + h * 0.2), barW, barH);
    }
    if (selected >= 0) {
      ctx.fillStyle = palette.user;
      ctx.fillRect(Math.floor(w * offset(selected)),0,2,canvas.height);
    }
  }
  const resize = new ResizeObserver(([size])=>{
    width = size!.contentRect.width;
    if (!width) return;
    const nextW = Math.round(width * devicePixelRatio);
    const nextH = Math.round(size!.contentRect.height * devicePixelRatio);
    if (canvas.width !== nextW) canvas.width = nextW;
    if (canvas.height !== nextH) canvas.height = nextH;
    paint();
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
      paint();
    },
    dispose() { resize.disconnect(); },
  };
}

const palette = {user:"#6b93ec", assistant:"#977dba", system:"#84888c", context:"#61b985", tool:"#cf953e"};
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
    button.append(icon(doc, id === "duration" ? "clock" : id === "wrap" ? "keyboard" : "list"), t("trajectory." + id));
    button.setAttribute("aria-pressed","false");
    button.title = t("trajectory." + off);
    button.onclick = () => {
      const pressed = button.getAttribute("aria-pressed") !== "true";
      button.setAttribute("aria-pressed",String(pressed));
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
  toolbar.append(status, filter);
  host.replaceChildren(toolbar,track.element);
  filter.placeholder = t("trajectory.search");
  filter.setAttribute("aria-label", t("trajectory.filter"));
  return {
    project(entries:readonly Entry[], inherited:boolean, running:boolean, query?:RegExp) {
      if (inherited && parentInput !== entries) {
        parentInput = entries;
        parentRows = trajectoryRows(entries);
      } else if (!inherited && (localInput !== entries || liveTurn !== running)) {
        liveTurn = running;
        localInput = entries;
        localRows = trajectoryRows(entries, turn => controller.turnResult(turn));
      }
      const rows = inherited ? parentRows : localRows;
      const shown = query ? Object.freeze(entries.filter(entry => matchesTrajectory(entry,query)))
        : !collapsed && !subcallsHidden ? entries : Object.freeze(entries.filter(entry => {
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
      transcript.classList.toggle("rsi-actual-time", active && duration);
      transcript.classList.toggle("rsi-wrap-json", active && wrap);
      if (active && toolbar.parentNode !== host) host.replaceChildren(toolbar, track.element);
    },
    dispose() {
      track.dispose();
      transcript.classList.remove("rsi-actual-time","rsi-wrap-json");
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

function inspector(doc:Document, entry:Entry, controller:WorkbenchController, inherited:boolean) {
  const element = doc.createElement("div");
  element.className = "rsi-record-inspector";
  const toggle = doc.createElement("button");
  const body = doc.createElement("div");
  toggle.type = "button";
  const seq = inherited ? undefined : entry.role === "tool" ? entry.intentSeq : entry.role === "system" ? entry.factSeq : undefined;
  const script = entry.toolName === "run_code" && seq;
  toggle.textContent = script ? "</>" : "{}";
  toggle.title = t(script ? "trajectory.code" : "trajectory.details");
  toggle.setAttribute("aria-label",toggle.title);
  toggle.setAttribute("aria-expanded","false");
  body.hidden = true;
  element.append(toggle,body);
  let request:AbortController | undefined;
  function clear() {
    request?.abort();
    request = undefined;
    toggle.setAttribute("aria-expanded","false");
    body.hidden = true;
    body.replaceChildren();
  }
  toggle.onclick = async () => {
    if (!body.hidden) return clear();
    body.hidden = false;
    toggle.setAttribute("aria-expanded","true");
    if (!seq) {
      body.append(jsonTree(doc, entry.toolResult ?? entry));
      return;
    }
    request = new AbortController();
    const {signal} = request;
    body.textContent = t("tool.raw.loading");
    try {
      const source = await controller.recordedFact(seq, signal);
      if (signal.aborted) return;
      if (entry.role === "tool") {
        if (source.type !== "tool_intent" || source.effect_id !== entry.effectId) throw new Error();
        const args = source.arguments as Record<string,unknown>;
        const input = script && typeof args?.script === "string" ? program(doc,args) : jsonTree(doc,args);
        const label = doc.createElement("strong");
        label.textContent = t("trajectory.arguments");
        body.replaceChildren(label,input);
        if (entry.toolResult) {
          const result = doc.createElement("details");
          const summary = doc.createElement("summary");
          summary.textContent = t("tool.result");
          result.append(summary);
          result.ontoggle = () => {
            if (result.open && result.childElementCount === 1) result.append(jsonTree(doc,entry.toolResult));
          };
          body.append(result);
        }
      } else body.replaceChildren(jsonTree(doc,source));
    } catch {
      if (!signal.aborted) body.textContent = t("tool.raw.failed");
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
  function attach(data:Row | undefined) {
    if (data !== row || !attached) update(row = data);
    if (attached) return;
    attached = true;
    article.setAttribute("role","row");
    article.dataset.recordRole = role;
    main.append(...article.childNodes);
    article.append(number,main,stamp,action);
  }
  function detach() {
    if (!attached) return;
    attached = false;
    inspect?.clear();
    article.replaceChildren(...main.childNodes);
    article.removeAttribute("role");
    delete article.dataset.recordRole;
  }
  attach(row);
  return {
    get main() { return attached ? main : article; },
    get attached() { return attached; },
    attach,
    detach,
    update(data:Row | undefined) {
      if (data !== row) update(row = data);
    },
    remove: detach,
  };
}
