import {readPdf} from "./pdf-parser.js";
import {fitWidthZoom,orientedSize,paintPage,rasterSize,textRuns} from "./pdf-raster.js";
import {readOpenXml} from "./openxml-sheet.js";
import {MAX_SHEET_CELLS} from "./workbook-layout.js";

const documents = new Map();

function pageResult(document, {index,zoom,available,rotation,dpr}) {
  const page = document.pages[index];
  let dimensions = document.first;
  try {
    const {width,height,rotate} = page;
    dimensions = {width,height,rotate};
    if (index === 0) document.first = dimensions;
    const size = orientedSize(dimensions,rotation);
    zoom ??= fitWidthZoom(available,size.width);
    const {w,h,ratio} = rasterSize(size.width * zoom,size.height * zoom,dpr);
    const surface = typeof OffscreenCanvas === "function" && OffscreenCanvas.prototype.transferToImageBitmap
      ? new OffscreenCanvas(w,h) : null;
    const context = surface?.getContext("2d",{alpha:false});
    if (document.previous !== page) {
      document.previous?.release();
      document.previous = page;
    }
    const runs = textRuns(page.texts);
    if (context) {
      paintPage(context,page,size.angle,zoom,ratio);
      return {zoom,dimensions,runs,bitmap:surface.transferToImageBitmap()};
    }
    const {texts,rects,lines} = page;
    return {zoom,dimensions,runs,display:{width,height,texts,rects,lines},w,h,ratio};
  } catch {
    zoom ??= fitWidthZoom(available,orientedSize(dimensions,rotation).width);
    return {zoom,dimensions,failed:true};
  }
}

self.onmessage = ({data}) => {
  const {id,format,bytes,index,revision} = data;
  try {
    if (format === "xlsx") {
      self.postMessage({id,sheets:readOpenXml(bytes,MAX_SHEET_CELLS)});
      return;
    }
    if (format === "close") {
      documents.delete(id);
      return;
    }
    if (format === "pdf") {
      const {pages} = readPdf(bytes);
      documents.set(id,{pages,first:{width:612,height:792,rotate:0}});
    }
    const document = documents.get(id);
    if (!document) return;
    const result = pageResult(document,data);
    self.postMessage({id,total:document.pages.length,index,revision,...result},result.bitmap ? [result.bitmap] : []);
  } catch (error) {
    self.postMessage({id,error:error.message});
  }
};
