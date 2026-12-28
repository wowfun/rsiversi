"""Actual patch and workspace interval inspection through the native bridge."""
import json
from provider_input import current_input

PATCH_TEXT = '*** Begin Patch\n*** Update File: card.txt\n@@\n-before\n+after · 界\n*** End Patch\n'


def reply(body):
    messages = body.get('messages', [])
    last = current_input(messages)
    if last < 0 or 'REVIEW_PATCH' not in str(messages[last].get('content')) or any(m.get('role')=='tool' for m in messages[last+1:]): return None
    return {'tool_calls':[{'index':0,'id':'desktop-review-patch','type':'function','function':{'name':'apply_patch','arguments':json.dumps({'patch':PATCH_TEXT})}}]}

def verify(script, click, until, screenshot, workspace, report):
    until(lambda: (workspace / 'card.txt').read_text(encoding='utf-8') == 'after · 界\n', 45)
    until(lambda: script("return !!document.querySelector('[data-action=fork-turn]')"), 45)
    if not script("return Boolean(document.querySelector('#rsi-inspector:not([hidden])'))"):
        click('[data-action="open-inspector"]')
    if not script("return Boolean(document.querySelector('#rsi-inspector [data-dock-strip-tab=\"review\"]'))"):
        if not script("return Boolean(document.querySelector('#rsi-inspector .rsi-inspector-start:not([hidden])'))"):
            click('#rsi-inspector [data-dock-action="add-tab"]')
        click('#rsi-inspector .rsi-inspector-start [data-guide="more"]')
        click('.rsi-context-menu:popover-open [data-menu-action="review"]')
    else:
        click('#rsi-inspector [data-dock-strip-tab="review"]')

    result = until(lambda: script("""
        const file = document.querySelector('[data-review-control="file"]')?.value;
        const removed = document.querySelector('.rsi-diff-del')?.textContent;
        const added = document.querySelector('.rsi-diff-add')?.textContent;
        if (file && removed && added) return {file, removed, added};
        document.querySelector('[data-review-control="refresh"]')?.click();
        return null;
    """), interval=1)
    assert result == {'file': 'card.txt', 'removed': '-before', 'added': '+after · 界'}, result
    screenshot('review-diff.png')
    click('#rsi-inspector [data-review-tool="open-file"]')
    current = until(lambda: script("""
        const source = document.querySelector('#rsi-inspector .rsi-inline-preview[data-preview-name="card.txt"] pre');
        if (source?.getClientRects().length) return source.textContent;
    """))
    assert current == (workspace / 'card.txt').read_text(encoding='utf-8'), current
    result['preview'] = current
    screenshot('review-file.png')
    (report / 'workspace-review.json').write_text(
        json.dumps(result, ensure_ascii=False, indent=2), encoding='utf-8')
