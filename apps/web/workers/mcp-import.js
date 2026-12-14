import { parse } from "smol-toml";

function table(value) {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function endpoint(url) {
  if (typeof url !== "string" || url.length > 4096 || !/^https?:\/\//i.test(url)
    || /[\s\\#]|\$\{/.test(url) || (url.length * 3 > 4096 && new TextEncoder().encode(url).length > 4096)) return false;
  try {
    const parsed = new URL(url);
    return !parsed.username && !parsed.password;
  } catch {
    return false;
  }
}

function http(server, codex) {
  if (!table(server)) return false;
  if (codex) {
    if (server.command !== undefined || (server.environment_id !== undefined && server.environment_id !== "local")
      || (server.enabled !== undefined && typeof server.enabled !== "boolean")) return false;
  } else if (server.type !== "http" && server.type !== "streamable-http") return false;
  return endpoint(server.url);
}

const limit = Symbol();
self.onmessage = async ({data: files}) => {
  let bytes = 0;
  if (files.length > 64 || files.some(file => (bytes += file.size) > 16 * 1024 * 1024)) {
    return self.postMessage({error: "limit"});
  }
  const candidates = [];
  let skipped = false, unreadable = false;

  function collect(entries, codex, project = false, off) {
    if (entries === undefined) return;
    if (!table(entries)) throw new Error();
    for (const id in entries) {
      const server = entries[id];
      if (!/^[A-Za-z0-9._-]{1,64}$/.test(id) || !http(server, codex)) {
        skipped = true;
        continue;
      }
      if (candidates.length === 1024) throw limit;
      candidates.push({id, url: server.url, codex, project, disabled: codex ? server.enabled === false : !!off?.has(id)});
    }
  }

  const utf8 = new TextDecoder("utf-8", {fatal: true});
  for (const file of files) {
    const start = candidates.length;
    try {
      const source = utf8.decode(await file.arrayBuffer());
      if (/\.toml$/i.test(file.name)) {
        collect(parse(source).mcp_servers, true);
      } else {
        const data = JSON.parse(source);
        if (!table(data) || (data.projects !== undefined && !table(data.projects))) throw new Error();
        collect(data.mcpServers, false);
        for (const path in data.projects) {
          const project = data.projects[path];
          if (!table(project)) throw new Error();
          if (project.mcpServers === undefined) continue;
          const off = project.disabledMcpServers;
          collect(project.mcpServers, false, true, Array.isArray(off) ? new Set(off) : undefined);
        }
      }
    } catch (error) {
      if (error === limit) return self.postMessage({error: "limit"});
      candidates.length = start;
      unreadable = true;
    }
  }
  self.postMessage({candidates, skipped, unreadable});
};
