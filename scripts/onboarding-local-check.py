#!/usr/bin/env python3
"""Read-only parity and isolation assertions against an active local onboarding session."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import urllib.parse
import urllib.request

session = Path(sys.argv[1]).resolve()
assert session.name == 'session.json' and session.is_relative_to(Path(tempfile.gettempdir()).resolve())
m = json.loads(session.read_text())
origin = m['url'].split('/?')[0]
token = urllib.parse.parse_qs(urllib.parse.urlsplit(m['url']).query)['token'][0]
for url in (origin, m['backend'], m['rpc']):
    assert urllib.parse.urlsplit(url).hostname == '127.0.0.1'


def call(path, body=None):
    req = urllib.request.Request(origin + path, data=None if body is None else json.dumps(body).encode(),
        headers={'Authorization': 'Bearer ' + token, 'Content-Type': 'application/json', 'User-Agent': 'orbit-local-test/1'})
    with urllib.request.urlopen(req, timeout=90) as response:
        return json.load(response)


info = call('/__test/info')
assert info['chain_id'] == m['chain_id']
status = call('/api/console/get_onboarding_status', {'chain': m['chain']})
cli = subprocess.run([m['binary'], 'call', 'get_onboarding_status', '--chain', m['chain']],
    env=m['environment'], capture_output=True, text=True, timeout=120, check=True)
cli_status = json.loads(cli.stdout)
for field in ('current', 'current_stage_id', 'networks', 'quick_setup'):
    if field == 'current_stage_id':
        assert (field in status) == (field in cli_status), f'Parity mismatch: {field} presence'
        assert status.get(field) == cli_status.get(field), f'Parity mismatch: {field}'
    else:
        assert field in status and field in cli_status, f'Missing parity field {field}'
        assert status[field] == cli_status[field], f'Parity mismatch: {field}'
state = Path(m['state'])
config = (state / 'config/orbit/config.toml').read_text()
rpc_section = config.split('[rpc_urls]', 1)[1].split('\n[', 1)[0]
assert m['rpc'] in rpc_section and 'https://' not in rpc_section, 'Unexpected live fallback'
rail = call('/api/onboarding/rail?chain=' + m['chain'])
assert rail['chain'] == m['chain']
receipts = {}
for name in ('safe_deployed', 'module_deployed'):
    path = state / 'state/quick-setup' / m['chain'] / (name + '.json')
    if path.exists():
        receipt = json.loads(path.read_text())
        address = receipt['actual']
        req = urllib.request.Request(m['rpc'], data=json.dumps({'jsonrpc':'2.0','id':1,'method':'eth_getCode','params':[address,'latest']}).encode(),headers={'Content-Type':'application/json'})
        code = json.load(urllib.request.urlopen(req))['result']
        assert code != '0x'
        receipts[name] = {'address': address, 'code_bytes': (len(code)-2)//2, 'detail': receipt['detail']}
report = {'chain': m['chain'], 'fork_block': m['fork_block'], 'parity_fields': ['current','current_stage_id','networks','quick_setup'],
          'localhost_only_rpc': True, 'receipts': receipts, 'upstream_reads': info['upstream_reads'],
          'rail_current': rail.get('rail', {}).get('current_stage_id'),
          'safe_service_mocked': bool(m.get('safe_service_mocked')),
          'local_curator': m.get('local_curator'),
          'limits': ['No production service verification', 'No live broadcasts', 'No HyperCore settlement assertion']}
(state / 'checks.json').write_text(json.dumps(report, indent=2))
print(json.dumps(report, indent=2))
