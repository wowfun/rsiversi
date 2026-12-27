"""Shared native provider setup, conversation inputs and live evidence."""
from http.server import ThreadingHTTPServer
import json
import threading


def configure_provider(config, args, limits, handler):
    if args.live_model:
        mock = None
        provider_id = 'rsi.ai.provider.deepseek'
        endpoint = 'https://api.deepseek.com'
        options = 'protocol = "chat-completions"'
        model = args.live_model
    else:
        mock = ThreadingHTTPServer(('127.0.0.1', 0), handler)
        provider_id = 'rsi.ai.provider.openai-compatible'
        endpoint = f'http://127.0.0.1:{mock.server_port}'
        options = 'path = "/v1/chat/completions"\nallow_image_input = true'
        model = 'fixture-model'
        limits = dict(context_window_tokens=128000, default_output_reserve_tokens=4096, max_output_reserve_tokens=16384)

    profile = config / 'host-profiles/fixture/host.profile.toml'
    profile.parent.mkdir(parents=True)
    profile.write_text(
        f'format = 1\n[[steps]]\nkind = "plugin"\nid = "provider"\nplugin = "{provider_id}"\n'
        f'[steps.config]\ndeployment = "desktop-provider"\nendpoint = "{endpoint}"\n{options}\n'
        f'credential = {{ owner = "{provider_id}", slot = "default" }}\n'
        f'[steps.config.language_models.{json.dumps(model)}]\n'
        + ''.join(f'{key} = {value}\n' for key, value in limits.items()),
        encoding='utf-8',
    )
    (config / 'rsi.toml').write_text('format=1\n[service]\nkind="catalog"\nid="fixture"\n', encoding='utf-8')
    settings = {'default_model': {'deployment': 'desktop-provider', 'model': model}}
    if args.live_model:
        settings['output_budgets'] = [{'model': settings['default_model'], 'max_output_tokens': limits['default_output_reserve_tokens']}]
    if args.attention:
        settings['require_approval'] = True
    profile_settings = {'rsi.agent': settings}
    if mock:
        profile_settings['rsi.auxiliary-models'] = {'generate_titles': False}
    (config / 'settings.json').write_text(json.dumps(profile_settings), encoding='utf-8')
    if mock:
        threading.Thread(target=mock.serve_forever, daemon=True).start()
    return profile, mock


def provider_credentials(secret):
    return {'DEEPSEEK_API_KEY': secret} if secret else {'RSI_OPENAI_COMPATIBLE_API_KEY': 'isolated-desktop-fixture'}


def provider_cleanup(mock):
    if mock is None:
        return []
    return [('provider shutdown', mock.shutdown), ('provider socket', mock.server_close)]


def current_input(messages):
    previous_reply = next((index for index in range(len(messages) - 1, -1, -1)
                           if messages[index].get('role') == 'assistant'
                           and not messages[index].get('tool_calls')), -1)
    return next((index for index in range(previous_reply + 1, len(messages))
                 if messages[index].get('role') == 'user'), -1)


LIVE_MARKER = 'LIVE_DESKTOP_VERIFIED'


def live_prompt(action_cards):
    if action_cards:
        from action_cards import request
        reply = request(LIVE_MARKER)
    else:
        reply = f'Reply {LIVE_MARKER}.'
    return (
        'Use the shell tool to write exactly "rsi-live-ok" and one LF newline to milestone.txt '
        'in this workspace. Use UTF-8 without BOM or CR. Read it back using the shell. Only after that, ' + reply
    )


def live_receipt(workspace, model, requests, mock):
    assert mock is None, 'Live mode started a deterministic provider'
    assert not requests, 'Live turn reached the deterministic provider'
    expected = b'rsi-live-ok\n'
    with (workspace / 'milestone.txt').open('rb') as milestone:
        assert milestone.read(len(expected) + 1) == expected, 'Live milestone bytes differ'
    return {'model': model, 'file_bytes': len(expected), 'mock_started': mock is not None, 'mock_requests': len(requests)}
