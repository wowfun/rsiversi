import {parseFrameJson} from "../../kernel/mux-client.ts";
import {FILES_API,MEDIA_API} from "../../kernel/wire-contracts.ts";
import type {ConversationEntry,SessionViewController} from "../../models/session-store.ts";
import {workspacePathHex} from "../files/file-path.ts";
import {imageThumbnail} from "./image-lightbox.ts";

export type RecordedImage = {id:string; mime:string; width:number; height:number; bytes:number};

export function recordedImages(result:ConversationEntry["toolResult"]) {
  let images:RecordedImage[] | undefined;
  if (Array.isArray(result?.content)) for (const block of result.content) {
    if (block?.type === "image" && block.media) (images ??= []).push(block.media);
  }
  return images;
}

/** Paths are interpreted by the execution bound to the row's Session on the Host.
 * The API accepts the Session ID only. Never send a client-selected SSH target. */
export function rowImages(view:SessionViewController) {
  const {targetSessionId:target,mux,coordinates} = view;
  const scope = new AbortController();
  const signal = AbortSignal.any([scope.signal,view.signal]);
  const urls = new Map<string,Promise<string>>();
  signal.addEventListener("abort",() => {
    for (const url of urls.values()) void url.then(URL.revokeObjectURL,()=>{});
    urls.clear();
  },{once:true});
  return {
    dispose:() => scope.abort(),
    image(path:string) {
      if (signal.aborted || /^[/\\]{2}/.test(path) || !/\.(?:jpe?g|png|gif|webp|avif|bmp)$/i.test(path)) return;
      if (/^[a-z][a-z0-9+.-]*:/i.test(path) && !/^[a-z]:[/\\]/i.test(path)) return;
      try { path = decodeURIComponent(path); } catch { return; }
      if (coordinates?.location.kind === "ssh" && /^[a-z]:\\/i.test(path)) return;
      let url = urls.get(path);
      if (!url) {
        url = mux.callRaw(`/api/v2/${FILES_API}/files/image/2/read`,{target,input:workspacePathHex(path)},signal)
          .then(frame => {
            signal.throwIfAborted();
            return URL.createObjectURL(new Blob([frame.binaryBytes],{type:parseFrameJson<string>(frame)}));
          });
        urls.set(path,url);
      }
      return url;
    },
  };
}

/** Only canonical local Media is eligible for automatic display. */
export function inlineImages(parent:HTMLElement,view:SessionViewController,images:RecordedImage[]) {
  const scope = new AbortController();
  const signal = AbortSignal.any([scope.signal,view.signal]);
  const gallery = parent.ownerDocument.createElement("div");
  gallery.className = "rsi-message-images rsi-tool-images";
  parent.append(gallery);
  for (const image of images) {
    const button = imageThumbnail(parent.ownerDocument,undefined,`${image.width} × ${image.height}`,"rsi-attachment-thumb");
    button.dataset.action = "open-lightbox";
    button.disabled = true;
    gallery.append(button);
    void view.mux.callRaw(`/api/v2/${MEDIA_API}/media/read/1/read`,image,signal).then(frame => {
      if (signal.aborted) return;
      const url = URL.createObjectURL(new Blob([frame.binaryBytes],{type:image.mime}));
      signal.addEventListener("abort",()=>URL.revokeObjectURL(url),{once:true});
      button.querySelector("img")!.src = url;
      button.disabled = false;
    }).catch(()=>button.remove());
  }
  return () => {
    scope.abort();
    gallery.remove();
  };
}
