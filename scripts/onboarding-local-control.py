#!/usr/bin/env python3
"""Control a disposable browser harness without exposing its bearer in argv."""
import argparse
import json
from pathlib import Path
import tempfile
import urllib.parse
import urllib.request

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('session', type=Path)
parser.add_argument('action', choices=('restart-backend', 'fail-rail', 'restore-rail', 'fail-catalog', 'restore-actions'))
args = parser.parse_args()
source = args.session.resolve()
if source.name != 'session.json' or not source.is_relative_to(Path(tempfile.gettempdir()).resolve()):
    parser.error('A disposable harness session is required.')
session = json.loads(source.read_text())
url = urllib.parse.urlsplit(session['url'])
if url.hostname != '127.0.0.1':
    parser.error('Only the localhost harness may be controlled.')
actions = {
    'restart-backend': ('restart-backend', {}),
    'fail-rail': ('fail-rail', {'enabled': True}),
    'restore-rail': ('fail-rail', {'enabled': False}),
    'fail-catalog': ('fail-action', {'action': 'list_packages'}),
    'restore-actions': ('fail-action', {'action': None}),
}
endpoint, body = actions[args.action]
token = urllib.parse.parse_qs(url.query)['token'][0]
request = urllib.request.Request(f'{url.scheme}://{url.netloc}/__test/{endpoint}', data=json.dumps(body).encode(), headers={'Content-Type': 'application/json', 'Authorization': 'Bearer ' + token})
with urllib.request.urlopen(request, timeout=15) as response:
    print(response.read().decode())
