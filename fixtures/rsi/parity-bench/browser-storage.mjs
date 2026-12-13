// The transient browser export can contain credentials. Return only aggregate counts.
function fieldPaths(value, fields, prefix = '') {
  if (Array.isArray(value)) {
    for (const element of value) fieldPaths(element, fields, prefix + '[]');
  } else if (value && typeof value === 'object') {
    for (const [name, child] of Object.entries(value)) {
      const key = prefix + '.' + JSON.stringify(name);
      fields.add(key);
      fieldPaths(child, fields, key);
    }
  }
}

function storageFields(entries) {
  let count = entries.length;
  for (const {value} of entries) {
    if (!/^\s*[[{]/.test(value)) continue;
    let decoded;
    try { decoded = JSON.parse(value); } catch { continue; }
    const fields = new Set();
    fieldPaths(decoded, fields);
    count += fields.size;
  }
  return count;
}

export function browserFields({cookies, origins}, {session, files, unsupported}) {
  const persistent = cookies.filter(cookie => cookie.expires > 0).length;
  let local = 0, records = 0, indexed = 0, encoded = 0;
  for (const origin of origins) {
    local += storageFields(origin.localStorage);
    for (const db of origin.indexedDB ?? []) {
      for (const store of db.stores) {
        const fields = new Set();
        for (const record of store.records) {
          records++;
          if (record.valueEncoded !== undefined) encoded++;
          else fieldPaths(record.value, fields);
        }
        indexed += store.records.length + fields.size;
      }
    }
  }
  const opfs = storageFields(files);
  return {
    fields: encoded || unsupported ? 'unknown' : local + persistent + indexed + opfs,
    opfs, unsupported,
    local, persistent_cookies: persistent, indexed, records, encoded,
    session: storageFields(session), session_cookies: cookies.length - persistent,
  };
}

export async function measureBrowserFields(page) {
  const storage = await page.evaluate(async () => {
    const session = Object.values(sessionStorage).map(value => ({value}));
    const files = [];
    let unsupported = (await caches.keys()).length;
    const directory = await navigator.storage.getDirectory();
    for await (const handle of directory.values()) {
      if (handle.kind !== 'file' || !handle.name.endsWith('.json')) {
        unsupported++;
        continue;
      }
      const file = await handle.getFile();
      files.push({value:await file.text()});
    }
    return {session, files, unsupported};
  });
  return browserFields(await page.context().storageState({indexedDB:true}), storage);
}
