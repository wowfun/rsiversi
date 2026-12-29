/** Keep the point under the wheel or the center of the viewport in place across a scale change. */
export function anchorImageZoom(img: HTMLImageElement, before: DOMRect, pointer?: WheelEvent) {
  if (!before.width) return;
  const stage = img.parentElement!;
  const view = stage.getBoundingClientRect();
  const x = pointer?.clientX ?? view.left + stage.clientWidth / 2;
  const y = pointer?.clientY ?? view.top + stage.clientHeight / 2;
  const after = img.getBoundingClientRect();
  const ratio = after.width / before.width;
  stage.scrollLeft += after.left + (x - before.left) * ratio - x;
  stage.scrollTop += after.top + (y - before.top) * ratio - y;
}

export function bindImagePan(img: HTMLImageElement) {
  const stage = img.parentElement!;
  img.draggable = false;
  let drag: {id: number, x: number, y: number} | undefined;
  img.addEventListener("pointerdown", event => {
    if (drag || event.button !== 0 || event.pointerType === "touch" || !stage.classList.contains("is-pannable")) return;
    stage.setPointerCapture(event.pointerId);
    drag = {id:event.pointerId, x:stage.scrollLeft + event.clientX, y:stage.scrollTop + event.clientY};
    stage.classList.add("is-panning");
    stage.addEventListener("pointermove", pan);
  });
  function pan(event: PointerEvent) {
    if (drag?.id !== event.pointerId) return;
    stage.scrollLeft = drag.x - event.clientX;
    stage.scrollTop = drag.y - event.clientY;
  }
  function endPan(event?: PointerEvent) {
    if (event && drag?.id !== event.pointerId) return;
    drag = undefined;
    stage.classList.remove("is-panning");
    stage.removeEventListener("pointermove", pan);
  }
  stage.addEventListener("lostpointercapture", endPan);
  stage.addEventListener("pointercancel", endPan);
  return function refreshPan() {
    const pannable = stage.scrollWidth > stage.clientWidth || stage.scrollHeight > stage.clientHeight;
    if (drag && !pannable) endPan();
    stage.classList.toggle("is-pannable", pannable);
    stage.tabIndex = pannable ? 0 : -1;
  };
}
