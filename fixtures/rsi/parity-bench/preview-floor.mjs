import { once } from 'node:events';
import { createServer } from 'node:http';

/** Shared minimum path. The test supplies the next read, never a caller-selected file path. */
export async function previewFloor(product, read) {
  let requested;
  const server = createServer(async (req, res) => {
    res.setHeader('cache-control','no-store');
    if (req.url === '/') {
      res.setHeader('content-type','text/html; charset=utf-8');
      res.end('<!doctype html><button>Open</button><pre></pre><iframe sandbox="allow-scripts"></iframe>');
    } else if (req.url === '/sample' && requested) {
      const file = requested;
      requested = null;
      try {
        res.setHeader('content-type','application/octet-stream');
        res.end(await read(file));
      } catch { res.writeHead(500).end(); }
    } else res.writeHead(404).end();
  });
  server.listen(0,'127.0.0.1');
  await once(server,'listening');
  let page;
  async function close() {
    try { await page?.close(); } finally { server.close(); }
  }
  try {
    page = await product.context().newPage();
    await page.goto('http://127.0.0.1:'+server.address().port+'/');
    await page.evaluate(() => {
      const button = document.querySelector('button');
      const box = document.querySelector('pre');
      const frame = document.querySelector('iframe');
      frame.srcdoc = '<script>onmessage=e=>{if(e.source===parent){document.body.textContent=e.data.byteLength;parent.postMessage(document.body.offsetWidth,"*")}}</script><body></body>';
      window.armFloor = mode => {
        box.replaceChildren();
        frame.hidden = mode !== 'html';
        button.onclick = () => {
          window.blank = (async () => {
            const start = performance.now();
            const response = await fetch('/sample');
            if (!response.ok) throw Error("Fixture read failed");
            const bytes = await response.arrayBuffer();
            if (!bytes.byteLength) throw Error("Missing fixture bytes");
            if (mode === 'html') {
              await new Promise((resolve,reject) => {
                const timer = setTimeout(()=>reject(Error("No iframe reply")),10000);
                const reply = event => {
                  if (event.source !== frame.contentWindow || !(event.data > 0)) return;
                  removeEventListener('message',reply);
                  clearTimeout(timer);
                  resolve();
                };
                addEventListener('message',reply);
                frame.contentWindow.postMessage(bytes,'*',[bytes]);
              });
            } else if (mode === 'png') {
              const img = document.createElement('img');
              img.src = URL.createObjectURL(new Blob([bytes],{type:'image/png'}));
              box.append(img);
              try { await img.decode(); } finally { URL.revokeObjectURL(img.src); }
              if (!img.offsetWidth) throw Error("Missing image");
            } else {
              box.textContent = bytes.byteLength;
              if (!box.offsetWidth) throw Error("Missing text");
            }
            return performance.now()-start;
          })();
        };
      };
      return new Promise(resolve => frame.onload = () => resolve());
    });
    await product.bringToFront();
    return {
      async sample(mode,file) {
        await page.bringToFront();
        requested = file;
        await page.evaluate(value=>window.armFloor(value),mode);
        await page.getByRole('button',{name:'Open'}).click();
        const elapsed = await page.evaluate(()=>window.blank);
        await product.bringToFront();
        return elapsed;
      },
      close,
    };
  } catch (error) {
    await close();
    throw error;
  }
}
