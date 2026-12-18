"""Bounded, credential-redacted failure evidence for the desktop fixture."""
import json
import os
from pathlib import Path
import stat
import sys


def run_cleanup(steps, failure=None):
    errors = []
    for phase, action in steps:
        try:
            action()
        except Exception as error:
            if failure is not None:
                failure.add_note(f'Cleanup {phase}: {type(error).__name__}: {error}')
            else:
                error.add_note(f'Cleanup phase: {phase}')
                errors.append(error)
    if errors:
        raise ExceptionGroup('Desktop cleanup failed', errors)


def scrub_text(text, secret):
    variants = {secret, json.dumps(secret, ensure_ascii=True)[1:-1], json.dumps(secret, ensure_ascii=False)[1:-1]}
    for value in sorted(variants, key=len, reverse=True):
        text = text.replace(value, '[REDACTED]')
    return text


def scrub_json(value, secret):
    if isinstance(value, str):
        return value.replace(secret, '[REDACTED]')
    if isinstance(value, list):
        return [scrub_json(item, secret) for item in value]
    if isinstance(value, dict):
        return {scrub_json(key, secret): scrub_json(item, secret) for key, item in value.items()}
    return value


def scrub_file(path, secret):
    source = path.read_text(errors='replace')
    if secret not in source and '\\' not in source:
        return False
    try:
        value = json.loads(source)
        clean = scrub_json(value, secret)
        if value == clean:
            return False
        replacement = json.dumps(clean, ensure_ascii=False, indent=2)
    except ValueError:
        replacement = scrub_text(source, secret)
        if replacement == source:
            return False
    path.write_text(replacement)
    return True


def name_surrogate(info):
    # IsReparseTagNameSurrogate from winnt.h also covers WSL links.
    return bool(getattr(info, 'st_reparse_tag', 0) & 0x20000000)


def private_file(info):
    return stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and not name_surrogate(info)


def redact_evidence(directory, secret, failure=None):
    """Scrub regular evidence without descending into linked directories."""
    if not secret:
        return
    leaked = linked = False
    pending = [directory]
    while pending:
        with os.scandir(pending.pop()) as entries:
            for entry in entries:
                if entry.is_symlink() or (
                    os.name == 'nt' and name_surrogate(entry.stat(follow_symlinks=False))
                ):
                    linked = True
                elif entry.is_dir(follow_symlinks=False):
                    pending.append(entry.path)
                elif entry.name.endswith(('.json', '.txt', '.log', '.html')):
                    path = Path(entry.path)
                    if private_file(path.lstat()):
                        leaked |= scrub_file(path, secret)
                    else:
                        linked = True
    if leaked or linked:
        notes = []
        if leaked:
            notes.append('Live evidence contained a credential and was redacted')
        if linked:
            notes.append('Evidence contains a symlink, junction, hard link or special file. It was left untouched')
        message = '. '.join(notes)
        if failure is None:
            raise RuntimeError(message)
        failure.add_note(message)


def record_failure(directory, phase, error, daemon, webdriver, secret=None):
    def redact(text):
        return scrub_text(text, secret) if secret else text

    failure = {
        'phase': phase,
        'error': redact(str(error)),
        'daemonExitCode': daemon.poll() if daemon else None,
        'webdriverExitCode': webdriver.poll() if webdriver else None,
    }
    text = json.dumps(failure, ensure_ascii=False, indent=2)
    try:
        with (directory / 'failure.json').open('x', encoding='utf-8') as report:
            report.write(text)
    except FileExistsError:
        error.add_note('Skipped existing failure.json')
    print(text, file=sys.stderr)
    for name in ('daemon.log', 'webdriver.log'):
        path = directory / name
        try:
            info = path.lstat()
        except FileNotFoundError:
            continue
        if private_file(info):
            with path.open('rb') as evidence:
                evidence.seek(max(0, info.st_size - 65536))
                tail = evidence.read(65536).decode('utf-8', errors='replace')
            print(f'{name} (bounded tail):\n{redact(tail)}', file=sys.stderr)
