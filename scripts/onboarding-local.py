#!/usr/bin/env python3
"""Real owner UI and Rust backend over an isolated, read-through Anvil fork."""
import argparse
import json
import queue
import os
from pathlib import Path
import re
import shutil
import signal
import socket
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ROOT = Path(__file__).resolve().parents[1]
NETWORKS = {
    'base': (8453, 'https://base-rpc.publicnode.com'),
    'mainnet': (1, 'https://ethereum-rpc.publicnode.com'),
    'optimism': (10, 'https://mainnet.optimism.io'),
    'hyperevm': (999, 'https://rpc.hyperliquid.xyz/evm'),
    'robinhood': (4663, 'https://rpc.mainnet.chain.robinhood.com'),
}
READ_METHODS = frozenset('eth_chainId eth_blockNumber eth_getBlockByNumber eth_getBlockByHash eth_getCode eth_getStorageAt eth_getBalance eth_getTransactionCount eth_call eth_getLogs eth_getTransactionByHash eth_getTransactionReceipt eth_getBlockReceipts eth_gasPrice eth_maxPriorityFeePerGas eth_feeHistory net_version web3_clientVersion eth_getProof'.split())
ACTIONS = frozenset('get_perp_permissions search_perp_markets save_perp_markets skip_perp_markets select_setup_packages get_gas_top_up save_gas_top_up_draft skip_gas_top_up get_erc20_allowlist save_erc20_allowlist skip_erc20_allowlist get_first_action finalize_root_update compose_root health_check list_actions list_safes present_subscription_quote get_onboarding_status create_operator_keystore record_onboarding_surface record_rpc_profile record_quick_setup_inputs run_quick_setup configure_safe get_billing_status list_packages list_owner_targets list_executions list_operations get_history generate_onboarding_batch propose_onboarding_batch verify_setup'.split())

WORKING_KIT_ACTIONS = frozenset('get_balances get_portfolio get_swap_quote simulate_action execute_action record_working_kit_step fund_guardian prepare_watchdog'.split())

def request(url, body=None, headers=None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(url, data=data, headers={'Content-Type': 'application/json', 'User-Agent': 'orbit-local-test/1', **(headers or {})})
    with urllib.request.urlopen(req, timeout=45) as response:
        return json.load(response)


def rpc(url, method, params=None):
    result = request(url, {'jsonrpc': '2.0', 'id': 1, 'method': method, 'params': params or []})
    if 'error' in result:
        raise RuntimeError(str(result['error']))
    return result['result']


def port():
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        return sock.getsockname()[1]


def start_server(handler):
    server = ThreadingHTTPServer(('127.0.0.1', 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, f'http://127.0.0.1:{server.server_port}'


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, data, status=200, content_type='application/json'):
        payload = data if isinstance(data, bytes) else json.dumps(data).encode()
        self.send_response(status)
        self.send_header('Content-Type', content_type)
        self.send_header('Content-Length', str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--mcp-control', action='store_true', help='TEST ONLY: real persistent MCP stdio backend with token-protected local tool control')
    parser.add_argument('--deterministic-clock', action='store_true', help='TEST ONLY: owned Anvil block timestamps advance one second per block, preserving pinned oracle freshness')
    parser.add_argument('--working-kit', action='store_true', help='TEST ONLY: enable post-setup MCP actions on the verified isolated Anvil')
    parser.add_argument('--chain', choices=NETWORKS, default='base')
    parser.add_argument('--fork-block', type=int)
    parser.add_argument('--binary', default=str(ROOT / 'target/debug/orbit-mcp'))
    parser.add_argument('--anvil', default=shutil.which('anvil'))
    parser.add_argument('--attach-session', type=Path, help='Clone disposable state and reuse its still-running local Anvil')
    parser.add_argument('--fresh-profile', action='store_true', help='With --attach-session, reuse only the disposable fork; start with no keys, receipts, credentials or packages')
    parser.add_argument('--additional-session', type=Path, help='Allow one other running disposable Anvil session for the Add a chain browser test')
    parser.add_argument('--fresh-catalog-state', action='store_true', help='Explicit new local curator test: omit cloned package/credential records')
    parser.add_argument('--mock-safe-service', action='store_true', help='TEST ONLY: simulate indexing/proposer storage, never external registration')
    parser.add_argument('--local-billing', action='store_true', help='Allow explicit subscription collection against the isolated local curator')
    parser.add_argument('--local-curator', help='Explicit loopback curator for real local x402 test settlement')
    parser.add_argument('--local-curator-pin', help='Independent public signer address of the locally signed fixture')
    parser.add_argument('--package-acceptance', action='store_true', help='Allow Borrow/BTC Yield/USD Yield local package installation tests')
    parser.add_argument('--rpc-budget', type=int, default=3000)
    args = parser.parse_args()
    if (not args.anvil and not args.attach_session) or not Path(args.binary).is_file():
        parser.error('Install anvil and run cargo build --bin orbit-mcp (or pass --anvil / --binary).')
    attached = None
    if args.attach_session:
        source = args.attach_session.resolve()
        if source.name != 'session.json' or not source.is_relative_to(Path(tempfile.gettempdir()).resolve()):
            parser.error('Only a disposable harness session under the system temporary directory may be attached.')
        attached = json.loads(source.read_text())
        args.chain = attached['chain']
        args.anvil = args.anvil or attached.get('anvil')
        if urllib.parse.urlsplit(attached['rpc']).hostname != '127.0.0.1':
            parser.error('Attached RPC must be loopback.')
    extra_session = None
    if args.additional_session:
        source = args.additional_session.resolve()
        if source.name != 'session.json' or not source.is_relative_to(Path(tempfile.gettempdir()).resolve()):
            parser.error('Additional session must be a disposable harness session.')
        extra_session = json.loads(source.read_text())
        if urllib.parse.urlsplit(extra_session['rpc']).hostname != '127.0.0.1':
            parser.error('Additional RPC must be loopback.')
        if int(rpc(extra_session['rpc'], 'eth_chainId'), 16) != extra_session['chain_id'] or 'anvil' not in rpc(extra_session['rpc'], 'web3_clientVersion').lower():
            parser.error('Additional session must be its declared Anvil chain.')
    if args.fresh_catalog_state and (not attached or not args.local_curator or args.local_curator == attached.get('local_curator')):
        parser.error('Fresh catalog state requires an attached session and a different explicit local curator.')
    if args.fresh_profile and not attached:
        parser.error('--fresh-profile requires an existing disposable fork session.')
    if args.local_curator and urllib.parse.urlsplit(args.local_curator).hostname not in ('127.0.0.1', 'localhost', '::1'):
        parser.error('Local test curator must be loopback.')
    if args.local_curator_pin and (not args.local_curator or not re.fullmatch(r'0x[0-9a-fA-F]{40}', args.local_curator_pin)):
        parser.error('A local curator and its valid public signer address are required.')
    if args.local_billing and (not args.local_curator or args.chain != 'base'):
        parser.error('Local billing requires an explicit local curator and Base Anvil.')
    if args.package_acceptance and not args.local_curator:
        parser.error('Package acceptance requires an explicit local curator.')
    chain_id, default_rpc = NETWORKS[args.chain]
    upstream = os.environ.get('ORBIT_TEST_FORK_RPC', default_rpc)
    if urllib.parse.urlparse(upstream).scheme != 'https':
        parser.error('ORBIT_TEST_FORK_RPC must be an HTTPS read-only upstream.')
    state = Path(tempfile.mkdtemp(prefix='orbit-browser-e2e-')).resolve()
    os.chmod(state, 0o700)
    count = 0
    lock = threading.Lock()

    class Upstream(Handler):
        def do_POST(self):
            nonlocal count
            try:
                body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                calls = body if isinstance(body, list) else [body]
                if not all(c.get('method') in READ_METHODS for c in calls):
                    return self.reply({'error': 'Upstream writes/signatures are forbidden'}, 403)
                with lock:
                    count += len(calls)
                    if count > args.rpc_budget:
                        return self.reply({'error': 'Read budget exhausted; restart explicitly'}, 429)
                self.reply(request(upstream, body))
            except Exception:
                self.reply({'error': 'Upstream read failed; inspect endpoint access'}, 502)

    gateway, gateway_url = start_server(Upstream)
    if not attached and int(rpc(gateway_url, 'eth_chainId'), 16) != chain_id:
        raise RuntimeError('Upstream chain mismatch')
    block = attached['fork_block'] if attached else args.fork_block or int(rpc(gateway_url, 'eth_blockNumber'), 16)
    anvil_port, backend_port = port(), port()
    local_rpc = attached['rpc'] if attached else f'http://127.0.0.1:{anvil_port}'
    backend = f'http://127.0.0.1:{backend_port}'
    children = []
    servers = [gateway]
    env = {k: os.environ[k] for k in ('PATH', 'TMPDIR', 'SystemRoot') if k in os.environ}
    env.update(HOME=str(state / 'home'), XDG_CONFIG_HOME=str(state / 'config'),
               ORBIT_STATE_DIR=str(state / 'state'), ORBIT_TX_SERVICE_URL=backend + '/disabled-tx-service')
    for directory in ('home', 'config/orbit', 'state', 'packages'):
        (state / directory).mkdir(parents=True, exist_ok=True)
    # The install already has an early-access code recorded.
    access_code = state / 'state' / 'access-code.json'
    if not access_code.exists():
        access_code.write_text('{"code": "ORB-TEST-0000", "asked_by_curator": false, "recorded_unix": 0}')
    cfg = state / 'config/orbit/config.toml'
    catalog = state / 'catalog.json'
    catalog.write_text(json.dumps({'schema_version': '1', 'packages': []}))
    cfg.write_text(f'''[mcp]
position_index_db = "{state}/positions.db"
audit_log = "{state}/audit.jsonl"
[rpc_urls]
{args.chain} = "{local_rpc}"
[owner]
port = {backend_port}
bind = "localhost"
[packages]
catalog_url = "{catalog}"
dir = "{state}/packages"
[safes.local-test]
chain = "{args.chain}"
safe = "0x0000000000000000000000000000000000000000"
module = "0x0000000000000000000000000000000000000000"
default_context = true
''')
    if attached and not args.fresh_profile:
        previous = Path(attached['state'])
        shutil.copytree(previous / 'state', state / 'state', dirs_exist_ok=True)
        if not args.fresh_catalog_state:
            for directory in ('packages', 'credentials'):
                if (previous / directory).exists():
                    shutil.copytree(previous / directory, state / directory, dirs_exist_ok=True)
        for lockfile in (state / 'state').glob('*.lock'):
            lockfile.unlink()
        copied = (previous / 'config/orbit/config.toml').read_text().replace(str(previous), str(state))
        copied = re.sub(r'(?m)^port = \d+$', f'port = {backend_port}', copied)
        cfg.write_text(copied)
    if args.local_curator:
        env['ORBIT_TEST_CURATOR_URL'] = args.local_curator
        catalog_endpoint = args.local_curator.rstrip('/') + '/v1/catalog' if attached and not args.fresh_catalog_state and not args.fresh_profile else 'https://github.com/local-test/catalog.json'
        cfg.write_text(re.sub(r'(?m)^catalog_url = .*$', 'catalog_url = ' + json.dumps(catalog_endpoint), cfg.read_text()))
        if args.local_curator_pin:
            cfg.write_text(cfg.read_text() + '\n[packages.trusted_curators]\ndialectic = ' + json.dumps(args.local_curator_pin) + '\n')
    if args.anvil and '[fork]' not in cfg.read_text():
        cfg.write_text(cfg.read_text() + f'\n[fork]\nanvil_path = {json.dumps(str(Path(args.anvil).resolve()))}\n')
    os.chmod(cfg, 0o600)

    def spawn(command, name):
        log = open(state / f'{name}.log', 'wb')
        child = subprocess.Popen(command, env=env, stdout=log, stderr=subprocess.STDOUT)
        children.append(child)
        return child

    mcp_replies = queue.Queue()
    mcp_lock = threading.Lock()
    mcp_sequence = 0
    mcp_child = None
    def mcp_request(method, params):
        nonlocal mcp_sequence
        with mcp_lock:
            mcp_sequence += 1
            ident = mcp_sequence
            mcp_child.stdin.write(json.dumps({'jsonrpc':'2.0','id':ident,'method':method,'params':params}) + '\n')
            mcp_child.stdin.flush()
            while True:
                reply = mcp_replies.get(timeout=240)
                if reply.get('id') == ident:
                    return reply
    def spawn_backend():
        nonlocal mcp_child
        if not args.mcp_control:
            return spawn([args.binary, 'owner-serve'], 'backend')
        log = open(state / 'backend.log', 'a')
        mcp_child = subprocess.Popen([args.binary], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log, text=True, bufsize=1)
        children.append(mcp_child)
        def read_protocol(child):
            for line in child.stdout:
                mcp_replies.put(json.loads(line))
        threading.Thread(target=read_protocol, args=(mcp_child,), daemon=True).start()
        response = mcp_request('initialize', {'protocolVersion':'2024-11-05','capabilities':{},'clientInfo':{'name':'local-chat-acceptance','version':'1'}})
        if 'error' in response:
            raise RuntimeError('MCP initialization failed')
        mcp_child.stdin.write(json.dumps({'jsonrpc':'2.0','method':'notifications/initialized'})+'\n')
        mcp_child.stdin.flush()
        return mcp_child

    def assert_local():
        assert int(rpc(local_rpc, 'eth_chainId'), 16) == chain_id
        assert 'anvil' in rpc(local_rpc, 'web3_clientVersion').lower()

    try:
        if not attached:
            spawn([args.anvil, '--host', '127.0.0.1', '--port', str(anvil_port), '--fork-url', gateway_url,
               '--fork-block-number', str(block), '--chain-id', str(chain_id), '--state', str(state / 'anvil-state.json'), '--silent'], 'anvil')
        for _ in range(120):
            try:
                assert_local()
                break
            except Exception:
                if children and children[0].poll() is not None:
                    raise RuntimeError(f'Anvil exited; see {state}/anvil.log')
                time.sleep(.5)
        else:
            raise RuntimeError('Anvil did not start within 60 seconds')
        if args.deterministic_clock:
            if attached:
                raise RuntimeError('Deterministic clock requires an owned fresh fork')
            rpc(local_rpc, 'anvil_setBlockTimestampInterval', [1])
        service_state = {'mode': 'accept', 'delegates': [], 'proposals': []}
        if attached and not args.fresh_profile and (Path(attached['state']) / 'safe-service-evidence.json').exists():
            service_state = json.loads((Path(attached['state']) / 'safe-service-evidence.json').read_text())
            (state / 'safe-service-evidence.json').write_text(json.dumps(service_state, indent=2))
        class SafeService(Handler):
            def do_GET(self):
                assert_local()
                path = urllib.parse.urlsplit(self.path).path
                if service_state['mode'] == 'unindexed':
                    return self.reply({'detail': 'TEST ONLY: not indexed'}, 404)
                if path.endswith('/delegates/'):
                    q = urllib.parse.parse_qs(urllib.parse.urlsplit(self.path).query)
                    rows = [d for d in service_state['delegates'] if all(d.get(k, '').lower() == v[0].lower() for k, v in q.items() if k in ('safe', 'delegate'))]
                    return self.reply({'count': len(rows), 'results': rows})
                match = re.search(r'/safes/(0x[0-9a-fA-F]{40})/', path)
                if match and rpc(local_rpc, 'eth_getCode', [match[1], 'latest']) != '0x':
                    return self.reply({'address': match[1], 'test_only': True})
                self.reply({'detail': 'TEST ONLY: no local Safe'}, 404)

            def do_POST(self):
                assert_local()
                body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                if service_state['mode'] != 'accept':
                    return self.reply({'detail': 'TEST ONLY: simulated proposer refusal'}, 400)
                if self.path.endswith('/delegates/'):
                    if not all(re.fullmatch(r'0x[0-9a-fA-F]{40}', body.get(k, '')) for k in ('safe', 'delegate', 'delegator')):
                        return self.reply({'detail': 'Malformed delegate'}, 400)
                    service_state['delegates'].append({k: body[k] for k in ('safe', 'delegate', 'delegator')})
                elif self.path.endswith('/multisig-transactions/'):
                    service_state['proposals'].append({'path': self.path, 'body': body})
                else:
                    return self.reply({'detail': 'Unsupported simulated service path'}, 404)
                (state / 'safe-service-evidence.json').write_text(json.dumps(service_state, indent=2))
                self.reply({'test_only': True, 'external_registration_verified': False}, 201)

        if args.mock_safe_service:
            safe_server, safe_url = start_server(SafeService)
            servers.append(safe_server)
            env['ORBIT_TX_SERVICE_URL'] = safe_url
        spawn_backend()
        token_file = state / 'state/owner-token'
        for _ in range(120):
            if token_file.exists():
                try:
                    request(backend + '/api/config', headers={'Authorization': 'Bearer ' + token_file.read_text().strip()})
                    break
                except Exception:
                    pass
            if children[-1].poll() is not None:
                raise RuntimeError(f'Backend exited; see {state}/backend.log')
            time.sleep(.5)
        else:
            raise RuntimeError('Backend did not become ready')
        token = token_file.read_text().strip()
        failures = {'rail': False, 'action': None}
        restart = threading.Event()

        class Owner(Handler):
            def do_GET(self):
                self.forward()

            def do_POST(self):
                self.forward()

            def forward(self):
                try:
                    path = urllib.parse.urlsplit(self.path).path
                    raw = self.rfile.read(int(self.headers.get('Content-Length', 0)))
                    body = json.loads(raw) if raw else {}
                    allowed_packages = {'dialectic/tokenized-stocks', 'dialectic/starter-kit', 'dialectic/basic-ops', 'dialectic/basic-ops-subscribe', 'dialectic/gas-top-up', 'dialectic/erc20-transfers'}
                    if args.package_acceptance:
                        allowed_packages |= {'dialectic/borrow', 'dialectic/btc-yield', 'dialectic/usd-yield', 'dialectic/hyperliquid-perps'}
                    mcp_actions = ACTIONS | (WORKING_KIT_ACTIONS if args.working_kit else set()) | ({'get_package', 'install_package'} if args.local_curator else set())
                    if path == '/__test/mcp-list':
                        if not args.mcp_control or self.headers.get('Authorization') != 'Bearer ' + token:
                            return self.reply({'error':'Explicit MCP test mode and local token required'},403)
                        if set(body) - {'cursor'}:
                            return self.reply({'error':'Only optional tools/list cursor is accepted'},400)
                        reply = mcp_request('tools/list',body)
                        if 'result' in reply:
                            reply['result']['tools'] = [t for t in reply['result'].get('tools', []) if t.get('name') in mcp_actions]
                        return self.reply(reply)
                    if path == '/__test/mcp':
                        if not args.mcp_control or self.headers.get('Authorization') != 'Bearer ' + token:
                            return self.reply({'error':'Explicit MCP test mode and local token required'},403)
                        name = body.get('name')
                        arguments = body.get('arguments', {})
                        if name not in mcp_actions or arguments.get('rpc') not in (None,local_rpc) or arguments.get('url') not in (None,local_rpc):
                            return self.reply({'error':'Outside local MCP onboarding scope'},403)
                        if name == 'install_package' and (arguments.get('api_key') or arguments.get('package_id') not in allowed_packages):
                            return self.reply({'error':'Only named test packages and locally stored keys are allowed'},403)
                        for entry in [arguments, *arguments.get('chains', [])]:
                            if entry.get('rpc') not in (None, local_rpc) or entry.get('url') not in (None, local_rpc):
                                return self.reply({'error':'Only the local fork RPC is permitted'},403)
                        if name == 'record_rpc_profile'  and arguments.get('kind') != 'private':
                            return self.reply({'error':'Private local fork required'},403)
                        assert_local()
                        return self.reply(mcp_request('tools/call', {'name':name,'arguments':arguments}))
                    if path == '/__test/info':
                        return self.reply({'chain': args.chain, 'chain_id': chain_id, 'fork_block': block,
                                           'rpc': local_rpc, 'state': str(state), 'upstream_reads': count})
                    if path.startswith('/__test/') and self.headers.get('Authorization') != f'Bearer {token}':
                        return self.reply({'error': 'Local test token required'}, 401)
                    if path == '/__test/restart-backend':
                        restart.set()
                        return self.reply({'restart_requested': True})
                    if path == '/__test/safe-service':
                        if not args.mock_safe_service or body.get('mode') not in ('accept', 'reject', 'unindexed'):
                            return self.reply({'error': 'Explicit mocked Safe service and valid mode required'}, 400)
                        service_state['mode'] = body['mode']
                        return self.reply({'test_only': True, 'mode': service_state['mode']})
                    if path == '/__test/fund':
                        assert_local()
                        address = body.get('address', '')
                        if not re.fullmatch(r'0x[0-9a-fA-F]{40}', address):
                            return self.reply({'error': 'Expected disposable wallet address'}, 400)
                        rpc(local_rpc, 'anvil_setBalance', [address, hex(10**20)])
                        return self.reply({'funded_on_local_fork_only': address})
                    if path == '/__test/fail-rail':
                        failures['rail'] = bool(body.get('enabled'))
                        return self.reply(failures)
                    if path == '/__test/fail-action':
                        action = body.get('action')
                        if action not in (None, 'list_packages', 'get_package', 'install_package', 'get_billing_status', 'present_subscription_quote'):
                            return self.reply({'error': 'Unsupported fault injection action'}, 400)
                        failures['action'] = action
                        return self.reply(failures)
                    if failures['action'] and path == '/api/console/' + failures['action']:
                        return self.reply({'error': 'Injected local transport failure before backend dispatch'}, 503)
                    if path == '/api/onboarding/rail' and failures['rail']:
                        return self.reply({'error': 'Injected local transport failure'}, 503)
                    if self.command == 'POST':
                        allowed_packages = {'dialectic/tokenized-stocks', 'dialectic/starter-kit', 'dialectic/basic-ops', 'dialectic/basic-ops-subscribe', 'dialectic/gas-top-up', 'dialectic/erc20-transfers'}
                        if args.package_acceptance:
                            allowed_packages |= {'dialectic/borrow', 'dialectic/btc-yield', 'dialectic/usd-yield', 'dialectic/hyperliquid-perps'}
                        if path.rsplit('/', 1)[-1] == 'install_package' and (body.get('api_key') or body.get('package_id') not in allowed_packages):
                            return self.reply({'error': 'Only named test packages and locally stored keys are allowed'}, 403)
                        if not path.startswith('/api/console/') or path.rsplit('/', 1)[-1] not in (ACTIONS | ({'get_package', 'install_package'} if args.local_curator else set()) | ({'confirm_subscription', 'check_now'} if args.local_billing else set())):
                            return self.reply({'error': 'Action outside local onboarding test scope'}, 403)
                        if path.endswith('/record_rpc_profile'):
                            if body.get('url') != local_rpc or body.get('kind') != 'private':
                                return self.reply({'error': f'Use private RPC {local_rpc}; public RPC is disabled in this test'}, 403)
                        allowed_rpcs = {args.chain: local_rpc}
                        if extra_session:
                            allowed_rpcs[extra_session['chain']] = extra_session['rpc']
                        for entry in [body, *body.get('chains', [])]:
                            if entry.get('rpc') is not None and entry['rpc'] != allowed_rpcs.get(entry.get('chain', args.chain)):
                                return self.reply({'error': 'RPC must be an explicitly attached harness fork'}, 403)
                            if entry.get('rpc') and extra_session and entry['rpc'] == extra_session['rpc']:
                                if int(rpc(entry['rpc'], 'eth_chainId'), 16) != extra_session['chain_id'] or 'anvil' not in rpc(entry['rpc'], 'web3_clientVersion').lower():
                                    return self.reply({'error': 'Additional Anvil identity changed'}, 403)
                        assert_local()
                    req = urllib.request.Request(backend + self.path, data=raw if self.command == 'POST' else None,
                                                 headers={'Content-Type': 'application/json', 'Authorization': f'Bearer {token}'})
                    try:
                        response = urllib.request.urlopen(req, timeout=180)
                    except urllib.error.HTTPError as error:
                        response = error
                    payload = response.read()
                    content_type = response.headers.get('Content-Type', 'application/json')
                    if 'text/html' in content_type:
                        banner = f'<div style="background:#d3e7ad;color:#172014;padding:8px;text-align:center">LOCAL ANVIL FORK · {args.chain} block {block} · Disposable keys and funds · Production services disabled · Safe service {"SIMULATED" if args.mock_safe_service else "disabled"}</div>'
                        payload = payload.replace(b'<body>', ('<body>' + banner).encode())
                    self.reply(payload, response.status, content_type)
                except Exception as error:
                    self.reply({'error': f'Local harness: {type(error).__name__}'}, 502)

        proxy, proxy_url = start_server(Owner)
        servers.append(proxy)
        manifest = {'url': proxy_url + '/?token=' + token, 'rpc': local_rpc, 'backend': backend,
                    'chain': args.chain, 'chain_id': chain_id, 'fork_block': block, 'state': str(state),
                    'deterministic_clock': args.deterministic_clock, 'mcp_control': args.mcp_control, 'environment': env, 'binary': args.binary, 'safe_service_mocked': args.mock_safe_service, 'attached_session': str(args.attach_session) if attached else None, 'local_curator': args.local_curator, 'anvil': args.anvil, 'fresh_catalog_state': args.fresh_catalog_state, 'local_billing': args.local_billing, 'package_acceptance': args.package_acceptance, 'additional_session': str(args.additional_session) if extra_session else None}
        (state / 'session.json').write_text(json.dumps(manifest, indent=2))
        os.chmod(state / 'session.json', 0o600)
        print(f'LOCAL TEST ONLY: {manifest["url"]}\nPrivate RPC: {local_rpc}\nSession: {state}/session.json', flush=True)
        while children[0].poll() is None:
            if restart.is_set():
                old = children.pop()
                old.terminate()
                old.wait(timeout=10)
                spawn_backend()
                restart.clear()
            elif children[-1].poll() is not None:
                break
            time.sleep(1)
    finally:
        for child in reversed(children):
            child.terminate()
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()
        for server in servers:
            server.shutdown()
        print(f'Stopped owned processes. Disposable evidence retained at {state}; upstream reads: {count}', flush=True)


if __name__ == '__main__':
    signal.signal(signal.SIGTERM, lambda *_: (_ for _ in ()).throw(KeyboardInterrupt()))
    try:
        main()
    except KeyboardInterrupt:
        pass
