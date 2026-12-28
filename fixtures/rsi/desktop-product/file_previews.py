"""Exercise the active file tab and its nested HTML viewer through WebKitGTK."""
from contextlib import contextmanager
import json


@contextmanager
def preview(name, script, click, until, frame):
    click(f'#rsi-inspector-content .rsi-file-entry-btn[title="{name}"]')
    if name.endswith(('.html', '.htm', '.xls')):
        element = until(lambda: script("return document.querySelector('.rsi-file-viewer iframe:not([hidden])')"))
        frame(element)
        try:
            until(lambda: script("return !!document.querySelector('.preview-bar')"))
            assert script("""
                if (window.origin !== 'null' || window.__RSI_DESKTOP_INVOKE__ || window.__TAURI__) return false;
                try { void parent.__RSI_DESKTOP_INVOKE__; } catch (error) { return error.name === 'SecurityError'; }
                return false;
            """), 'Preview could reach the native bridge or parent'
            yield element
        finally:
            frame(None)
    else:
        until(lambda: script("""
            const selector = '.rsi-inline-preview[data-preview-name="' + CSS.escape(arguments[0]) + '"] > .preview-shell';
            return document.querySelector(selector)?.offsetWidth > 0;
        """, [name]))
        yield None
    click('#rsi-inspector-content .rsi-file-preview > header > button:last-child')


def policy_checks(async_script, report):
    policy = async_script("""
        const done = arguments[0];
        fetch('/preview-local.html').then(r => {
            const csp = r.headers.get('content-security-policy');
            done(r.ok && csp && csp.replace(location.origin, '{workbench}'));
        }).catch(() => done(null));
    """)
    assert policy, 'Missing local preview response policy'
    directives = dict(part.strip().split(' ', 1) for part in policy.split(';') if part.strip())
    assert directives['sandbox'] == 'allow-scripts'
    assert directives['frame-ancestors'] == '{workbench}'
    assert directives['worker-src'] == 'blob:'
    for key in ('default-src', 'frame-src', 'object-src', 'connect-src', 'form-action', 'base-uri'):
        assert directives[key] == "'none'", key
    (report / 'preview-policy.json').write_text(json.dumps(directives, indent=2))


def verify(script, async_script, click, enter, chord, until, screenshot, frame, workspace, report):
    from presentation import appearance
    policy_checks(async_script, report)
    code = '// Native preview · 界\nfn main() { println!("hello"); }\n'
    updated = code.replace('hello', 'updated')
    markdown = '---\nstatus: Ready\n---\n# Native report\n\nA **local** document.\n\n<script>window.markdownRan = true</script>\n\n![Workspace](diagram.svg)'
    svg = '<svg xmlns="http://www.w3.org/2000/svg" width="640" height="320"><rect width="640" height="320" fill="#0b716c"/><text x="30" y="160" font-size="36" fill="white">Workspace preview</text></svg>'
    linked_script = 'window.linked = "workspace";'
    (workspace / 'linked.js').write_text(linked_script, encoding='utf-8')
    (workspace / 'linked.css').write_text('h1{color:rgb(21, 78, 133)}', encoding='utf-8')
    html = """<!doctype html><html><head><style>h1{color:rgb(11, 93, 83)}</style>
        <link rel="stylesheet" href="./linked.css"></head>
        <body><h1>Native preview</h1><a href="#outside">Local report</a>
        <img alt="status" src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='12' height='12'%3E%3Ccircle fill='teal' cx='6' cy='6' r='6'/%3E%3C/svg%3E">
        <script src="linked.js"></script><script>window.htmlRan = window.linked</script><iframe></iframe></body></html>"""
    files = {'sample.rs': code, 'report.md': markdown, 'diagram.svg': svg, 'demo.html': html}
    for name, text in files.items():
        (workspace / name).write_text(text, encoding='utf-8')
    if not script("return Boolean(document.querySelector('#rsi-inspector:not([hidden])'))"):
        click('[data-action="open-inspector"]')
    if not script("return Boolean(document.querySelector('#rsi-inspector [data-dock-strip-tab=\"files\"]'))"):
        if not script("return Boolean(document.querySelector('#rsi-inspector .rsi-inspector-start:not([hidden])'))"):
            click('#rsi-inspector [data-dock-action="add-tab"]')
        click('#rsi-inspector .rsi-inspector-start [data-guide="files"]')
    else:
        click('#rsi-inspector [data-dock-strip-tab="files"]')

    def open_file(name):
        return preview(name, script, click, until, frame)

    def capture(name):
        # WebKit can expose the new DOM before the compositor presents the iframe.
        assert async_script("""
            const done = arguments[0];
            requestAnimationFrame(() => requestAnimationFrame(() => {
                done(innerWidth > 0 && document.querySelector('.preview-bar').offsetHeight > 0);
            }));
        """)
        screenshot(f'preview-{name}.png')

    with open_file('sample.rs'):
        assert script("return document.querySelector('pre.code-pre')?.textContent") == code
        highlights = script("""
            const pre = document.querySelector('pre.code-pre');
            let count = 0;
            for (const [name, color] of CSS.highlights ?? []) {
                if (!name.startsWith('rsi-tok-')) continue;
                for (const range of color) if (pre.contains(range.startContainer)) count++;
            }
            return count;
        """)
        if script("return Boolean(CSS.highlights && window.Highlight && window.StaticRange)"):
            assert highlights > 0
        click('.rsi-file-viewer .rsi-inline-preview .preview-bar button')
        assert script("return !!document.querySelector('pre.is-wrapped')")
        capture('code')
        colors = {}
        for theme in ('dark', 'light', 'system'):
            click('[data-composer-input]')
            resolved = appearance(script, click, enter, chord, until, theme)
            background = script('return getComputedStyle(document.body).backgroundColor')
            until(lambda: script("return getComputedStyle(document.querySelector('.rsi-file-viewer .rsi-inline-preview')).backgroundColor") == background)
            assert script("return document.querySelector('pre.is-wrapped')?.textContent") == code
            colors[resolved] = background
            if theme != 'system':
                capture('code-' + theme)
        assert colors['light'] != colors['dark']
        (workspace / 'sample.rs').write_text(updated, encoding='utf-8')
        until(lambda: script("return document.querySelector('pre.is-wrapped')?.textContent") == updated)
    with open_file('report.md'):
        until(lambda: script("return Boolean(document.querySelector('.md-frontmatter td'))"))
        illustration = until(lambda: script("""
            const image = document.querySelector('.md-body img[alt="Workspace"]');
            return image?.naturalWidth > 0 && image.src;
        """))
        assert illustration.startswith('blob:')
        assert script("""
            const image = document.querySelector('.md-body img[alt="Workspace"]');
            return image.width > 0 && image.width <= image.parentElement.clientWidth &&
                Math.abs(image.width - image.height * 2) <= 1;
        """)
        assert script("""
            return document.querySelector('.md-frontmatter td')?.textContent === 'Ready' &&
                document.querySelector('.md-body h1')?.textContent === 'Native report' &&
                !document.querySelector('.md-body script') && !window.markdownRan;
        """)
        capture('markdown')
        click('.rsi-file-viewer .rsi-inline-preview .preview-bar button:nth-child(2)')
        assert script("return document.querySelector('.rsi-file-viewer .rsi-inline-preview pre').textContent") == markdown
        click('.rsi-file-viewer .rsi-inline-preview .preview-bar button:first-child')
        until(lambda: script("return document.querySelector('.md-body img')?.src") == illustration)
    with open_file('diagram.svg'):
        until(lambda: script("return document.querySelector('.rsi-file-viewer .rsi-inline-preview img.preview-image')?.naturalWidth > 0"))
        click('.rsi-file-viewer .rsi-inline-preview .preview-bar button:last-child')
        assert script("return document.querySelector('.rsi-file-viewer .rsi-inline-preview .meta-pill').textContent") == '100%'
        click('.rsi-file-viewer .rsi-inline-preview .preview-bar button:first-child')
        assert script("return document.querySelector('.rsi-file-viewer .rsi-inline-preview img').style.maxWidth") == '100%'
        capture('image')
    with open_file('demo.html') as original:
        child = until(lambda: script("return document.querySelector('iframe.html-sandbox-host[data-loaded]')"))
        assert script("return document.querySelector('.html-sandbox-host').sandbox.length === 0")
        capture('html')
        frame(child)
        assert script("""
            return !window.htmlRan && !window.__RSI_DESKTOP_INVOKE__ && window.origin === "null" &&
                !document.querySelector('script,iframe,[href]') &&
                getComputedStyle(document.querySelector('h1')).color === 'rgb(11, 93, 83)';
        """)
        until(lambda: script("return document.querySelector('img').naturalWidth === 12"))
        frame(None)
        frame(original)
        click('.preview-bar button:nth-child(2)')
        scripted = until(lambda: script("return document.querySelector('iframe.html-sandbox-host[data-loaded]')"))
        assert scripted != child
        frame(scripted)
        assert script("""
            return window.htmlRan === 'workspace' && !window.__RSI_DESKTOP_INVOKE__ && window.origin === 'null' &&
                getComputedStyle(document.querySelector('h1')).color === 'rgb(21, 78, 133)';
        """)
        frame(None)
        frame(original)
        click('.preview-bar button:nth-child(3)')
        assert script("return document.querySelector('pre').textContent") == html
        script("""
            const file = document.querySelector('.linked-source');
            file.value = 'linked.js';
            file.dispatchEvent(new Event('change'));
        """)
        assert script("return document.querySelector('pre').textContent") == linked_script
        script("""
            window.violations = [];
            document.addEventListener('securitypolicyviolation', e => violations.push(e.effectiveDirective));
            for (const tag of ['iframe', 'object', 'embed']) {
                const node = document.createElement(tag);
                node.type = 'text/html';
                node[tag === 'object' ? 'data' : 'src'] = location.href;
                document.body.append(node);
            }
            fetch(location.href).catch(() => {});
        """)
        violations = until(lambda: script("""
            return violations.includes('connect-src') && violations.includes('frame-src') &&
                violations.filter(d => d === 'object-src').length >= 2 && violations;
        """))
    assert original not in script("return [...document.querySelectorAll('.rsi-file-viewer iframe')]")
    result = {'formats': list(files), 'colors': colors, 'wrap': True, 'highlights': highlights, 'watch': True,
              'opaque': True, 'scripted': True, 'source': True, 'linked': True, 'frameRetired': True, 'violations': sorted(violations)}
    (report / 'previews.json').write_text(json.dumps(result, indent=2))
    return result
