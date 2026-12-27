import { BlobReader, unzipRaw } from "unzipit";

const MAX_ENTRY = 256 * 1024 * 1024;

// unzipit reads the central directory as a range and streams selected payloads.
class ExportReader extends BlobReader {
  read(offset, length) {
    if (length > MAX_ENTRY) throw new Error("tooLarge");
    return super.read(offset, length);
  }
}

async function readJson(entry) {
  if (!entry) throw new Error("missing");
  if (entry.size > MAX_ENTRY) throw new Error("tooLarge");
  return new Response(await entry.stream()).json();
}

function text(value) {
  if (typeof value !== "string") throw new Error("invalid");
  return value;
}

function time(value) {
  const ms = Date.parse(text(value));
  if (!(ms >= 0)) throw new Error("invalid");
  return ms;
}

function rankedIndex(index) {
  if (!Array.isArray(index)) throw new Error("invalid");
  const rows = new Map();
  for (const row of index) {
    const id = text(row.id);
    if (!id || id.includes("/")) throw new Error("invalid");
    if (!rows.has(id)) rows.set(id, { id, created: time(row.inserted_at), updated: time(row.updated_at) });
  }
  return [...rows.values()].sort((a, b) =>
    b.updated - a.updated || b.created - a.created || (a.id < b.id ? -1 : 1));
}

function messageId(id) {
  if (!Number.isSafeInteger(id) || id < 0) throw new Error("invalid");
  return id;
}

function branch({ messages, current_message_id }) {
  if (!Array.isArray(messages)) throw new Error("invalid");
  const byId = new Map();
  let latest;
  for (const m of messages) {
    const id = messageId(m.id);
    if (byId.has(id)) throw new Error("invalid");
    if (m.parent_id !== null) messageId(m.parent_id);
    if (m.role !== "USER" && m.role !== "ASSISTANT" || typeof m.status !== "string" ||
        !Array.isArray(m.fragments)) throw new Error("invalid");
    if (!latest || id > latest.id) latest = m;
    byId.set(id, m);
  }
  const path = [];
  let node = current_message_id == null ? latest : byId.get(messageId(current_message_id)) ?? latest;
  while (node && path.length < byId.size) {
    path.push(node);
    if (node.parent_id === null) return path.reverse();
    node = byId.get(node.parent_id);
  }
  throw new Error("invalid");
}

function title(value, maxBytes) {
  if (value === null) return null;
  const clean = text(value).replace(/[\p{Cc}\s]+/gu, " ").trim();
  const bytes = new Uint8Array(maxBytes);
  const { read } = new TextEncoder().encodeInto(clean, bytes);
  return clean.slice(0, read).trimEnd() || null;
}

function question(fragments) {
  const lines = [];
  for (const f of fragments) {
    switch (text(f.type)) {
      case "REQUEST":
        lines.push(text(f.content));
        break;
      case "FILE":
        for (const file of f.files) {
          const leaf = text(file.file_name).split(/[\\/]/u).pop().replace(/\p{Cc}/gu, "").trim() || "file";
          const size = file.file_size ?? 0;
          if (!Number.isSafeInteger(size) || size < 0) throw new Error("invalid");
          lines.push("📎 " + leaf + " (" + size + " B)");
        }
        break;
    }
  }
  return lines.join("\n");
}

function reply(message) {
  if (!message) return { kind: "missing" };
  if (message.fragments.some(f => f.type === "TEMPLATE_RESPONSE")) return { kind: "template" };
  if (message.status !== "FINISHED") return { kind: "unfinished" };
  const answer = [];
  const reasoning = [];
  for (const f of message.fragments) {
    switch (text(f.type)) {
      case "RESPONSE": answer.push(text(f.content)); break;
      case "THINK": reasoning.push(text(f.content)); break;
      case "TOOL_OPEN":
      case "TOOL_SEARCH":
      case "READ_LINK": {
        if (f.status === "WIP") break;
        for (const source of f.type === "TOOL_OPEN" ? [f] : f.results) {
          const label = text(source.title ?? "").trim();
          const url = text(source.url ?? "").trim();
          if (url || label) answer.push([label, url].filter(Boolean).join(" "));
        }
        break;
      }
    }
  }
  const content = answer.join("\n");
  return content.trim()
    ? { kind: "answer", text: content, reasoning: reasoning.join("\n") || undefined }
    : { kind: "empty" };
}

function convert(file, limits) {
  const path = branch(file);
  const exchanges = [];
  let end = 1;
  for (let i = 0; i < path.length; i++) {
    const user = path[i];
    if (user.role !== "USER") continue;
    const bot = path[i + 1]?.role === "ASSISTANT" ? path[++i] : undefined;
    if (bot?.status === "CONTENT_FILTER") continue;
    if (exchanges.length === limits.max_exchanges) throw new Error("tooLarge");
    const asked = Math.max(end, time(user.inserted_at));
    end = bot ? Math.max(asked, time(bot.inserted_at)) : asked;
    exchanges.push({
      asked_at_ms: asked, ended_at_ms: end, question: question(user.fragments), reply: reply(bot),
    });
  }
  if (!exchanges.length) throw new Error("empty");
  return { created_at_ms: exchanges[0].asked_at_ms, title: title(file.title, limits.max_title_bytes), exchanges };
}

// Acknowledge each save before reading more, including replacement rows for skips.
export async function* conversations({ file, workspace_id, limits }) {
  const { entries } = await unzipRaw(new ExportReader(file));
  const archive = new Map();
  for (const entry of entries) {
    if (archive.has(entry.name)) throw new Error("invalid");
    archive.set(entry.name, entry);
  }
  const manifest = await readJson(archive.get("manifest.json"));
  if (manifest?.export_format_version !== 3) throw new Error("version");
  const ranked = rankedIndex(await readJson(archive.get("chat_session_index.json")));
  if (!ranked.length) throw new Error("empty");
  const total = Math.min(ranked.length, limits.max_sessions);
  let skipped = 0;
  for (const { id } of ranked) {
    let body;
    try {
      const chat = await readJson(archive.get("chat_sessions/" + id + ".json"));
      if (chat.id !== id) throw new Error("invalid");
      body = new Blob([JSON.stringify({ workspace_id, ...convert(chat, limits) })], { type: "application/json" });
      if (body.size > limits.max_conversation_bytes) throw new Error("tooLarge");
    } catch {
      skipped++;
      continue;
    }
    const saved = yield { body, total: Math.min(total, ranked.length - skipped), skipped };
    if (saved === total) break;
  }
  return { total, skipped };
}
