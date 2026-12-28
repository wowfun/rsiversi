/** The owner and the opaque HTML renderer admit the same linked elements. */
export function linkedHtmlReference(el: Element): string | null {
  if (el.localName === "script") {
    const type = el.getAttribute("type")?.trim().toLowerCase();
    return !type || type === "text/javascript" || type === "application/javascript"
      ? el.getAttribute("src") : null;
  }
  return el.matches('link[rel~="stylesheet" i]') ? el.getAttribute("href") : null;
}
