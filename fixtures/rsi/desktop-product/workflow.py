"""Opt-in Node Workflow through native Desktop controls."""
import json
from provider_input import current_input
import os
import re
from pathlib import Path


def configure(config, host):
    node = os.environ.get('RSI_TEST_NODE')
    assert node and Path(node).is_absolute(), 'explicit absolute RSI_TEST_NODE required'
    runtime = {'node': node}
    if os.name == 'nt':
        runtime['environment'] = [['SystemRoot', os.environ['SystemRoot']]]
    source = re.sub(r'^steps[ \t]*=[ \t]*\[\][ \t]*$', '', host.read_text(encoding='utf-8'), flags=re.MULTILINE)
    host.write_text(
        source + '\n[[steps]]\nkind="patch"\ntarget="program-runtime"\n'
        f'config_json={json.dumps(json.dumps(runtime))}\n'
        '[[steps]]\nkind="patch"\ntarget="program-runtime"\nenabled=true\n',
        encoding='utf-8',
    )
    settings_path = config / 'settings.json'
    settings = json.loads(settings_path.read_text(encoding='utf-8'))
    settings['rsi.agent-presets'] = {'default': 'workflow'}
    settings_path.write_text(json.dumps(settings), encoding='utf-8')


PROMPT = 'WORKFLOW_DESKTOP'
SCRIPT = "await workflow.phase('Native Desktop'); return {total:6 * 7};"
TOOL = '.rsi-tool-result[data-tool-name="run_workflow"]'


def provider_reply(body):
    messages = body.get('messages', [])
    index = current_input(messages)
    if index < 0 or PROMPT not in str(messages[index].get('content', '')):
        return None
    if any(message['role'] == 'tool' for message in messages[index+1:]):
        return None
    arguments = {'script': SCRIPT, 'background': True}
    return {'tool_calls': [{'index': 0, 'id': 'desktop-workflow', 'type': 'function',
                            'function': {'name': 'run_workflow', 'arguments': json.dumps(arguments)}}]}


def inspect(script, click, until, screenshot, report, phase):
    fold = '.rsi-turn-fold-toggle[aria-expanded="false"]'
    if phase == 'first':
        approval = '.rsi-interaction-card[data-approval-id]'
        until(lambda: script("""
            return document.querySelector(arguments[0])?.textContent.includes('run_workflow') ||
                (document.querySelector('[data-action="stop-turn"]')?.hidden &&
                 document.querySelector('.rsi-entry-assistant'));
        """, [approval]))
        if script('return !!document.querySelector(arguments[0])', [approval]):
            click(approval + ' [data-action="approve-tool"]')
    until(lambda: script("""
        return document.querySelector('[data-action="stop-turn"]')?.hidden &&
            !!document.querySelector(arguments[0]);
    """, [TOOL + ', ' + fold]))
    if not script('return !!document.querySelector(arguments[0])', [TOOL]):
        click(fold)
    click(TOOL + ' > summary')
    until(lambda: script('return !!document.querySelector(arguments[0])', [TOOL + ' > div .rsi-tool-output']))
    click(TOOL + ' > summary')
    locale = script('return document.documentElement.lang')
    click('[data-action="conversation-actions"]')
    click('.rsi-topbar :popover-open [data-action="service-extensions"]')
    dialog = '.rsi-service-extensions[open]'
    click(dialog + ' section button', 'Workflows')
    summary = 'Completed · Native Desktop'
    until(lambda: script("""
        const rows = document.querySelectorAll('.rsi-service-extensions .rsi-surface-field-row');
        return [...rows].some(row => row.firstChild.textContent === 'Workflow 1' &&
            row.lastChild.textContent === arguments[0]);
    """, [summary]))

    def press_action(label):
        # A live revision can replace the button between WebDriver lookup and activation.
        until(lambda: script("""
            const buttons = document.querySelectorAll('.rsi-service-extensions[open] fieldset button:enabled');
            const button = [...buttons].find(el => el.textContent === arguments[0]);
            if (!button) return false;
            button.click();
            return true;
        """, [label]))

    def read_field(label):
        return until(lambda: script("""
            const rows = document.querySelectorAll('.rsi-service-extensions[open] .rsi-surface-field-row');
            const row = [...rows].find(item => item.firstChild.textContent === arguments[0]);
            return row?.lastChild.textContent || null;
        """, [label]))

    def check_fit(label):
        assert script("""
            const rows = document.querySelectorAll('.rsi-service-extensions[open] .rsi-surface-field-row');
            const el = [...rows].find(item => item.firstChild.textContent === arguments[0])?.lastChild;
            if (!el) return false;
            el.scrollIntoView({block:'center'});
            return [el, document.documentElement].every(node => node.scrollWidth <= node.clientWidth + 1);
        """, [label])

    press_action('Open workflow 1')
    state = read_field('State')
    workflow_phase = read_field('Phase')
    press_action('Read result')
    result_text = read_field('Result')
    check_fit('Result')
    screenshot(f'workflow-result-{phase}.png')
    press_action('Read frozen script')
    script_text = read_field('Frozen script')
    check_fit('Frozen script')
    screenshot(f'workflow-script-{phase}.png')
    click(dialog + ' header button:last-child')
    until(lambda: script("return !document.querySelector('.rsi-service-extensions')"))
    check({
        'locale': locale,
        'summary': summary,
        'state': state,
        'phase': workflow_phase,
        'result': result_text,
        'script': script_text,
    }, report, phase)


def check(details, report, phase):
    assert details['summary'] == 'Completed · Native Desktop', details['summary']
    assert details['state'] == 'Completed', details['state']
    assert details['phase'] == 'Native Desktop', details['phase']
    result = json.loads(details['result'])
    assert result == {'total': 42}
    assert details['script'] == SCRIPT
    (report / f'workflow-{phase}.json').write_text(json.dumps({
        'status': 'passed', 'phase': phase, 'locale': details['locale'], 'title': details['summary'],
        'result': result, 'frozen_script_matches': True,
    }, indent=2))
