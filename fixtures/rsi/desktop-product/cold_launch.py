"""Cold Desktop workflow evidence shared by the native drivers."""
from contextlib import contextmanager
import json
from pathlib import Path
import subprocess

from document_api import protocol


@contextmanager
def workflow_floor(view):
    host = Path(__file__).resolve().parents[1] / 'parity-bench/workflow-floor-host.mjs'
    with subprocess.Popen(['node', str(host), view['locale'], view['theme']],
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as child:
        ticket = child.stdout.readline().strip()
        assert ticket, 'Blank workflow child exited before launch handoff'
        yield ticket, lambda: print('release', file=child.stdin, flush=True)


def managed_desktop(binary, companion, homes, env, root):
    """Use one admitted export for the actual WebView2 window and the frontend-only driver."""
    package = root / 'desktop-package'
    assembler = Path(__file__).resolve().parents[3] / 'apps/devtools/packages.mjs'
    subprocess.run(['node', str(assembler), 'assemble', 'desktop', str(package), str(binary)],
                   env=env, check=True, timeout=60)
    subprocess.run([str(companion), *homes, 'plugin', 'install', '--local', str(package)],
                   env=env, check=True, timeout=60, stdout=subprocess.DEVNULL)
    store = Path(homes[homes.index('--data-home') + 1]) / 'packages'
    selected = json.loads((store / 'resolution.json').read_text(encoding='utf-8'))['packages']['desktop']
    digest = selected['digest']
    executable = store / 'objects' / digest / 'content' / binary.name
    return executable, ['--package', 'desktop', '--export', 'desktop', '--package-digest', digest]


def handoff_frontend(pipe, ticket, protocol):
    # DesktopLaunch takes a bare Origin and one fragment. Keep the lifetime pipe open after the frame.
    frame = json.dumps({'url': ticket.replace('/#', '#'), 'desktop_bridge': protocol}).encode()
    pipe.write(len(frame).to_bytes(4, 'big') + frame)
    pipe.flush()


def stop_host(companion, homes, env, daemon):
    subprocess.run([str(companion), *homes, 'host', 'stop'], env=env, check=True, timeout=45)
    assert daemon.wait(timeout=10) == 0, 'resident Host shutdown failed'
    status = subprocess.check_output([str(companion), *homes, 'host', 'status'], env=env, text=True)
    assert status.strip() == 'stopped', 'cold launch requires a stopped Host'


def durable_turn(async_script, epoch, session, prompt):
    """Inspect only the submitted turn in the current window's authorized history."""
    history = async_script("""
        const [api, epoch, id, done] = arguments;
        fetch('/api/v2/'+api.name+'/'+api.version+'/session/history/11/read', {
            method:'POST', body:JSON.stringify({target:id,input:{before:null,limit:128}}),
            headers:{'content-type':'application/json','x-rsi-csrf':'1','x-rsi-wire-version':'2','x-rsi-host-epoch':epoch}
        }).then(r => r.json()).then(result => done(result.target === id ? result.body : null), () => done(null));
    """, [protocol('rsi/session-api'), epoch, session])
    assert history, 'missing session history'
    turn = None
    for entry in history['facts']:
        fact = entry.get('body', entry)
        if (fact['type'] == 'input_message_claimed' and fact['source']['type'] == 'human'
                and any(part['type'] == 'text' and part['text'] == prompt for part in fact['content'])):
            turn = fact['turn_id']
        if turn and fact['type'] == 'turn_terminal' and fact['turn_id'] == turn:
            assert fact['outcome']['status'] == 'completed'
            if entry['seq'] <= history['durable_seq']:
                return entry['seq']
    return None
