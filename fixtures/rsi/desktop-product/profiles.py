"""WebKitGTK Device and Local grant checks on one isolated Host Profile."""
import json
import subprocess


def caller_device(async_script, host_epoch):
    return async_script("""
        const [epoch, done] = arguments;
        fetch('/api/v2/rsi-api-protocol/6/connection/caller/1/read', {
            method:'POST', body:'{}',
            headers:{'content-type':'application/json','x-rsi-csrf':'1','x-rsi-wire-version':'2','x-rsi-host-epoch':epoch}
        }).then(r => r.json()).then(caller => done(caller.device_id), () => done(null));
    """, [host_epoch])


LEAF = 'rsi-inspector-api'
BOX = f'#rsi-plugins-profile input[data-leaf="{LEAF}"]'


def inspect(script, click, until, *, enabled, editable=False):
    click('[data-action=open-plugins]')
    click('[data-plugin-tab=profile]')
    until(lambda: script("return !!document.querySelector(arguments[0])", [BOX]))
    if not editable:
        assert script("return /read-only|只读/.test(document.querySelector('#rsi-plugins-profile footer').textContent)")
    assert script("return document.querySelector('#rsi-plugins-profile select').value") == 'editable'
    assert script("""
        const box = document.querySelector(arguments[0]);
        box.scrollIntoView({block:'center'});
        return box.checked === arguments[1] && box.disabled === !arguments[2];
    """, [BOX, enabled, editable])


def verify(script, click, until, screenshot, source, report, probe, env, device):
    def local(request):
        result = subprocess.run([str(probe.resolve())], input=json.dumps(request), env=env,
                                text=True, capture_output=True, timeout=30, check=True)
        return json.loads(result.stdout)['Ok']

    def leaf():
        catalog = local({'operation': 'catalog', 'query': {'profile': 'editable', 'after': None}})
        return next(item for item in catalog['leaves'] if item['target']['leaf'] == LEAF)

    def grant(value):
        revision = local({'operation': 'grants'})['revision']
        local({'operation': 'set_grant', 'request': {'expected': revision, 'scope': scope, 'granted': value}})

    assert device, 'Expected a managed Desktop Device'
    original = source.read_bytes()
    inspect(script, click, until, enabled=True)
    screenshot('profile-denied.png')
    close = '[data-action=close-plugins]'
    click(close)
    scope = {'principal': {'kind': 'device', 'id': device},
             'scope': {'kind': 'profile', 'target': leaf()['target'], 'operation': 'disable'}}
    grant(True)
    inspect(script, click, until, enabled=True, editable=True)
    click(BOX)
    assert source.read_bytes() == original
    assert script("""
        const save = document.querySelector('[data-action=apply-profile-leaves]');
        const rect = save.getBoundingClientRect();
        return !save.disabled && save.contains(document.elementFromPoint(rect.x+rect.width/2, rect.y+rect.height/2));
    """), 'Save is out of reach while reviewing a long profile'
    screenshot('profile-staged.png')
    click('[data-action=apply-profile-leaves]')
    until(lambda: script("""
        const box = document.querySelector(arguments[0]);
        return !!box && !box.checked && box.disabled;
    """, [BOX]))
    assert not leaf()['enabled']
    saved = source.read_bytes()
    assert saved != original and b'kind = "patch"' in saved
    assert script("""
        const status = document.querySelector('#rsi-plugins-profile footer [role=status]');
        const rect = status.getBoundingClientRect();
        return /inactive|未在使用/.test(status.textContent) && rect.top >= 0 && rect.bottom <= innerHeight &&
            status.contains(document.elementFromPoint(rect.x+rect.width/2, rect.y+rect.height/2));
    """), 'The inactive Profile result must stay visible'
    screenshot('profile-saved.png')
    click(close)
    grant(False)
    inspect(script, click, until, enabled=False)
    screenshot('profile-reopened.png')
    click(close)
    assert source.read_bytes() == saved
    (report / 'profiles.json').write_text(json.dumps({
        'denied_before_grant': True, 'staged_before_write': True, 'disabled_in_source_and_catalog': True,
        'save_center_hit': True, 'inactive_receipt_visible': True, 'revoked': True, 'read_only_reopen': True,
    }, indent=2))
