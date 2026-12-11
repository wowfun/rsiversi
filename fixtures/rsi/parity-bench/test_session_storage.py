import sqlite3
import tempfile
import unittest
from contextlib import closing
from pathlib import Path

from unittest.mock import patch

from process_family import measured_disks
from session_storage import column_count, shared_blank_delta, snapshot, storage_report


class StorageSchemaTest(unittest.TestCase):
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
        self.assertFalse(result["checks"]["native_columns"])
        self.assertFalse(result["checks"]["shared_blank"])
        self.assertFalse(result["checks"]["crash_reopen"])
        self.assertFalse(result["passed"])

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
