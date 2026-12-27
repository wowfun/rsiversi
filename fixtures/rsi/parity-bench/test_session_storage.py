import io
import json
import sqlite3
import sys
import tempfile
import unittest
from contextlib import closing
from pathlib import Path

from unittest.mock import patch

from process_family import allocation, measured_disks, temporary_home
from storage_fields import CATALOG, SEARCH_CACHE, dictionary, log_records, native_schema, paths
from session_storage import RECOVERY_PHASES, column_count, shared_blank_delta, snapshot, storage_report


class StorageSchemaTest(unittest.TestCase):
    def test_deep_reference_session_counts_and_is_removed(self):
        with temporary_home("rsi-test-") as home:
            self.assertFalse(str(home).startswith("\\\\?\\"))
            disk = Path("\\\\?\\" + str(home)) if sys.platform == "win32" else home
            log = disk / "sessions" / ("w" * 144) / ("s" * 115) / "events.jsonl"
            log.parent.mkdir(parents=True)
            log.write_bytes(b'{"prompt":"sample"}\n')
            result = snapshot("reference", home, True)
            self.assertEqual(result["home"]["files"], 1)
            self.assertEqual(result["sessions"]["logical"], log.stat().st_size)
            self.assertEqual(result["fields"]["records"], 1)
            self.assertEqual(result["fields"]["log"], 1)
        self.assertFalse(disk.exists())

    @unittest.skipUnless(sys.platform == "win32", "Windows file sharing")
    def test_live_allocation_does_not_require_content_access(self):
        import _winapi

        with temporary_home("rsi-test-") as home:
            path = home / "live"
            path.write_bytes(b"x" * 8192)
            expected = allocation(home)
            self.assertGreater(expected["allocated"], 0)
            held = _winapi.CreateFile(str(path), _winapi.GENERIC_READ, 0, 0, _winapi.OPEN_EXISTING, 0, 0)
            try:
                with self.assertRaises(PermissionError):
                    path.open("rb").close()
                self.assertEqual(allocation(home), expected)
            finally:
                _winapi.CloseHandle(held)

    def test_detailed_recovery_inventory_counts_each_file_once_and_omits_supplied_data(self):
        with temporary_home("rsi-test-") as home:
            data = home / "state"
            data.mkdir()
            original = data / "store"
            original.write_bytes(b"123")
            (data / "alias").hardlink_to(original)
            supplied = home / "input"
            supplied.write_bytes(b"seed")
            report = allocation(home, supplied, detailed=True)
            entry, = report["entries"]
            self.assertIn(entry["path"], {"state/store", "state/alias"})
            self.assertEqual(entry["logical"], 3)
            self.assertEqual(entry["allocated"], report["allocated"])
            self.assertEqual(report["logical"], 3)
            self.assertEqual(report["files"], 1)

    def test_catalog_shape_and_cache_are_independent_of_total_columns(self):
        tables = {"sessions": 7, "session_index_pages": 3, "reference_edges": 3, "cas_objects": 3, "store_records": 2}
        schema = {CATALOG: {"tables": tables}}
        self.assertTrue(native_schema(schema))
        for change in ({"sessions": 8}, {"extra": 1}, {"sessions": 6, "extra": 1}):
            with patch.dict(tables, change):
                self.assertFalse(native_schema(schema))
        for path in ("state/rsiversi/other.sqlite3", "config/rsiversi/test.db", "data/rsiversi/extra"):
            self.assertFalse(native_schema({**schema, path: {"tables": {}}}))
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory).resolve()
            for side, path in (("native", SEARCH_CACHE), ("reference", "cache/session-search/" + "d" * 64 + ".sqlite")):
                location = home / path
                location.parent.mkdir(parents=True, exist_ok=True)
                with closing(sqlite3.connect(location)) as db:
                    db.execute("CREATE VIRTUAL TABLE entries USING fts5(body, title)")
                observed = snapshot(side, home, True)["schema"][path]
                self.assertGreater(observed["search_shadow_columns"], 0)
                self.assertGreater(column_count({"schema": {path: observed}}), 4)
            populated = {**schema, SEARCH_CACHE: observed}
            self.assertTrue(native_schema(populated, populated=True))
            self.assertFalse(native_schema(populated))

    def test_mixed_volumes_and_memory_filesystems_fail_disk_comparison(self):
        disk = {"type": "NTFS", "local_disk": True}
        for volume, expected in ((disk, True), ({"type": "ext4", "local_disk": True}, False),
                                 ({"type": "NTFS", "local_disk": False}, False)):
            with patch("process_family.filesystem_at", side_effect=[disk, disk, disk, volume]):
                report = measured_disks(Path.cwd(), Path.cwd(), Path.cwd())
            self.assertEqual(report["disk_backed"], expected)
            self.assertEqual(report["filesystems"]["temporary"], volume)

    def test_absolute_budgets_cannot_hide_reference_or_reopen_failures(self):
        native = {"managed_allocated": 100, "managed": {"state": {"allocated": 100}},
                  "schema": {"one.sqlite": {"tables": {"sessions": 2}}}}
        reference = {"home": {"allocated": 110}, "schema": {}}
        runs = {product: {"snapshots": dict.fromkeys(("workspace_ready", "private_draft", "stopped"), row)}
                for product, row in (("native", native), ("reference", reference))}
        blanks = {product: {"previous_session": "old", "shared_blank_session": "new",
                            "snapshots": {"prepared": row, "shared_blank": row}}
                  for product, row in (("native", native), ("reference", reference))}
        blanks["native"]["snapshots"]["shared_blank"] = {**native, "managed_allocated": 101}
        result = storage_report(runs, blanks, {"disk_backed": True})
        self.assertFalse(result["field_costs"]["columns"]["within_reference"])
        self.assertEqual(result["field_costs"]["columns"]["extra"], 2)
        self.assertFalse(result["checks"]["total_fields"])
        self.assertFalse(result["checks"]["shared_blank"])
        self.assertFalse(result["checks"]["crash_reopen"])
        self.assertFalse(result["passed"])

    def test_field_gates_require_complete_pairs_independent_of_the_design_budget(self):
        native = {"managed_allocated": 100, "managed": {"state": {"allocated": 100}},
                  "schema": {CATALOG: {"tables": {"sessions": 7, "session_index_pages": 3, "reference_edges": 3,
                                                 "cas_objects": 3, "store_records": 2}}}}
        reference = {"home": {"allocated": 110}, "schema": {"two.db": {"tables": {"session": 18}}}}
        runs, blanks = {}, {}
        for product, row in (("native", native), ("reference", reference)):
            runs[product] = {"turns": 45, "snapshots": dict.fromkeys(("workspace_ready", "private_draft", "stopped"), row)}
            blanks[product] = {"previous_session": "a", "shared_blank_session": "b",
                               "reopened": ["b", "a"], "snapshots": {"prepared": row, "shared_blank": row}}
        recovery = {"created": ["a", "b"], "reopened": ["b", "a"], "model_requests": 0,
                    "remaining_workspaces": 0, "remaining_sessions": 0, "login": [200, 401, 401],
                    "files": dict.fromkeys(RECOVERY_PHASES, {"entries": [{"path": "config/rsi.toml"}]})}
        blanks["native"]["recovery"] = recovery

        def report(**options):
            return storage_report(runs, blanks, {"disk_backed": True}, **options)
        self.assertFalse(report()["passed"])
        for run in runs.values():
            run["snapshots"]["stopped"]["fields"] = {"nested": 5, "log": 15}
            run["snapshots"]["running"] = {"browser_fields": {"fields": 0}}
        self.assertTrue(report()["passed"])
        self.assertEqual(report()["observed_fields"]["reference"]["total"], 38)
        self.assertFalse(report(extended=True)["passed"])
        for run in runs.values():
            run["extensions"] = {"sidebar_delta": 48}
        self.assertFalse(report(extended=True)["passed"])
        runs["native"]["extensions"]["remembered_denial"] = True
        self.assertFalse(report(extended=True)["passed"])
        for run in runs.values():
            run["extensions"]["schedule"] = {"target":"new", "message":"run", "deliveries":1,
                                             "history_reopened": True, "provider_requests":1}
        self.assertFalse(report(extended=True)["passed"])
        for product, run in runs.items():
            run["extensions"]["market"] = {"sources": 2, "listings": 2, "reopened": True, "signed": product == "native"}
        self.assertTrue(report(extended=True)["passed"])
        for run in runs.values():
            run["extensions"].update(team=True, dock=True, search=True, diff=True)
        self.assertFalse(report(populated=True)["passed"])
        index = {"tables": {"entries": 4}, "search_shadow_columns": 12}
        with patch.dict(native["schema"], {SEARCH_CACHE: index}), patch.dict(reference["schema"], {"search": index}):
            self.assertTrue(report(populated=True)["passed"])
            self.assertEqual(report(populated=True)["observed_fields"]["native"]["columns"], 34)
            with patch.dict(runs["reference"]["extensions"], {"dock": False}):
                self.assertFalse(report(populated=True)["passed"])
            with patch.dict(index, {"search_shadow_columns": 0}):
                self.assertFalse(report(populated=True)["passed"])
        with patch.dict(runs["native"]["extensions"]["market"], {"signed": False}):
            self.assertFalse(report(extended=True)["passed"])
        with patch.dict(runs["reference"]["extensions"]["schedule"], {"deliveries": 2}):
            self.assertFalse(report(extended=True)["passed"])
        with patch.dict(runs["reference"], {"turns": 44}):
            self.assertFalse(report(extended=True)["passed"])
        with patch.dict(reference["schema"], clear=True), patch.dict(reference["fields"], {"log": 33}):
            self.assertTrue(report()["passed"])
            self.assertEqual(report()["field_costs"]["columns"]["extra"], 18)
            self.assertEqual(report()["field_costs"]["log"]["extra"], -18)
        with patch.dict(native["schema"][CATALOG]["tables"], {"extra": 1}):
            self.assertTrue(report()["design_budget"]["within_columns"])
            self.assertFalse(report()["checks"]["native_schema"])
        with patch.dict(native["fields"], {"nested": True}):
            self.assertEqual(report()["observed_fields"]["native"]["total"], "unknown")
            self.assertFalse(report()["passed"])
        for key, bad in (("created", ["a", "a"]), ("reopened", ["a"]), ("remaining_workspaces", 1),
                         ("remaining_sessions", 1), ("model_requests", 1), ("login", [200, 401, 200]),
                         ("files", {name: v for name, v in recovery["files"].items() if name != "blank_1"})):
            with patch.dict(recovery, {key: bad}):
                self.assertFalse(report()["passed"], key)
        for key in ("log", "nested"):
            native["fields"][key] += 1
            self.assertFalse(report()["field_costs"][key]["within_reference"])
            self.assertFalse(report()["checks"]["total_fields"])
            native["fields"][key] -= 1
        runs["native"]["snapshots"]["running"]["browser_fields"]["fields"] = 1
        self.assertFalse(report()["field_costs"]["browser"]["within_reference"])
        self.assertFalse(report()["checks"]["total_fields"])

    def test_only_user_settings_extend_the_catalog_census(self):
        with temporary_home("rsi-test-") as home:
            state = home / "state/rsiversi/base"
            state.mkdir(parents=True)
            (state / "store.json").write_text('{"a":true}')
            settings = home / "config/rsiversi/settings.json"
            settings.parent.mkdir(parents=True)
            data = {"rsi.agent": {"default_model": {"deployment": "fixture", "model": "fixture-model"}}}
            settings.write_text(json.dumps(data))
            self.assertEqual(snapshot("native", home, True)["fields"]["nested"], 1)
            data["rsi.client"] = {"desktop_tray": True}
            settings.write_text(json.dumps(data))
            self.assertEqual(snapshot("native", home, True)["fields"]["nested"], 3)
            resolution = home / "data/rsiversi/packages/resolution.json"
            resolution.parent.mkdir(parents=True)
            resolution.write_text(json.dumps({"trust":{"first":{"sequence":1,"digest":"test"}}}))
            self.assertEqual(snapshot("native", home, True)["fields"]["nested"], 7)
            (home / "storages").mkdir()
            (home / "storages/state.json").write_text('{"a":true}')
            market = {"config":{"indexes":["first","second"]}, "profile":{"bundles":["one"]}}
            self.assertEqual(snapshot("reference", home, True, market)["fields"]["nested"], 5)

    def test_vectors_repeat_fields_but_packed_positions_are_distinct(self):
        data = {"a.b": "flat", "a": {"b": 1}, "items": [{"x": 1}, {"x": 2}],
                "controls": [[1, 2], [3, 4]], "facts": [[1, 2, 3]]}
        self.assertEqual(len(set(paths(data))), 7)
        self.assertEqual(len(set(paths(data, index=True))), 12)

    @unittest.skipUnless(sys.version_info >= (3, 14), "compressed storage census uses Python 3.14")
    def test_dictionary_and_plain_frames_index_tail_and_domain_records(self):
        from compression import zstd
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory).resolve()
            state = home / "state/rsiversi"
            logs = state / "agent/sessions"
            logs.mkdir(parents=True)
            (state / "base").mkdir()
            (state / "base/store.json").write_text('{"units":{"profile":{}}}')
            line = b'{"k":"f","d":{"text":"private"}}\n'
            frame = zstd.compress(line * 200, zstd_dict=dictionary())
            (logs / "one.log.zst").write_bytes(zstd.compress(b'{"header":1}\n') + frame)
            # One UTF-8 character straddles a complete block and the short suffix.
            record = '{"k":"c","d":{"flag":"中"}}\n'.encode()
            split = 192 * 1024
            record = record.rjust(split + len(record) - record.index("中".encode()) - 1)
            tail = zstd.compress(record[:split], zstd_dict=dictionary()) + zstd.compress(record[split:])
            full = zstd.compress(b' ' * (512 * 1024 - 3) + b'{}\n')
            with self.assertRaisesRegex(ValueError, "oversize"):
                list(log_records(io.BytesIO(full), dictionary(), tail=True))
            with self.assertRaises(EOFError):
                list(log_records(io.BytesIO(tail[:-1]), dictionary(), tail=True))
            raw = b'{"controls":[[1,2]]}'
            index = len(raw).to_bytes(4, "little") + zstd.compress(raw)
            blob = len(tail).to_bytes(4, "little") + tail + index
            with closing(sqlite3.connect(state / "agent/sessions.sqlite3")) as db:
                db.executescript("""
                    CREATE TABLE sessions(coordinates_key,header_json,meta_json,log_blob);
                    CREATE TABLE session_index_pages(page_blob);
                    CREATE TABLE store_records(record_key,payload);
                """)
                db.execute("INSERT INTO sessions VALUES(?,?,?,?)", ('{"l":"L"}','{"name":1}','{}',blob))
                db.execute("INSERT INTO session_index_pages VALUES(?)", (bytes(32) + index,))
                db.execute("INSERT INTO store_records VALUES(?,?)", ("ot:1", '{"count":1}'))
                db.commit()
            counts = snapshot("native", home, True)["fields"]
            self.assertEqual(counts, {"log": 5, "nested": 15, "records": 202,
                                      "documents": 1, "unsupported": []})
            self.assertNotIn("private", json.dumps(counts))

            reference = home / "reference"
            (reference / "sessions").mkdir(parents=True)
            (reference / "sessions/one.jsonl.zstd").write_bytes(zstd.compress(line) * 2)
            (reference / "storages").mkdir()
            (reference / "storages/unit.json").write_text('{"state":[{"n":1},{"n":2}]}')
            self.assertEqual(snapshot("reference", reference, True)["fields"],
                             {"log": 3, "nested": 2, "records": 2, "documents": 1, "unsupported": []})
            (reference / "sessions/unknown.bin").write_bytes(b"unsupported")
            self.assertEqual(snapshot("reference", reference, True)["fields"]["log"], "unknown")

    def test_delta_uses_a_new_identity_in_a_prepared_workspace(self):
        run = {"previous_session": "a", "shared_blank_session": "b", "snapshots": {
            "prepared": {"managed_allocated": 1000, "home": {"allocated": 4000}},
            "shared_blank": {"managed_allocated": 1050, "home": {"allocated": 4000}}}}
        self.assertEqual(shared_blank_delta(run, "native"), 50)
        self.assertEqual(shared_blank_delta(run, "reference"), 0)
        run["shared_blank_session"] = "a"
        with self.assertRaises(ValueError):
            shared_blank_delta(run, "reference")

    def test_managed_databases_count_virtual_hidden_columns_and_separate_shadow_tables(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory).resolve()
            state = home / "state/rsiversi"
            state.mkdir(parents=True)
            with closing(sqlite3.connect(state / "history.sqlite3")) as db:
                db.execute("CREATE VIRTUAL TABLE entries USING fts5(body, title)")
            with closing(sqlite3.connect(home / "sessions.sqlite")) as db:
                db.execute("CREATE TABLE sessions (id PRIMARY KEY, title)")
            native = snapshot("native", home, True)
            reference = snapshot("reference", home, True)
            self.assertEqual(column_count(native), 4)
            self.assertEqual(column_count(reference), 6)
            observed = native["schema"]["state/rsiversi/history.sqlite3"]
            self.assertEqual(observed["tables"], {"entries": 4})
            self.assertIn("entries_data", observed["shadow_tables"])
            self.assertGreater(observed["root_pages"], 0)
            self.assertNotIn("schema", snapshot("native", home, False))
