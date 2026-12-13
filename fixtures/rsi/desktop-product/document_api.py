"""Authenticated document checks shared with the Playwright fixtures."""
import json
from pathlib import Path


ROOT = Path(__file__).resolve().parents[3]


def protocol(path):
    return json.loads((ROOT / 'crates' / path / 'wire-contract.json').read_text())


def check_document(async_script, module, **params):
    function = (ROOT / 'fixtures/rsi' / module).read_text().removeprefix('export ')
    result = async_script('const check = ' + function + """;
        const [spec, done] = arguments;
        check(spec).then(done, error => done({failure: String(error)}));
    """, [params])
    assert 'failure' not in result, result
    return result


def caller_device(async_script, host_epoch):
    return async_script("""
        const [epoch, api, done] = arguments;
        fetch('/api/v2/' + api.name + '/' + api.version + '/connection/caller/1/read', {
            method:'POST', body:'{}',
            headers:{'content-type':'application/json','x-rsi-csrf':'1','x-rsi-wire-version':'2','x-rsi-host-epoch':epoch}
        }).then(r => r.json()).then(caller => done(caller.device_id), () => done(null));
    """, [host_epoch, protocol('rsi-api/protocol')])
