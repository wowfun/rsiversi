/** Measure text and atomic chips without including their enclosing block widths. */
function contentRight(parent:Element, range:Range) {
  let right = -Infinity;
  for (const node of parent.childNodes) {
    if (node.nodeType === 3) {
      range.selectNodeContents(node);
      const rect = range.getBoundingClientRect();
      if (rect.width) right = Math.max(right,rect.right);
    } else if (node instanceof Element) {
      const atomic = node instanceof HTMLImageElement || getComputedStyle(node).display.startsWith("inline-");
      right = Math.max(right,atomic ? node.getBoundingClientRect().right : contentRight(node,range));
    }
  }
  return right;
}

class UserBubbleFitter {
  readonly #blocks = new Set<HTMLElement>();
  readonly #resize:ResizeObserver;
  readonly doc:Document;
  constructor(doc:Document) {
    this.doc = doc;
    const range = doc.createRange();
    this.#resize = new ResizeObserver(entries => {
      const changes = entries.map(({target, contentRect:{width,x}}) => {
        const edge = width && contentRight(target,range);
        const gap = edge && Number.isFinite(edge) ? Math.max(0,target.getBoundingClientRect().left+x+width-edge) : 0;
        return {node:target as HTMLElement,transform:gap > 0.5 ? `translateX(${gap}px)` : ""};
      });
      for (const {node,transform} of changes) if (node.style.transform !== transform) node.style.transform = transform;
    });
  }
  #refit = () => {
    for (const node of this.#blocks) {
      this.#resize.unobserve(node);
      this.#resize.observe(node);
    }
  };
  observe(node:HTMLElement) {
    if (!this.#blocks.size) this.doc.fonts?.addEventListener("loadingdone",this.#refit);
    this.#blocks.add(node);
    this.#resize.observe(node);
    return () => {
      this.#resize.unobserve(node);
      this.#blocks.delete(node);
      if (!this.#blocks.size) this.doc.fonts?.removeEventListener("loadingdone",this.#refit);
    };
  }
}
const fitters = new WeakMap<Document,UserBubbleFitter>();

export function fitUserBubble(body:HTMLElement,text:string) {
  if (!text || text.length > 12_000 || typeof ResizeObserver === "undefined") return;
  const doc = body.ownerDocument;
  let fitter = fitters.get(doc);
  if (!fitter) fitters.set(doc,fitter = new UserBubbleFitter(doc));
  const lines = doc.createElement("div");
  lines.className = "rsi-bubble-lines";
  while (body.firstChild) lines.append(body.firstChild);
  body.append(lines);
  return fitter.observe(lines);
}
