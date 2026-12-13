"""One synthetic deflated export for both native document engines."""
from base64 import b64encode
from io import BytesIO
import json
from zipfile import ZIP_DEFLATED, ZipFile


def archive():
    at = '2025-07-15T02:39:27Z'
    row = dict(id='desktop', inserted_at=at, updated_at=at)
    chat = dict(row, title='Desktop archive', messages=[
        dict(id=1, parent_id=None, role='USER', status='FINISHED', inserted_at=at,
             fragments=[dict(type='REQUEST', content='Where was this saved?')]),
        dict(id=2, parent_id=1, role='ASSISTANT', status='FINISHED', inserted_at=at,
             fragments=[dict(type='RESPONSE', content='Imported on the desktop.')]),
    ])
    data = BytesIO()
    with ZipFile(data, 'w', ZIP_DEFLATED) as out:
        out.writestr('manifest.json', json.dumps(dict(export_format_version=3)))
        out.writestr('chat_session_index.json', json.dumps([row]))
        out.writestr('chat_sessions/desktop.json', json.dumps(chat))
    return b64encode(data.getvalue()).decode('ascii')
