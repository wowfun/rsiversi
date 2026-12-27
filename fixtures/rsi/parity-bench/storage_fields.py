"""Observed field paths in the deterministic, stopped conversation corpus."""

from contextlib import closing
from functools import cache
import io
import json
from pathlib import Path
import re
import sqlite3

from process_family import disk_path

CATALOG = "state/rsiversi/agent/sessions.sqlite3"
SEARCH_CACHE = "cache/rsiversi/history/v1/history.sqlite3"


def native_schema(schema, populated=False):
    allowed = {CATALOG}
    if populated:
        allowed.add(SEARCH_CACHE)
    tables = schema.get(CATALOG, {}).get("tables", {})
    return set(schema) == allowed and tables == {
        "sessions": 7, "session_index_pages": 3, "reference_edges": 3, "cas_objects": 3, "store_records": 2,
    } and not schema[CATALOG].get("shadow_tables")


# Positions in these Session index tuples are distinct fields. Vector lengths are data.
INDEX_TUPLES = {"facts", "controls", "page_bounds", "records", "domain_memberships"}


def paths(value, prefix=(), *, index=False):
    if isinstance(value, dict):
        for key, child in value.items():
            field = (*prefix, key)
            yield field
            yield from paths(child, field, index=index)
    elif isinstance(value, list):
        tuples = index and prefix and (prefix[-1] in INDEX_TUPLES or "domain_removals" in prefix)
        for child in value:
            if tuples and isinstance(child, list):
                for position, member in enumerate(child):
                    slot = (*prefix, position)
                    yield slot
                    yield from paths(member, slot, index=index)
            else:
                yield from paths(child, (*prefix, None), index=index)


@cache
def dictionary():
    from compression import zstd
    path = Path(__file__).resolve().parents[3] / "crates/rsi-agent/store-sqlite/src/session_log_dict.txt"
    return zstd.ZstdDict(path.read_bytes(), is_raw=True)


def log_records(source, zstd_dict, *, tail=False):
    from compression import zstd
    with zstd.open(source, zstd_dict=zstd_dict) as stream:
        # A native log segment holds at most one maximum fact plus its envelope.
        limit = 512 * 1024 if tail else 36 * 1024 * 1024 + 64 * 1024
        while line := stream.readline(limit + 1):
            if len(line) > limit or (tail and stream.tell() >= limit):
                raise ValueError("oversize session log record or tail")
            yield json.loads(line)


def decode_index(blob, zstd_dict):
    from compression import zstd
    size = int.from_bytes(blob[:4], "little")
    if not 0 < size <= 16 * 1024 * 1024:
        raise ValueError("invalid session index size")
    with zstd.open(io.BytesIO(blob[4:]), zstd_dict=zstd_dict) as stream:
        data = stream.read(size + 1)
    if len(data) != size:
        raise ValueError("incomplete session index")
    return json.loads(data)


def observe_records(fields, records):
    count = 0
    for record in records:
        fields.update(paths(record))
        count += 1
    return count


def catalog(db, nested, log_fields):
    count = 0
    for coordinates, header, meta, blob in db.execute(
            "SELECT coordinates_key,header_json,meta_json,log_blob FROM sessions"):
        for column, data in (("coordinates", coordinates), ("header", header), ("metadata", meta)):
            nested.update(paths(json.loads(data), (column,)))
        if blob:
            tail = int.from_bytes(blob[:4], "little")
            if len(blob) < 4 + tail:
                raise ValueError("incomplete session tail")
            if tail:
                records = log_records(io.BytesIO(blob[4:4 + tail]), dictionary(), tail=True)
                count += observe_records(log_fields, records)
            if len(blob) > 4 + tail:
                nested.update(paths(decode_index(blob[4 + tail:], dictionary()), ("index",), index=True))
    for (blob,) in db.execute("SELECT page_blob FROM session_index_pages"):
        # Four range bounds precede the compressed immutable page.
        nested.update(("page", field) for field in range(4))
        nested.update(paths(decode_index(blob[32:], dictionary()), ("page",), index=True))
    for kind, data in db.execute("SELECT substr(record_key,1,3),payload FROM store_records"):
        nested.update(paths(json.loads(data), ("records", kind)))
    return count


def field_costs(runs, columns):
    """Use the physical schema found in the same home as the measured application fields."""
    fields = {}
    for product, run in runs.items():
        snapshots = run["snapshots"]
        storage = snapshots["stopped"].get("fields", {})
        browser = snapshots.get("running", {}).get("browser_fields", {})
        row = {"columns": columns[product], "nested": storage.get("nested", "unknown"),
               "log": storage.get("log", "unknown"), "browser": browser.get("fields", "unknown")}
        complete = all(type(n) is int and n >= 0 for n in row.values())
        row["total"] = sum(row.values()) if complete else "unknown"
        fields[product] = row
    differences = {}
    for family, native in fields["native"].items():
        reference = fields["reference"][family]
        known = all(type(n) is int and n >= 0 for n in (native, reference))
        differences[family] = {"extra": native - reference if known else "unknown",
                               "within_reference": known and native <= reference}
    return fields, differences


def stopped_fields(product, home, roots, reference_market=None):
    native = product == "native"
    state = home / "state/rsiversi" if native else home
    domains = disk_path(state / "base" if native else home / "storages")
    sessions = disk_path(state / "agent/sessions" if native else home / "sessions")
    schema, nested, log_fields = {}, set(), set()
    unsupported = set()
    count = 0
    for root in roots:
        directory = disk_path(root)
        for entry in directory.rglob("*"):
            if not entry.is_file():
                continue
            if entry.suffix.lower() not in {".sqlite", ".sqlite3", ".db"}:
                if not native or entry.stat().st_size < 16:
                    continue
                with entry.open("rb") as data:
                    if data.read(16) != b"SQLite format 3\0":
                        continue
            path = root / entry.relative_to(directory)
            relative = path.relative_to(home).as_posix()
            search = relative == SEARCH_CACHE if native else re.fullmatch(r"cache/session-search/[a-f0-9]{64}\.sqlite", relative)
            with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
                tables, shadows = {}, {}
                for namespace, name, kind, columns, *_ in db.execute("PRAGMA table_list"):
                    if namespace != "main" or name.startswith("sqlite_"):
                        continue
                    if kind in ("table", "virtual"):
                        tables[name] = columns
                    elif kind == "shadow":
                        shadows[name] = columns
                root_pages, = db.execute("SELECT count(*) FROM sqlite_schema WHERE rootpage > 0").fetchone()
                if native and path == state / "agent/sessions.sqlite3":
                    count += catalog(db, nested, log_fields)
                elif tables and not search:
                    unsupported.add("database")
            schema[relative] = {"tables": tables, "shadow_tables": sorted(shadows), "root_pages": root_pages,
                                "search_shadow_columns": sum(shadows.values()) if search else 0}
    documents = 0
    settings = disk_path(home / "config/rsiversi/settings.json")
    if native and settings.is_file():
        config = json.loads(settings.read_bytes())
        agent = config.get("rsi.agent", {})
        if agent.get("default_model") == {"deployment": "fixture", "model": "fixture-model"}:
            del agent["default_model"]
            if not agent:
                del config["rsi.agent"]
        nested.update(paths(config, ("settings",)))
    if reference_market is not None:
        nested.update(paths(reference_market, ("market",)))
    resolution = disk_path(home / "data/rsiversi/packages/resolution.json")
    if native and resolution.is_file():
        nested.update(paths(json.loads(resolution.read_bytes()), ("resolution",)))
    for path in domains.rglob("*.json"):
        # Group per-record files by table, irrespective of the record identifier.
        rel = path.relative_to(domains)
        family = rel.parent if len(rel.parts) > 1 else rel
        nested.update(paths(json.loads(path.read_bytes()), ("domain", family)))
        documents += 1
    for path in sessions.rglob("*"):
        if not path.is_file() or path.suffix == ".lock":
            continue
        if path.name.endswith((".log.zst", ".jsonl.zstd", ".jsonl.zst")):
            records = log_records(path, dictionary() if native else None)
        elif path.suffix == ".jsonl":
            records = map(json.loads, path.read_bytes().splitlines())
        else:
            unsupported.add("session_file")
            continue
        count += observe_records(log_fields, records)
    return schema, {"nested": len(nested) if documents and "database" not in unsupported else "unknown",
                    "log": len(log_fields) if count and not unsupported else "unknown",
                    "records": count, "documents": documents, "unsupported": sorted(unsupported)}
