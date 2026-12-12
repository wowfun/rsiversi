import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from artifacts import native_artifacts


def bundle(root):
    def put(name, content):
        (root / name).write_bytes(content)
        return hashlib.sha256(content).hexdigest()

    (root / 'assets').mkdir(parents=True)
    put('assets/rsi-build.json', root.name.encode())
    receipt = {
        'family_sha256': put('build-family.json', root.name.encode()),
        'artifacts': {name: put(name, (root.name + name).encode() * 70_000)
                      for name in ('rsi', 'rsi-desktop')},
    }
    (root / 'receipt.json').write_text(json.dumps(receipt))
    return receipt


class ArtifactTest(unittest.TestCase):
    def test_report_reuses_verified_executables_in_both_bundle_modes(self):
        with tempfile.TemporaryDirectory() as temp:
            resident, foreign = (Path(temp) / name for name in ('resident', 'foreign'))
            primary, secondary = bundle(resident), bundle(foreign)
            for selected in (None, foreign):
                with self.subTest(selected=selected), patch('hashlib.file_digest', wraps=hashlib.file_digest) as digest:
                    report = native_artifacts(resident / 'rsi-desktop', resident / 'assets', selected)
                    measured = [Path(call.args[0].name) for call in digest.call_args_list]
                    self.assertCountEqual(measured, [
                        resident / 'build-family.json', resident / 'rsi', resident / 'rsi-desktop',
                        (selected or resident) / 'assets/rsi-build.json',
                        *([foreign / 'rsi', foreign / 'rsi-desktop'] if selected else []),
                    ])
                    self.assertEqual(report['core']['sha256'], primary['artifacts']['rsi'])
                    self.assertEqual(report['desktop']['sha256'], (secondary if selected else primary)['artifacts']['rsi-desktop'])
                    self.assertEqual(report['desktop']['bytes'], ((selected or resident) / 'rsi-desktop').stat().st_size)
            # The foreign core is checked even though the scenario runs the resident core.
            (foreign / 'rsi').write_bytes(b'changed')
            with self.assertRaisesRegex(ValueError, 'Executable differs'):
                native_artifacts(resident / 'rsi-desktop', resident / 'assets', foreign)

    def test_unpublished_bundle_reports_the_actual_binary_and_document(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / 'rsi').write_bytes(b'core')
            (root / 'custom-desktop').write_bytes(b'desktop')
            (root / 'document').mkdir()
            (root / 'document/index.html').write_bytes(b'document')
            report = native_artifacts(root / 'custom-desktop', root)
            self.assertEqual({key: item['bytes'] for key, item in report.items()}, {'core': 4, 'desktop': 7, 'web': 8})

    def test_receipt_bundle_falls_back_to_document_index_without_rsi_build_json(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / 'assets/document').mkdir(parents=True)
            (root / 'assets/document/index.html').write_bytes(b'<html></html>')
            family = hashlib.sha256(b'family').hexdigest()
            (root / 'build-family.json').write_bytes(b'family')
            (root / 'rsi').write_bytes(b'core-bin')
            (root / 'rsi-desktop').write_bytes(b'desk-bin')
            receipt = {
                'family_sha256': family,
                'artifacts': {
                    'rsi': hashlib.sha256(b'core-bin').hexdigest(),
                    'rsi-desktop': hashlib.sha256(b'desk-bin').hexdigest(),
                },
            }
            (root / 'receipt.json').write_text(json.dumps(receipt))
            report = native_artifacts(root / 'rsi-desktop', root / 'assets')
            self.assertEqual(report['web']['bytes'], 13)
            self.assertEqual(Path(report['web']['path']), (root / 'assets/document/index.html').resolve())
