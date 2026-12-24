"""Open a saved message from a different conversation in WebKitGTK."""
import json


def verify(script, click, enter, chord, until, screenshot, report, source, query):
    prompt = 'textarea[name="prompt"]'
    search = '.rsi-history-search [role="searchbox"]'
    opener = '[data-action="search-history"]'
    draft = 'HISTORY_DRAFT_KEEP'

    def active():
        return script("return document.querySelector('.rsi-session-item.is-active')?.dataset.sessionId")

    def focused(selector):
        return script('return document.activeElement.matches(arguments[0])', [selector])

    def in_draft():
        return script('return document.querySelector(arguments[0]).value === arguments[1]', [prompt, draft])

    click(prompt)
    chord('\ue009', 'n')
    until(lambda: active() not in (None, source))
    other = active()
    enter(prompt, draft)
    click(opener)
    until(lambda: focused(search))
    chord('\ue00c')
    until(lambda: focused(opener))
    assert in_draft()
    chord('\ue007')
    until(lambda: focused(search))
    enter(search, query)
    chord('\ue007')
    match = f'[data-history="messages"] button[data-session-id="{source}"]'
    until(lambda: script('return document.querySelector(arguments[0])?.nextElementSibling.textContent.includes(arguments[1])',
                         [match, query]))
    screenshot('history-search.png')
    click(match)
    until(lambda: active() == source and focused(prompt))
    until(lambda: script("""
        return Array.from(document.querySelectorAll('.rsi-entry-body')).some(body => body.textContent.includes(arguments[0]));
    """, [query]))
    assert not in_draft()
    screenshot('history-conversation.png')
    assert script('return !document.querySelector(arguments[0])', [f'.rsi-session-item[data-session-id="{other}"]'])
    click('[data-action="new-session"]')
    until(lambda: active() == other and in_draft())
    click(f'.rsi-session-item[data-session-id="{source}"]')
    until(lambda: active() == source)
    (report / 'history.json').write_text(json.dumps({
        'messageExcerpt': True, 'sourceSelected': True, 'savedMessage': True,
        'openerFocus': True, 'composerFocus': True, 'draftRestored': True,
    }, indent=2))
