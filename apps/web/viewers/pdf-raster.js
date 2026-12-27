export function fitWidthZoom(available, width) {
  return Math.min(1,Math.max(1,available) / width);
}

export function quarterTurn(x,y,angle) {
  switch ((angle + 360) % 360) {
    case 90: return [1-y,x];
    case 180: return [1-x,1-y];
    case 270: return [y,1-x];
    default: return [x,y];
  }
}

export function orientedSize({width,height,rotate}, rotation) {
  const angle = (rotate + rotation) % 360;
  return angle === 90 || angle === 270 ? {width:height,height:width,angle} : {width,height,angle};
}

export function rasterSize(width,height,dpr) {
  const ratio = Math.min(dpr,Math.sqrt(16 * 1024 * 1024 / (width * height)));
  return {w:Math.max(1,Math.floor(width*ratio)),h:Math.max(1,Math.floor(height*ratio)),ratio};
}

/** Preserve page selection without a span per glyph on complex PDFs. */
export function textRuns(texts) {
  const runs = [];
  for (let i = 0; i < texts.length;) {
    const {x,y,fontSize,str,w} = texts[i++];
    let text = str;
    let end = x + (w || str.length * fontSize * 0.52);
    while (i < texts.length) {
      const next = texts[i];
      if (Math.abs(next.y-y)>1.2 || Math.abs(next.fontSize-fontSize)>1 || next.x<end-4) break;
      text += (next.x-end>fontSize*0.15 ? " " : "") + next.str;
      end = next.x + (next.w || next.str.length * next.fontSize * 0.52);
      i++;
    }
    runs.push({x,y,fontSize,text});
  }
  return runs;
}

export function paintPage(ctx,pg,deg,scale,dpr) {
  const swapped = deg === 90 || deg === 270;
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  ctx.save();
  ctx.scale(dpr * scale, dpr * scale);
  if ("textRendering" in ctx) ctx.textRendering = "optimizeSpeed";
  ctx.fillStyle = "#ffffff";
  ctx.fillRect(0, 0, swapped ? pg.height : pg.width, swapped ? pg.width : pg.height);
  if (deg === 90) { ctx.translate(pg.height, 0); ctx.rotate(Math.PI / 2); }
  else if (deg === 180) { ctx.translate(pg.width, pg.height); ctx.rotate(Math.PI); }
  else if (deg === 270) { ctx.translate(0, pg.width); ctx.rotate(-Math.PI / 2); }

  let lastFill = "#ffffff";
  let lastStroke = "";
  let lastLineWidth = -1;
  let batchFill = null;
  let fillPathOpen = false;
  const flushRectFill = () => {
    if (fillPathOpen) {
      ctx.fill();
      fillPathOpen = false;
      batchFill = null;
    }
  };
  for (const r of pg.rects || []) {
    if (r.fill && !r.stroke) {
      if (r.fill !== batchFill) {
        flushRectFill();
        batchFill = r.fill;
        if (r.fill !== lastFill) { ctx.fillStyle = r.fill; lastFill = r.fill; }
        ctx.beginPath();
        fillPathOpen = true;
      }
      ctx.rect(r.x, r.y, r.w, r.h);
      continue;
    }
    flushRectFill();
    if (r.fill) {
      if (r.fill !== lastFill) { ctx.fillStyle = r.fill; lastFill = r.fill; }
      ctx.fillRect(r.x, r.y, r.w, r.h);
    }
    if (r.stroke) {
      const lw = r.lineWidth || 1;
      if (r.stroke !== lastStroke) { ctx.strokeStyle = r.stroke; lastStroke = r.stroke; }
      if (lw !== lastLineWidth) { ctx.lineWidth = lw; lastLineWidth = lw; }
      ctx.strokeRect(r.x, r.y, r.w, r.h);
    }
  }
  flushRectFill();

  const lines = pg.lines || [];
  if (lines.length > 0) {
    let batchStroke = null;
    let batchWidth = -1;
    let pathOpen = false;
    for (const l of lines) {
      const st = l.stroke || "#111827";
      const lw = l.lineWidth || 1;
      if (st !== batchStroke || lw !== batchWidth) {
        if (pathOpen) ctx.stroke();
        batchStroke = st;
        batchWidth = lw;
        ctx.beginPath();
        if (st !== lastStroke) { ctx.strokeStyle = st; lastStroke = st; }
        if (lw !== lastLineWidth) { ctx.lineWidth = lw; lastLineWidth = lw; }
        pathOpen = true;
      }
      ctx.moveTo(l.x1, l.y1);
      ctx.lineTo(l.x2, l.y2);
    }
    if (pathOpen) ctx.stroke();
  }

  let lastFontSize = -1;
  let lastBold = false;
  let lastItalic = false;
  for (const t of pg.texts || []) {
    const fill = t.color || "#111827";
    if (fill !== lastFill) { ctx.fillStyle = fill; lastFill = fill; }
    const bold = Boolean(t.bold);
    const italic = Boolean(t.italic);
    if (t.fontSize !== lastFontSize || bold !== lastBold || italic !== lastItalic) {
      lastFontSize = t.fontSize;
      lastBold = bold;
      lastItalic = italic;
      ctx.font = `${italic ? "italic " : ""}${bold ? "700 " : ""}${t.fontSize}px Arial, Helvetica, sans-serif`;
    }
    ctx.fillText(t.str, t.x, t.y);
  }
  ctx.restore();
}
