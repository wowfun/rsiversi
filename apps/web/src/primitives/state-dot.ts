export type DotState = "idle" | "warning" | "done" | "error" | "unknown" | "ongoing";

export function stateDot(doc: Document, state: DotState) {
  const dot = doc.createElement("span");
  dot.className = "rsi-state-dot";
  setDotState(dot, state);
  return dot;
}

export function setDotState(dot: HTMLElement, state: DotState) {
  if (dot.dataset.state === state) return;
  dot.dataset.state = state;
  if (state === "ongoing") {
    // Clip the two ends of the rotating arc independently.
    const doc = dot.ownerDocument;
    dot.append(doc.createElement("span"), doc.createElement("span"));
  } else if (dot.firstChild) dot.replaceChildren();
}
