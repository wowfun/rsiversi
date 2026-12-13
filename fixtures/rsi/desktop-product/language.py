"""Native Service UI with a pinned real rust-analyzer and no inference queries."""
import json

from document_api import check_document


def verify(script, async_script, click, enter, chord, until, screenshot, report, position, workspace):
    dialog = '.rsi-service-extensions[open]'

    def button(label):
        click(dialog + ' button:enabled', label)

    def result(expect, previous=()):
        return check_document(async_script, 'lsp/read-result.mjs', expect=expect, previous=previous)

    def query(action):
        for name in ('line', 'column'):
            selector = f'{dialog} input[name="{name}"]'
            click(selector)
            chord('\ue009', 'a')
            enter(selector, str(position[name]))
        button(action)

    click('[data-action="conversation-actions"]')
    click('.rsi-topbar :popover-open [data-action="service-extensions"]')
    button('Code intelligence')
    query('Find definition')
    result('definition')
    button('Open src/main.rs:2 (UTF-16 column 12)')
    definition = result('source')
    assert definition['location'] == position['definition'], definition
    screenshot('language-definition.png')
    button('New language query')
    query('Read hover')
    result('hover')
    screenshot('language-hover.png')
    button('New language query')
    query('Find references')
    first = result('references')['locations']
    source = workspace / 'src/main.rs'
    original = source.read_bytes()
    try:
        source.write_bytes(b'x' * (1024 * 1024 + 1))
        button('More locations')
        second = result('references', first)['locations']
        screenshot('language-cached-page.png')
        button('Repeat query')
        rejected = result('rejected')
        screenshot('language-repeat-error.png')
    finally:
        source.write_bytes(original)
    button('Repeat query')
    result('references')
    chord('\ue00c')
    until(lambda: script('return document.activeElement.matches("[data-action=conversation-actions]")'))
    (report / 'language.json').write_text(json.dumps({
        'status': 'passed', 'native_bridge': True, 'server': position['version'],
        **definition, 'pages': [first, second], **rejected, 'restored': True,
    }, ensure_ascii=False, indent=2))
