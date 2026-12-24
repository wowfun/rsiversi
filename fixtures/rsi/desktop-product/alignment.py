"""Native composition, clipboard, directory browsing and workbench layout on Xvfb."""
from contextlib import closing
import json
from native_window import XDisplay, require_private_xvfb
from presentation import appearance


def verify_pinyin(script, until, screenshot, report):
    with closing(XDisplay()) as keys:
        until(lambda: keys.focus(b'RSIversi'))
        script("""
          const input = document.activeElement;
          const ime = window.ime = {updates: 0, ends: [], submitted: false};
          input.addEventListener('compositionupdate', e => {
            if (e.isTrusted && e.data) ime.updates++;
          });
          input.addEventListener('compositionend', e => {
            if (e.isTrusted) ime.ends.push(e.data);
          });
          document.addEventListener('submit', () => { ime.submitted = true }, true);
        """)
        keys.type('ni')
        until(lambda: script("return ime.updates && !ime.ends.length && !!document.activeElement.value"))
        screenshot('preedit.png')
        keys.chord('Escape')
        until(lambda: script("return ime.ends.length && document.activeElement.value === ''"))
        keys.type('nihao')
        keys.chord('space')
        until(lambda: script("return ime.ends.length === 2 && document.activeElement.value === '你好'"))
        result = script("return ime")
        assert result['ends'] == ['', '你好'] and not result['submitted'], result
        (report / 'pinyin.json').write_text(json.dumps(result, ensure_ascii=False))


def verify(script, click, enter, chord, until, screenshot, report, workspace, resize):
    require_private_xvfb()
    prompt = 'textarea[name="prompt"]'
    click('.rsi-copy-code')
    until(lambda: script("return document.querySelector('.rsi-copy-code')?.textContent === 'Copied'"))
    click(prompt)
    chord('\ue009', 'v')
    until(lambda: script("return document.querySelector(arguments[0]).value.trim() === 'native clipboard verified'", [prompt]))

    child = workspace / 'native-folder'
    child.mkdir()
    chord('\ue009', 'o')
    click('.rsi-workspace-picker .rsi-dir-edit-zone:not([disabled])')
    until(lambda: script("return Boolean(document.querySelector('.rsi-workspace-picker input[name=\"directory\"]'))"))
    script("const el = document.querySelector('.rsi-workspace-picker input[name=\"directory\"]'); el.value = ''; el.dispatchEvent(new Event('input', {bubbles: true}));")
    enter('.rsi-workspace-picker input[name="directory"]', str(workspace.resolve()))
    chord('\ue007')
    until(lambda: script("return !document.querySelector('.rsi-workspace-picker input[name=\"directory\"]')"))
    click('.rsi-directory-list button.rsi-dir-row', 'native-folder')
    until(lambda: script(
        'return document.querySelector(\'.rsi-workspace-picker .rsi-dir-crumb[aria-current="location"]\')?.title === arguments[0]',
        [str(child.resolve())],
    ))
    screenshot('directory.png')
    chord('\ue00c')
    until(lambda: script("return !document.querySelector('.rsi-workspace-picker')"))

    rows = []
    for width in (390, 767, 768, 1023, 1024, 1440, 1920):
        resize(width, 900)
        for theme in ('light', 'dark', 'system'):
            resolved = appearance(script, click, enter, chord, until, theme)
            row = script("""
                const composer = document.querySelector('.rsi-composer').getBoundingClientRect();
                const send = document.querySelector('[data-action="send-prompt"]');
                const rect = send.getBoundingClientRect();
                return {
                    width: innerWidth,
                    height: innerHeight,
                    theme: document.documentElement.dataset.theme,
                    composer: composer.toJSON(),
                    overflow: document.documentElement.scrollWidth - innerWidth,
                    sendHit: !send.disabled && send.contains(document.elementFromPoint(rect.x + rect.width/2, rect.y + rect.height/2))
                };
            """)
            rect = row['composer']
            assert row['width'] == width and row['theme'] == resolved, row
            assert row['overflow'] <= 1 and row['sendHit'], row
            assert 0 <= rect['left'] < rect['right'] <= width and 0 <= rect['top'] < rect['bottom'] <= row['height'], row
            rows.append({'selection': theme, **row})
            screenshot(f'layout-{width}-{theme}.png')
    resize(1440, 980)
    click(prompt)
    chord('\ue009', 'a')
    chord('\ue003')
    (report / 'alignment.json').write_text(json.dumps({
        'nativeClipboard': True, 'directoryBrowse': True, 'views': rows
    }, indent=2))
