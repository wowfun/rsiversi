"""Cold Desktop workflow evidence shared by the native drivers."""
import subprocess

from document_api import protocol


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
