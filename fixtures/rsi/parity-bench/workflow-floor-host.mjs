// One loopback child for a single driver sample. Serve only the actions in the measured workflow.
import { createHash, randomBytes } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';

const [locale, theme] = process.argv.slice(2);
const corpus = JSON.parse(await readFile(new URL('../active-workspace.json', import.meta.url)));
const ticket = randomBytes(32).toString('hex');
const html = `<!doctype html><meta charset="utf-8"><script type="module" src="/steps.mjs"></script>
<style>
body{margin:0}
#root:not([hidden]){display:grid;grid-template-columns:260px 1fr 360px;height:100dvh}
#root>*{overflow:auto}
</style>
<main id="root" hidden>
  <nav>
    <button id="open"></button><button id="search">Search</button>
    <input id="query" type="search" hidden><button id="result" hidden></button>
  </nav>
  <section>
    <p id="answer" hidden></p>
    <textarea id="prompt"></textarea><button id="send" disabled>Send</button>
    <button id="stop" hidden>Stop</button><p id="reply"></p>
  </section>
  <aside>
    <button id="inspect" hidden>Inspect</button><button id="guide" hidden>Files</button>
    <button id="file" hidden></button><pre id="preview"></pre>
  </aside>
</main>`;
const steps = `
const get = id => document.getElementById(id);
const launch = await fetch('/launch', {method:'POST', body:location.hash.slice('#rsi-launch='.length)});
const {locale, theme, corpus} = await launch.json();
const html = document.documentElement;
html.lang = locale;
html.dataset.theme = html.style.colorScheme = theme;
get('open').textContent = get('result').textContent = corpus.seed;
get('answer').textContent = corpus.answer;
get('file').textContent = corpus.file;
get('open').onclick = get('result').onclick = () => {
  get('open').setAttribute('aria-selected', 'true');
  get('query').hidden = get('result').hidden = true;
  get('answer').hidden = false;
};
get('search').onclick = () => {
  get('open').removeAttribute('aria-selected');
  get('answer').hidden = true;
  get('query').hidden = false;
};
get('query').oninput = e => get('result').hidden = e.target.value !== corpus.seed;
get('prompt').oninput = e => get('send').disabled = e.target.value !== corpus.prompt;
get('send').onclick = async () => {
  get('send').disabled = true;
  const reply = await fetch('/turn', {method:'POST', body:get('prompt').value});
  const reader = reply.body.getReader();
  const decoder = new TextDecoder();
  for (;;) {
    const {value, done} = await reader.read();
    if (done) break;
    get('reply').textContent += decoder.decode(value, {stream:true});
    get('stop').hidden = get('inspect').hidden = false;
  }
  get('stop').hidden = true;
};
get('inspect').onclick = () => get('guide').hidden = false;
get('guide').onclick = () => get('file').hidden = false;
get('file').onclick = () => get('preview').textContent = corpus.contents;
const socket = new WebSocket('ws://' + location.host + '/events');
socket.onopen = () => {
  history.replaceState(null, '', '/');
  get('root').hidden = false;
};`;

let held, released = false;
function release() {
  if (!held || released) return false;
  held.end(corpus.released);
  released = true;
  return true;
}
const server = createServer(async (request, response) => {
  const send = (type, body) => response.writeHead(200, {'content-type':type}).end(body);
  if (request.url === '/') return send('text/html; charset=utf-8', html);
  if (request.url === '/steps.mjs') return send('text/javascript', steps);
  if (request.method === 'POST') {
    let body = '';
    for await (const chunk of request) body += chunk;
    if (request.url === '/launch' && body === ticket)
      return send('application/json', JSON.stringify({locale, theme, corpus}));
    if (request.url === '/turn' && body === corpus.prompt && !held) {
      held = response;
      response.writeHead(200, {'content-type':'text/plain; charset=utf-8'});
      response.write(corpus.waiting);
      return;
    }
    if (request.url === '/release' && release()) return response.writeHead(204).end();
    if (request.url === '/durable' && released) return send('application/json', '{"ok":true}');
  }
  response.writeHead(404).end();
});
server.on('upgrade', (request, socket) => {
  const accept = createHash('sha1').update(request.headers['sec-websocket-key'] +
    '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
  socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n' +
    'Sec-WebSocket-Accept: ' + accept + '\r\n\r\n');
});
process.stdin.once('data', release);
process.stdin.once('end', () => process.exit(0));
server.listen(0, '127.0.0.1', () => {
  console.log('http://127.0.0.1:' + server.address().port + '/#rsi-launch=' + ticket);
});
