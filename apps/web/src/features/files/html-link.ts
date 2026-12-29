/** Decode the path only. A query or fragment can contain its own slashes. */
export function linkedAssetPath(reference: string): string {
  const end = reference.search(/[?#]/);
  return decodeURIComponent(end < 0 ? reference : reference.slice(0,end));
}

/** The owner and the opaque HTML renderer admit the same linked elements. */
export function linkedHtmlReference(el: Element): string | null {
  if (el.localName === "script") {
    const type = el.getAttribute("type")?.trim().toLowerCase();
    return !type || type === "text/javascript" || type === "application/javascript"
      ? el.getAttribute("src") : null;
  }
  return el.matches('link[rel~="stylesheet" i]') ? el.getAttribute("href") : null;
}
