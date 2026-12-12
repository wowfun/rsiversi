"""The same proposal goes through the real renderer for seeded and live replies."""
import json

PAGE = json.dumps({
    'action': 'create_personalized_page',
    'title': 'Garden notes',
    'brief': 'Check this reminder in spring.',
    'details': {'slot': 'sidebar-right', 'initialContent': '## Spring\n\nCheck the seedlings.'},
}, separators=(',', ':'))
FENCE = '\n~~~action-card\n' + PAGE + '\n~~~'


def request(marker):
    return (f'Reply with exactly four lines. First line {marker}, second line ~~~action-card, '
            f'third line the following JSON unchanged and last line ~~~. JSON: {PAGE}')


def check(script, click, until, screenshot, *, reopened=False):
    action = 'open-page' if reopened else 'create-page'
    selector = f'[data-action="{action}"]'
    until(lambda: script("return !!document.querySelector(arguments[0])", [selector]))
    click(selector)
    until(lambda: script("""
        const page = document.querySelector('.rsi-card-page[data-placement="sidebar-right"]');
        return page?.textContent.includes('Check the seedlings.') && page.contains(document.activeElement);
    """))
    screenshot('card-reopened.png' if reopened else 'card-created.png')
    click('[data-action="close-page"]')
    until(lambda: script("return document.activeElement?.dataset.action === 'open-page'"))
    if reopened:
        click('[data-action="undo-card"]')
        until(lambda: script("""return !!document.querySelector('[data-action="create-page"]')"""))
        screenshot('card-undone.png')
