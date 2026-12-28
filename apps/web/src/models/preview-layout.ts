/** Files keeps a used parser warm between selections. Only live layout requests own it otherwise. */
let navigators = 0;
let worker: Worker | undefined;
let legacy: Promise<Blob> | undefined;
let sequence = 0;
type LayoutResult = {id: number; error?: string; bitmap?: ImageBitmap};
type Receive = (page: LayoutResult) => void;
const viewers = new Map<number,Receive>();

function stop() {
  worker?.terminate();
  worker = undefined;
  viewers.clear();
}

export function retainFileNavigator() {
  navigators++;
  return releaseFileNavigator;
}

function releaseFileNavigator() {
  if (--navigators) return;
  legacy = undefined;
  if (!viewers.size) stop();
}

export function loadLegacyParser(unavailable: string) {
  if (legacy) return legacy;
  const request = fetch("/document/assets/preview-xls.js").then(response => {
    if (!response.ok) throw new Error(unavailable);
    return response.blob();
  });
  legacy = request;
  const discard = () => { if (legacy === request) legacy = undefined; };
  void request.then(() => { if (!navigators) discard(); }, discard);
  return request;
}

export function layoutSession(format: "pdf" | "xlsx", receive: Receive) {
  if (!worker) {
    worker = new Worker("/document/assets/preview-layout.js");
    worker.onmessage = ({data}:MessageEvent<LayoutResult>) => {
      const viewer = viewers.get(data.id);
      if (viewer) viewer(data);
      else data.bitmap?.close();
    };
    worker.onerror = () => {
      const pending = Array.from(viewers.entries());
      stop();
      for (const [id,viewer] of pending) viewer({id,error:"invalid"});
    };
  }
  const id = ++sequence;
  viewers.set(id,receive);
  return {
    send(data:{bytes?: Uint8Array<ArrayBuffer>}) {
      worker?.postMessage({id,...data},data.bytes ? [data.bytes.buffer] : []);
    },
    close() {
      if (!viewers.delete(id)) return;
      if (!navigators && !viewers.size) stop();
      else if (format === "pdf") worker!.postMessage({id,format:"close"});
    },
  };
}
