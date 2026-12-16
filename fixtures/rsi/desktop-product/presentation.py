"""Profile edits and the rendered WebKitGTK workbench."""
from collections import Counter
import json


def luminance(rgb):
    def linear(n):
        n /= 255
        return n / 12.92 if n <= .04045 else ((n + .055) / 1.055) ** 2.4

    r, g, b = map(linear, rgb)
    return .2126 * r + .7152 * g + .0722 * b


def input_contrast(sample, text):
    colors = Counter(sample)
    background = luminance(colors.most_common(1)[0][0])

    def ratio(color):
        ink = luminance(color)
        return (max(ink, background) + .05) / (min(ink, background) + .05)

    return ratio(text), max(map(ratio, colors))


def measure_input(path, bounds, text):
    import gi
    gi.require_version('GdkPixbuf', '2.0')
    from gi.repository import GdkPixbuf

    image = GdkPixbuf.Pixbuf.new_from_file(str(path))
    stride = image.get_rowstride()
    channels = image.get_n_channels()
    pixels = image.get_pixels()
    x, y, width, height = bounds
    # Sample the first line, excluding the rounded border, focus ring and resize handle.
    offsets = (row * stride + col * channels
               for row in range(y + 4, y + min(28, height - 4))
               for col in range(x + 8, x + width - 20))
    return input_contrast((pixels[offset:offset + 3] for offset in offsets), text)


def appearance(script, click, enter, chord, until, theme, size=None):
    chord('\ue009', ',')
    selector = '#rsi-theme-' + theme
    until(lambda: script('return !!document.querySelector(arguments[0] + ":enabled")', [selector]))
    click(f'.rsi-theme-choices label:has({selector})')
    resolved = theme
    if theme == 'system':
        resolved = script("return matchMedia('(prefers-color-scheme:dark)').matches ? 'dark' : 'light'")
    until(lambda: script('return document.documentElement.dataset.theme === arguments[0] && document.querySelector(arguments[1]).checked',
                         [resolved, selector]))
    if size is not None:
        field = '#rsi-setting-fontSize'
        click(field)
        chord('\ue009', 'a')
        enter(field, str(size))
        chord('\ue004')
        until(lambda: script("""
            return getComputedStyle(document.querySelector('.rsi-entry-body')).fontSize === arguments[0];
        """, [f'{size}px']))
    chord('\ue00c')
    until(lambda: script("return !document.querySelector('.rsi-settings-tabs')"))
    return resolved


def verify(script, click, enter, chord, until, screenshot, report, system_theme):
    application = '[data-action="application-menu"]'
    script('document.querySelector(arguments[0]).focus()', [application])
    chord('\ue015')
    until(lambda: script('return document.activeElement.closest(".rsi-application-menu:popover-open") !== null'))
    chord('\ue010')
    assert script('return document.activeElement.matches(".rsi-application-menu button:last-child")')
    chord('\ue00c')
    until(lambda: script('return document.activeElement.matches(arguments[0]) && !document.querySelector(".rsi-application-menu:popover-open")', [application]))

    results = []
    for theme, size in [('dark', 17), ('light', 12), ('system', 14)]:
        resolved = appearance(script, click, enter, chord, until, theme, size)
        row = script(r"""
            const input = document.querySelector('.rsi-composer textarea');
            const rect = input.getBoundingClientRect();
            const rgb = color => color.match(/\d+/g).slice(0,3).map(Number);
            return {
                scheme: getComputedStyle(document.documentElement).colorScheme,
                textSize: getComputedStyle(document.querySelector('.rsi-entry-body')).fontSize,
                ink: rgb(getComputedStyle(input).color),
                input: ['x','y','width','height'].map(key => Math.round(rect[key] * devicePixelRatio)),
                focus: document.activeElement?.dataset.action
            };
        """)
        assert row['scheme'] == resolved and row['textSize'] == f'{size}px', row
        capture = f'presentation-{theme}.png'
        screenshot(capture)
        row['text'], row['placeholder'] = measure_input(report / capture, row.pop('input'), row.pop('ink'))
        assert row['text'] >= 4.5 and row['placeholder'] >= 4.5, row
        assert row.get('focus') == 'open-settings', row
        if theme == 'system' and system_theme:
            assert resolved == system_theme, (system_theme, resolved)
        results.append({'selection': theme, **row})
    (report / 'presentation.json').write_text(json.dumps(results, indent=2))
