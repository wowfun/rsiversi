import { createHash, generateKeyPairSync, sign } from 'node:crypto';
import { createServer } from 'node:http';

export const digest = value => createHash('sha256').update(value).digest('hex');
const bytes = value => Buffer.from(JSON.stringify(value));
const { publicKey, privateKey } = generateKeyPairSync('ed25519');
export const pin = publicKey.export({ type:'spki', format:'der' }).subarray(-32).toString('hex');

function publish(name) {
  const responses = new Map();
  const packages = {};
  function pkg(id, dependencies = []) {
    const contents = Buffer.from('format = 1\n# ' + name + ' ' + id + '\n');
    const manifest = bytes({
      format:2, name:id, version:'1', target:'portable', dependencies, requires:[],
      files:[{path:'profile.toml',bytes:contents.length,digest:digest(contents),executable:false}],
      exports:{main:{kind:'application_profile',path:'profile.toml'}},
    });
    const target = {manifest:id + '/package.json',digest:digest(manifest)};
    packages[id] = {portable:target};
    responses.set(target.manifest, manifest);
    responses.set(id + '/profile.toml', contents);
    return {name:id,digest:target.digest};
  }
  const base = pkg('palette');
  pkg('editor', [base]);
  pkg('preview');
  const now = Math.floor(Date.now()/1000);
  const payload = bytes({format:1,name,sequence:1,issued:now-60,expires:now+3600,packages});
  responses.set('repository.json', bytes({
    payload:payload.toString('hex'), signature:sign(null,payload,privateKey).toString('hex'),
  }));
  responses.set('index.json', bytes({ format:1, title:name,
    plugins:Object.keys(packages).map(id=>({name:id,
      versions:[{version:'1.0.0',publishTimestamp:1,source:{type:'npm'}}]})) }));
  return responses;
}

export async function serveMarket() {
  const repositories = new Map(['first','second'].map(name => [name, publish(name)]));
  const requests = [];
  const transfers = {};
  const server = createServer(async (req,res) => {
    const [, name, ...parts] = req.url.split('/');
    const path = parts.join('/');
    const response = repositories.get(name)?.get(path);
    if (!response) return res.writeHead(404).end();
    requests.push(req.url);
    if (transfers.pause && path === 'preview/profile.toml') await transfers.pause();
    if (transfers.tamper && path === 'palette/profile.toml') {
      const changed = Buffer.from(response);
      changed[0] ^= 1;
      return res.end(changed);
    }
    res.end(response);
  });
  await new Promise(resolve => server.listen(0,'127.0.0.1',resolve));
  const repository = name => ({ name, url:'http://127.0.0.1:' + server.address().port + '/' + name, public_key:pin });
  return {requests, repository, transfers, server, repositories};
}
