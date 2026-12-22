"""Device-scoped Automation checks through the real workbench document."""
import json
import re
import subprocess

from document_api import check_document, protocol


def configure(host, seed):
    runtime = json.loads((seed / 'runtime-config.json').read_text())
    host.write_text(re.sub(r'^steps[ \t]*=[ \t]*\[\][ \t]*$', '', host.read_text(), flags=re.MULTILINE))
    with host.open('a') as output:
        output.write('\n[[steps]]\nkind="patch"\ntarget="deploy-check"\nconfig_json=' + json.dumps(json.dumps({'directory': str(seed.resolve()), 'runtime': runtime})) + '\n[[steps]]\nkind="patch"\ntarget="deploy-check"\nenabled=true\n')


def verify(async_script, epoch, device, probe, env, report):
    api = protocol('rsi/deploy-check-api')

    def attempts(granted):
        return check_document(async_script, 'web-product/automation-attempts.mjs',
                              protocol=api, epoch=epoch, granted=granted)

    receipt = attempts(False)
    grant = subprocess.run([str(probe.resolve()), device], env=env, text=True, capture_output=True,
                           timeout=30, check=True)
    assert int(json.loads(grant.stdout)['revision']) > 0
    receipt.update(attempts(True))
    (report / 'automation.json').write_text(json.dumps(receipt, indent=2))
