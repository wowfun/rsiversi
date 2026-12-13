"""Native delegation and authenticated external conversation checks."""
import json
import os
from pathlib import Path
import shutil

from document_api import check_document, protocol
from provider_input import current_input


def configure(profile, workspace, state):
    node = shutil.which('node')
    assert node, 'Independent ACP SDK fixture requires an explicit Node executable'
    agent = Path(__file__).resolve().parents[1] / 'acp/agent.mjs'
    q = json.dumps
    with profile.open('a') as out:
        out.write(f'''\n[[steps]]
kind='patch'
target='rsi-acp'
[steps.config]
directory={q(str(state / 'acp'))}
[[steps.config.endpoints]]
id='sdk-agent'
enabled=true
cwd={q(str(workspace))}
sandbox='danger-full-access'
[steps.config.endpoints.launch]
program={q(node)}
arguments=[{q(str(agent))},{q(str(workspace))}]
[steps.config.endpoints.launch.environment]
FIXTURE_SECRET={{kind='literal',value='private-fixture-secret'}}
[[steps.config.endpoints.mcp_servers]]
name='fixture-mcp'
[steps.config.endpoints.mcp_servers.launch]
program='/usr/bin/python3'
[steps.config.endpoints.mcp_servers.launch.environment]
MCP_SECRET={{kind='literal',value='private-fixture-secret'}}
''')


def verify(script, async_script, click, until, screenshot, epoch, workspace, report):
    tool = '.rsi-tool-result[data-tool-name=external_agent]'
    if not script('return !!document.querySelector(arguments[0])', [tool]):
        click('.rsi-turn-fold-toggle[aria-expanded=false]')
    click(tool + ' > summary')
    until(lambda: script("return !!document.querySelector(arguments[0])", [tool + ' .rsi-tool-output pre']))
    screenshot('delegation.png')
    result = check_document(async_script, 'acp/external-conversation.mjs',
                            protocol=protocol('rsi-acp/api'), epoch=epoch)
    assert (workspace / 'new-count').read_text().splitlines() == ['new']
    pids = (workspace / 'peer-pids').read_text().splitlines()
    assert len(pids) == 3

    def exited(pid):
        try:
            os.kill(int(pid), 0)
            return False
        except ProcessLookupError:
            return True
    until(lambda: all(exited(pid) for pid in pids))
    result.update(new_sessions=1, peers_reaped=len(pids))
    (report / 'external.json').write_text(json.dumps(result, indent=2))


def provider_reply(body):
    messages = body.get('messages', [])
    index = current_input(messages)
    if index < 0 or 'start an external delegation' not in str(messages[index].get('content', '')):
        return None
    if any(m['role']=='tool' for m in messages[index+1:]):
        return None
    return {'tool_calls':[{'index':0,'id':'desktop-delegate','type':'function','function':{'name':'external_agent','arguments':json.dumps({'operation':'start','endpoint':'sdk-agent'})}}]}
