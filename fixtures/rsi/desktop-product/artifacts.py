"""Identify the resident core and the bundle launched by one native fixture run."""
from functools import cache
import hashlib
import json
import os


def native_artifacts(binary, assets, foreign_bundle=None):
    @cache
    def measure(path):
        with path.open('rb') as source:
            size = os.fstat(source.fileno()).st_size
            digest = hashlib.file_digest(source, 'sha256').hexdigest()
        return {'path': str(path), 'bytes': size, 'sha256': digest}

    desktop = binary.resolve()
    exe_suffix = '.exe' if desktop.suffix.lower() == '.exe' else ''
    core_name = f'rsi{exe_suffix}'
    desktop_name = f'rsi-desktop{exe_suffix}'

    def verify_binaries(directory, receipt):
        for name in (core_name, desktop_name):
            path = (directory / name).resolve()
            if measure(path)['sha256'] != receipt['artifacts'][name]:
                raise ValueError(f'Executable differs from its receipt: {path}')

    directory = desktop.parent
    core = (directory / core_name).resolve()
    receipt_path = directory / 'receipt.json'
    receipt = json.loads(receipt_path.read_text()) if receipt_path.is_file() else None
    if receipt is not None:
        if measure((directory / 'build-family.json').resolve())['sha256'] != receipt['family_sha256']:
            raise ValueError('Resident build family differs from its receipt')
        verify_binaries(directory, receipt)
    if foreign_bundle:
        foreign = foreign_bundle.resolve()
        foreign_receipt = json.loads((foreign / 'receipt.json').read_text())
        if receipt is None or receipt['family_sha256'] == foreign_receipt['family_sha256']:
            raise ValueError('Foreign scenario requires two independent build families')
        verify_binaries(foreign, foreign_receipt)
        desktop = (foreign / desktop_name).resolve()
        assets = foreign / 'assets'
    rsi_build = assets / 'rsi-build.json'
    metadata = rsi_build if rsi_build.is_file() else (assets / 'document/index.html')
    return {'core': measure(core), 'desktop': measure(desktop), 'web': measure(metadata.resolve())}
