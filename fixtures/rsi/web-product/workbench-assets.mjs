import { readFile } from 'node:fs/promises';
import { extname } from 'node:path';
import { compileOwnedWorkbenchAssets } from '../../../apps/web/scripts/build-workbench.mjs';

const root = new URL('../../../apps/web/', import.meta.url);
const [documents, sandbox, logo] = await Promise.all([
  compileOwnedWorkbenchAssets(),
  readFile(new URL('plugin-sandbox.html', root)),
  readFile(new URL('public/logo.svg', root)),
]);

const types = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.svg': 'image/svg+xml',
};

export function serveWorkbenchAsset(path, res, headers) {
  let bytes;
  if (path === '/logo.svg') bytes = logo;
  else if (path === '/plugin-sandbox.html') bytes = sandbox;
  else if (path.startsWith('/document/')) {
    path = path.slice('/document/'.length) || 'index.html';
    bytes = documents.get(path);
  }
  if (!bytes) return res.writeHead(404).end();
  res.setHeader('content-type', types[extname(path)] ?? 'application/octet-stream');
  res.writeHead(200, headers);
  res.end(bytes);
}
