// The editor keeps DOM focus while aria-activedescendant follows the highlighted path.
export function fileCompletion(
  input: HTMLTextAreaElement,
  list: HTMLElement,
  lookup: (query: string, signal: AbortSignal) => Promise<string[]>,
  edited: () => void,
) {
  list.id = "rsi-file-suggestions";
  list.setAttribute("role", "listbox");
  input.setAttribute("aria-autocomplete", "list");
  input.setAttribute("aria-controls", list.id);
  let pending: AbortController | undefined;
  let caret = -1;
  let selected = 0;

  function close() {
    pending?.abort();
    pending = undefined;
    caret = -1;
    if (list.hidden) return;
    list.hidden = true;
    list.replaceChildren();
    input.removeAttribute("aria-activedescendant");
  }

  function highlight(index: number) {
    list.children[selected]?.setAttribute("aria-selected", "false");
    selected = index;
    const option = list.children[index]!;
    option.setAttribute("aria-selected", "true");
    input.setAttribute("aria-activedescendant", option.id);
    option.scrollIntoView({block: "nearest"});
  }

  async function refresh() {
    close();
    if (input.selectionStart !== input.selectionEnd) return;
    const pos = input.selectionStart;
    const query = /(?:^|\s)@([^\s]*)$/.exec(input.value.slice(0, pos))?.[1];
    if (query === undefined) return;
    const request = new AbortController();
    pending = request;
    caret = pos;
    const paths = await lookup(query, request.signal);
    if (request.signal.aborted) return;
    pending = undefined;
    if (!paths.length) { close(); return; }
    const start = pos - query.length - 1;
    const end = pos + /^\S*/.exec(input.value.slice(pos))![0].length;
    for (const [index, path] of paths.entries()) {
      const option = list.ownerDocument.createElement("button");
      option.type = "button";
      option.tabIndex = -1;
      option.id = list.id + "-" + index;
      option.className = "rsi-autocomplete-item";
      option.setAttribute("role", "option");
      option.setAttribute("aria-selected", "false");
      option.textContent = "@" + path;
      option.addEventListener("mousedown", event => event.preventDefault());
      option.addEventListener("click", () => {
        input.setRangeText("@" + path + (end === input.value.length ? " " : ""), start, end, "end");
        close();
        edited();
        input.focus();
      });
      list.append(option);
    }
    list.hidden = false;
    highlight(0);
  }

  input.addEventListener("selectionchange", () => {
    if (caret >= 0 && (input.selectionStart !== caret || input.selectionEnd !== caret)) close();
  });
  input.addEventListener("blur", close);

  function keyDown(event: KeyboardEvent) {
    if (event.target !== input || event.altKey || event.ctrlKey || event.metaKey) return false;
    if (event.key === "Escape" && (pending || !list.hidden)) {
      close();
    } else {
      if (list.hidden || event.shiftKey) return false;
      switch (event.key) {
        case "Tab":
          (list.children[selected] as HTMLButtonElement).click();
          break;
        case "ArrowDown":
        case "ArrowUp": {
          const count = list.children.length;
          highlight((selected + (event.key === "ArrowDown" ? 1 : count - 1)) % count);
          break;
        }
        default: return false;
      }
    }
    event.preventDefault();
    return true;
  }
  return {refresh, close, keyDown};
}
