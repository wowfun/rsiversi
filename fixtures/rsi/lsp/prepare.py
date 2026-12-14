"""Isolated, fixed-version rust-analyzer project and explicit Host leaves."""
import argparse
import json
import os
from pathlib import Path
import subprocess


COMMIT = '2d8144b7' if os.name == 'nt' else '2d8144b'
VERSION = f'rust-analyzer 1.97.0 ({COMMIT} 2026-07-07)'
SOURCE = '''pub trait Greet { fn greet(&self); }
pub struct Bird;
impl Greet for Bird { fn greet(&self) {} }
fn main() { let _emoji = "😀"; let _bird = Bird; }
''' + ''.join(f'fn usage_{i}() {{ let _ = Bird; }}\n' for i in range(32))


def prepare(workspace, host, analyzer):
    workspace = Path(workspace).resolve()
    analyzer = Path(analyzer).absolute()
    version = subprocess.check_output([str(analyzer), '--version'], text=True).strip()
    if version != VERSION:
        raise ValueError(f'Expected {VERSION}, got {version}')

    (workspace / 'src').mkdir(exist_ok=True)
    (workspace / 'src/main.rs').write_bytes(SOURCE.encode())
    (workspace / 'Cargo.toml').write_text(
        '[package]\nname="language-fixture"\nversion="0.0.0"\nedition="2021"\n[workspace]\n'
    )
    (workspace / 'Cargo.lock').write_text(
        'version=4\n[[package]]\nname="language-fixture"\nversion="0.0.0"\n'
    )
    home = workspace / '.fixture-home'
    (home / 'cargo').mkdir(parents=True, exist_ok=True)
    environment = {'HOME': str(home), 'CARGO_HOME': str(home / 'cargo')}
    if os.name == 'nt':
        root = os.environ['SystemRoot']
        environment.update(SystemRoot=root, USERPROFILE=str(home))
        search = str(Path(root) / 'System32')
    else:
        search = '/usr/bin:/bin'
    environment['PATH'] = os.pathsep.join([str(analyzer.parent), search])
    options = {
        'cargo': {'buildScripts': {'enable': False}, 'sysroot': None},
        'procMacro': {'enable': False},
        'checkOnSave': False,
    }
    config = json.dumps({
        'program': str(analyzer), 'arguments': [], 'environment': environment,
        'languages': {'.rs': 'rust'}, 'initialization_options': options,
        'configuration': {'rust-analyzer': options},
    }, ensure_ascii=False)
    host = Path(host)
    text = host.read_text(encoding='utf-8').replace('steps = []', '').replace('steps=[]', '')
    text += (
        '\n[[steps]]\nkind="plugin"\nid="language"\nplugin="rsi.lsp"\n'
        f'config_json={json.dumps(config, ensure_ascii=False)}\n'
        '[[steps]]\nkind="plugin"\nid="language-ui"\nplugin="rsi.lsp.ui"\n'
    )
    host.write_text(text, encoding='utf-8')
    (workspace / 'language-config.json').write_text(config, encoding='utf-8')
    return {
        'line': 4, 'column': SOURCE.splitlines()[3].index('Bird') + 1,
        'definition': 'src/main.rs:2:12', 'version': version,
    }


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('workspace')
    parser.add_argument('host')
    parser.add_argument('analyzer')
    args = parser.parse_args()
    print(json.dumps(prepare(args.workspace, args.host, args.analyzer)))
