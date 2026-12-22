#!/usr/bin/env python3
"""Exercise onboarding guidance from a release archive in isolated offline state.

No owner server, browser, real credential, RPC or host configuration is used.
Permission-denial branches are reviewed as guidance; this does not simulate
or claim certification against a host's private permission classifier.
"""
import json
import os
import pathlib
import re
import select
import subprocess
import sys
import tempfile


def check(condition, message):
    if not condition:
        raise SystemExit('guidance guard: ' + message)


def main():
    with tempfile.TemporaryDirectory(prefix='orbit-guidance-') as tmp:
        root = pathlib.Path(tmp)
        package = root / 'package'
        package.mkdir()
        target = pathlib.Path(sys.argv[1]).resolve()
        if target.is_dir():
            package = target
        else:
            subprocess.run(['tar', '-xJf', str(target), '-C', str(package)], check=True)
        binary = package / 'orbit-mcp'
        if not binary.exists():
            binary = package / 'orbit-mcp-readonly'
        env = dict(os.environ, HOME=str(root), XDG_CONFIG_HOME=str(root/'xdg'),
                   ORBIT_STATE_DIR=str(root/'state'), HTTP_PROXY='http://127.0.0.1:1',
                   HTTPS_PROXY='http://127.0.0.1:1', ALL_PROXY='http://127.0.0.1:1',
                   NO_PROXY='127.0.0.1,localhost')
        # Inherited test/developer configuration must not override the fixture.
        env = {k: v for k, v in env.items() if not k.startswith('ORBIT__')}
        env.pop('ORBIT_ONBOARDING_CAPABILITIES', None)
        (root/'state').mkdir()
        # The fixture install already has an early-access code recorded.
        (root/'state'/'access-code.json').write_text('{"code": "ORB-TEST-0000", "asked_by_curator": false, "recorded_unix": 0}')
        # Orbit's Terms are already accepted (the shared smoke seed).
        (root/'state'/'terms-acceptance.json').write_text(
            (pathlib.Path(__file__).resolve().parent/'smoke-terms-acceptance.json').read_text())
        config = root/'xdg/orbit'
        config.mkdir(parents=True)
        (config/'config.toml').write_text(f'''[mcp]
position_index_db = "{root}/index.db"
audit_log = "{root}/audit.jsonl"
[owner]
bind = "localhost"
port = 1
token_file = "{root}/missing-owner-token"
[fork]
probe = "off"
[rpc_urls]
mainnet = "http://127.0.0.1:1"
[safes.mainnet]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000000"
module = "0x0000000000000000000000000000000000000000"
default_context = true
''')

        def run(*args):
            proc = subprocess.run([str(binary), *args], env=env, text=True,
                                  capture_output=True, timeout=40)
            # Never include raw command outputs in failure reports.
            check(not re.search(r'https?://\S*[?&]token=', proc.stdout + proc.stderr),
                  'a command exposed a bearer URL')
            return proc

        ver = run('--version')
        check(ver.returncode == 0, 'packaged binary did not run')
        version = re.search(r'\b\d+\.\d+\.\d+(?:-[\w.-]+)?', ver.stdout).group()
        skill = (package/'share/skills/orbit-onboarding/SKILL.md').read_text()
        check(re.search(r'^ *version: ' + re.escape(version) + r'$', skill, re.M),
              'bundled onboarding skill version differs from binary')
        check('status wins' not in skill.lower(), 'skill contains a contradiction escape hatch')
        check('Keep its bearer out of public/shared output and captured logs.' in skill,
              'skill lacks private browser bearer handling guidance')
        check('permission denial' in skill, 'skill lacks denied-host guidance')
        # Read the actual MCP initialize response: CLI guidance alone cannot
        # catch stale instructions delivered to every newly connected agent.
        handshake_env = dict(env, ORBIT_ONBOARDING_CAPABILITIES=json.dumps({
            'owner_browser': 'unavailable',
            'reason': 'Offline MCP initialize fixture; no owner endpoint',
            'secure_file_download': False,
        }))
        server = subprocess.Popen([str(binary)], env=handshake_env, text=True,
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL)
        try:
            request = {'jsonrpc': '2.0', 'id': 1, 'method': 'initialize', 'params': {
                'protocolVersion': '2024-11-05', 'capabilities': {},
                'clientInfo': {'name': 'guidance-guard', 'version': '1'}}}
            server.stdin.write(json.dumps(request) + '\n')
            server.stdin.flush()
            check(select.select([server.stdout], [], [], 40)[0],
                  'MCP initialize did not answer')
            response = json.loads(server.stdout.readline())
            check(response.get('id') == 1 and 'result' in response,
                  'MCP initialize failed')
            instructions = response['result'].get('instructions', '')
            if '[read-only]' in ver.stdout:
                check('no signing capability is compiled in' in instructions,
                      'read-only startup instructions lost the signing boundary')
            else:
                for phrase in ('get_onboarding_status', 'setup_requirements',
                               'proposal_transports', 'complete explicit package selection',
                               'owner_export', 'verified on-chain state',
                               'Keep keys and bearer URLs out of chat and logs'):
                    check(phrase in instructions, 'MCP startup instructions lack ' + phrase)
                for stale in ('First sitting installs', 'dialectic/basic-ops-subscribe',
                              'wait while Orbit polls tx-service', 'a later sitting'):
                    check(stale not in instructions,
                          'MCP startup instructions impose a stale universal workflow')
            if '[read-only]' not in ver.stdout:
                server.stdin.write(json.dumps({'jsonrpc': '2.0', 'method': 'notifications/initialized'}) + '\n')
                server.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': 2, 'method': 'tools/list', 'params': {}}) + '\n')
                server.stdin.flush()
                # The server announces notifications/tools/list_changed after initialized; take the answer whose id is 2.
                listed = {}
                for _ in range(10):
                    check(select.select([server.stdout], [], [], 40)[0], 'MCP tool schemas did not answer')
                    listed = json.loads(server.stdout.readline())
                    if 'id' in listed:
                        break
                check(listed.get('id') == 2 and 'result' in listed, 'MCP tool schemas failed')
                tool_map = {tool['name']: tool for tool in listed['result']['tools']}
                surface = json.dumps(tool_map['record_onboarding_surface'])
                for stale in ('only with supported human browser access', 'Cannot override a host',
                              'streamed desktop is not user browser access'):
                    check(stale not in surface, 'generated surface schema imposes browser eligibility')
                install = tool_map['install_package']['description']
                check('1.00 USDC limit' not in install and 'ZERO consent prompts' not in install,
                      'generated install guidance advertises obsolete payment or consent')
                # The package-access key is free, so install asks no approval of its own.
                check('Subscription payments remain a separate quoted choice' in install,
                      'generated install guidance lost spend consent')
        finally:
            server.terminate()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()
        if '[read-only]' in ver.stdout:
            result = run('owner-serve')
            check(result.returncode != 0, 'read-only artifact unexpectedly serves write UI')
            # A read-only build never points the agent at a tool it does not have.
            wizard = run('record_onboarding_surface', '--surface', 'wizard')
            check(wizard.returncode == 0, 'read-only wizard selection failed')
            check('open_owner_wizard' not in wizard.stdout,
                  'read-only wizard selection names a tool this build lacks')
            check('surface=chat' in wizard.stdout,
                  'read-only wizard selection lacks the chat hand-over')
            print('guidance guard: read-only archive version, skill and refusal passed')
            return

        unknown = run('record_onboarding_surface', '--surface', 'wizard')
        check(unknown.returncode == 0, 'unknown browser access discarded the requested wizard preference')
        env['ORBIT_ONBOARDING_CAPABILITIES'] = json.dumps({
            'owner_browser': 'local', 'reason': 'Explicit local-browser test fixture',
        })
        missing = run('owner-url', '--wait=0')
        check(missing.returncode != 0, 'missing server/token unexpectedly reported ready')
        guidance = missing.stdout + missing.stderr
        for phrase in ('configured read-write MCP host', 'foreground', 'process lock',
                       'private browser path', 'host policy denies', 'Chat setup does not require'):
            check(phrase in guidance, 'missing-page output lacks ' + phrase)
        check('IN THE BACKGROUND' not in guidance, 'missing-page output orders detached startup')
        for surface in ('wizard', 'chat'):
            response = run('record_onboarding_surface', '--surface', surface)
            check(response.returncode == 0, surface + ' selection failed')
            if surface == 'wizard':
                # The wizard hand-over is the open_owner_wizard call, never a terminal command.
                check('open_owner_wizard' in response.stdout,
                      'wizard selection lacks the open_owner_wizard hand-over')
                check('owner-url' not in response.stdout,
                      'wizard selection asks for a terminal command')
                check('host policy denies' in response.stdout, 'wizard lacks denied-host fallback')
                status = run('get_onboarding_status')
                check(status.returncode == 0, 'wizard status failed')
                check('open_owner_wizard' in status.stdout,
                      'wizard status lost the selected surface guidance')
            else:
                next_action = json.loads(response.stdout)['next']
                # A fresh Orbit starts on Base; choosing chat records it in the same call, explains once, never asks.
                check('Initial setup runs on Base' in next_action and 'do not ask which network' in next_action
                      and 'record_onboarding_surface' not in next_action
                      and json.loads(response.stdout)['chain'] == 'base',
                      'chat must explain the Base-only first setup and record it without a question')
                check('Choose your initial network' not in next_action, 'chat must not ask for the initial network')
                for supported in ('Ethereum (mainnet)', 'Base', 'HyperEVM'):
                    check(supported in next_action, 'chat must name every supported network: ' + supported)
                for excluded in ('optimism', 'robinhood', 'coming soon', 'existing safe only'):
                    check(excluded not in next_action.lower(), 'unsupported initial choice: ' + excluded)
                status = run('get_onboarding_status')
                check(status.returncode == 0, 'chat status failed')
                body = json.loads(status.stdout)
                check(body['initial_chain'] == 'base' and body['current'] not in ('surface', 'initial_chain')
                      and 'which network' not in body['next'],
                      'chat must continue setup on the recorded network')
                networks = body['networks']
                base = next(n for n in networks if n['chain'] == 'base')
                check(base['initial_setup_available'] is True and base['initial_setup_note'] is None,
                      'Base must be the available first network')
                for later in ('mainnet', 'hyperevm'):
                    row = next(n for n in networks if n['chain'] == later)
                    check(row['initial_setup_available'] is False and 'can be added after onboarding' in (row['initial_setup_note'] or ''),
                          later + ' must carry the add-later note')
                for retired in ('robinhood', 'optimism'):
                    row = next(n for n in networks if n['chain'] == retired)
                    check(row['setup_retired'] is True and row['existing_safe_manage'] is True
                          and row['new_setup_available'] is False and row['initial_setup_available'] is False
                          and 'not available in this release' in row['note'],
                          retired + ' must stay a read-only Manage row and leave every setup surface')
                hyper = next(n for n in networks if n['chain'] == 'hyperevm')
                check(hyper['quick_setup'] and hyper['requires_setup_plan'],
                      'HyperEVM must require an explicit new-Safe plan')
                # safe_service may be offered beside owner_export; owner_export must stay available
                # and the live factory check must still be named.
                check('owner_export' in hyper['proposal_transports'] and
                      'configured network connection' in hyper['setup_requirements'],
                      'HyperEVM must retain owner export and live factory checks')
        check(run('record_onboarding_surface', '--surface', 'wizard').returncode == 0,
              'local fixture could not save wizard choice')
        env['ORBIT_ONBOARDING_CAPABILITIES'] = json.dumps({
            'owner_browser': 'unavailable', 'reason': 'Managed host with no user browser path',
            'secure_file_download': False,
        })
        check(run('record_onboarding_surface', '--surface', 'wizard').returncode == 0,
              'managed host discarded requested wizard preference')
        status = run('get_onboarding_status')
        check(status.returncode == 0 and json.loads(status.stdout)['onboarding_surface'] == 'wizard',
              'managed host silently replaced the requested wizard preference')
        check(json.loads(status.stdout)['onboarding_access']['wizard_available'],
              'managed host incorrectly gated wizard eligibility')
        missing = run('owner-url', '--wait=0')
        check(missing.returncode != 0 and not missing.stdout,
              'missing endpoint falsely reported ready')
        check('unavailable on this host' not in missing.stderr,
              'host label replaced real endpoint readiness')
        token_path = root/'missing-owner-token'
        if token_path.exists():
            check(token_path.stat().st_mode & 0o077 == 0,
                  'MCP startup created a non-private owner token')
        print('guidance guard: read-write archive version, missing-page, wizard/chat, host capabilities and denial guidance passed')


if __name__ == '__main__':
    main()
