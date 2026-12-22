import { execFile } from 'node:child_process';
import { appendFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { rpcRelay, type RpcRelay } from './faults.js';
import { oneAtATime, upstreamProxy, type Door, type UpstreamProxy } from './upstream.js';
import { scrub } from './scrub.js';
import { Mcp } from './mcp.js';
import { freePort, start, stop, until, type Proc } from './procs.js';

export const E2E = resolve(dirname(fileURLToPath(import.meta.url)), '..');
export const REPO = resolve(E2E, '..');

export type Chain = 'base' | 'mainnet' | 'hyperevm';
export const CHAIN_ID: Record<Chain, number> = { base: 8453, mainnet: 1, hyperevm: 999 };
export const CHAIN_OF_ID: Record<number, Chain> = { 8453: 'base', 1: 'mainnet', 999: 'hyperevm' };

/** Anvil's dev account #0: a test key every Foundry install prints. Never a real wallet. */
export const OWNER = '0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266' as const;
export const OWNER_KEY = '0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80' as const;
/** The fixture curator's one accepted access code (tests/fixtures/curator/serve.py --access-code). */
export const ACCESS_CODE = 'ORB-FIXTURE-E2E';

/** Where each fork comes from: the env var, never a URL written in this repo. */
const RPC_VAR: Record<Chain, string> = { base: 'ORBIT_E2E_RPC_BASE', mainnet: 'ORBIT_E2E_RPC_MAINNET', hyperevm: 'ORBIT_E2E_RPC_HYPEREVM' };
/** HyperEVM's own public endpoint is keyless; the other two need an archive-capable provider. */
const RPC_DEFAULT: Partial<Record<Chain, string>> = { hyperevm: 'https://rpc.hyperliquid.xyz/evm' };
/** Optional pinned fork blocks (CI pins them so a night's run is repeatable). */
const BLOCK_VAR: Record<Chain, string> = { base: 'ORBIT_E2E_BLOCK_BASE', mainnet: 'ORBIT_E2E_BLOCK_MAINNET', hyperevm: 'ORBIT_E2E_BLOCK_HYPEREVM' };

export function upstream(chain: Chain): string | undefined {
  return process.env[RPC_VAR[chain]] || RPC_DEFAULT[chain];
}

export function binary(): string {
  return process.env.ORBIT_E2E_BINARY
    || join(process.env.CARGO_TARGET_DIR || join(REPO, 'target'), 'debug', 'orbit-mcp');
}

export function baseAnvil(): string {
  return process.env.ORBIT_E2E_BASE_ANVIL || join(E2E, '.cache/base/share/base-anvil/orbit-base-anvil');
}

/** Why this world can't run here (a skip reason), or null. */
export function missing(chains: Chain[]): string | null {
  for (const c of chains) if (!upstream(c)) return `${RPC_VAR[c]} is not set`;
  if (!existsSync(binary())) return `no orbit-mcp at ${binary()} (build it with --features acceptance-fixtures, or set ORBIT_E2E_BINARY)`;
  if (!existsSync(join(dirname(binary()), "orbit-watchdog"))) return `no orbit-watchdog beside ${binary()} (protection starts it)`;
  if (!existsSync(baseAnvil())) return `no pinned Base Anvil at ${baseAnvil()} (scripts/e2e-onboarding.sh stages it)`;
  return null;
}

export interface Fork {
  chain: Chain; url: string; relay: RpcRelay; door: Door; upstream: UpstreamProxy; proc: Proc; clock: NodeJS.Timeout;
  /** Set once the test chain itself stopped answering (an environment fault, not Orbit's or the page's). */
  fault: string | null;
  /** Called once, with `fault`, when the test chain stops answering. */
  onFault(cb: (fault: string) => void): void;
  stopping: boolean;
}

/**
 * A fork mines only when sent a transaction, so an idle one's head grows old, and Orbit rightly treats an endpoint
 * whose latest block is too old as behind (it won't judge a Safe's owners from it). A live chain's head stays
 * recent: each fork mines an empty block this often, straight on the fork (not through the fault relay).
 */
const FORK_TICK_MS = 15_000;
/**
 * The test chain answers its own reads within this, or the flow ends as an environment fault naming the anvil.
 * Anvil asks its upstream with a short timeout and few retries (below), so a busy upstream makes a read fail
 * rather than hang; a chain silent this long is not coming back within the flow.
 */
const FORK_SILENT_MS = 90_000;
/**
 * Anvil's own upstream patience: per request, and how often it tries again. Bounded (about 2 minutes at worst,
 * not the 9 of 60 s × 8), so upstream 429s fail a read rather than hang Orbit's fork on top; long enough for an
 * archive provider that sometimes takes 20 s to answer a state read (10 s failed anvil's genesis account reads).
 */
const ANVIL_UPSTREAM_TIMEOUT_MS = 30_000;
const ANVIL_UPSTREAM_RETRIES = 3;
/** Anvil's worker threads: the same number on every machine (its default is one per processor). */
const ANVIL_WORKERS = '64';
/** Which state reads earlier runs needed (no answers, nothing secret): loaded before the chain starts. */
const knownReads = (chain: Chain) => join(process.env.ORBIT_E2E_KNOWN_READS || join(E2E, '.cache/known-reads'), `${chain}.json`);

export interface World {
  dir: string;
  home: string;
  state: string;
  config: string;
  forks: Partial<Record<Chain, Fork>>;
  curator: { url: string; proc: Proc; setState(body: Record<string, unknown>): Promise<unknown> };
  orbit: { proc: Proc; mcp: Mcp; ownerUrl: string; port: number };
  /** JSON-RPC on a fork directly (the harness's own reads and cheats, never Orbit's). */
  rpc(chain: Chain, method: string, params?: unknown[]): Promise<any>;
  /** Called once when a test chain stops answering (an environment fault naming its anvil). */
  onEnvironmentFault(cb: (fault: string) => void): void;
  stop(): Promise<void>;
}

export interface WorldOptions {
  chains: Chain[];
  /** Billing state the fixture curator starts in. */
  billing?: string;
  /** A per-run curator tree from scripts/acceptance-fixtures.sh (paid packages served from loopback). */
  curatorRoot?: string;
  /** Owner page and agent share this name in the test's logs. */
  name: string;
}

export async function jsonRpc(url: string, method: string, params: unknown[] = [], timeoutMs?: number): Promise<any> {
  const r = await fetch(url, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method, params }), signal: timeoutMs ? AbortSignal.timeout(timeoutMs) : undefined });
  const j: any = await r.json();
  if (j.error) throw new Error(scrub(`${method}: ${j.error.message}`));
  return j.result;
}

/** Why anvil couldn't start, from its log, when its upstream failed under it; null otherwise. */
function startFault(chain: Chain, logDir: string): string | null {
  let log = '';
  try { log = readFileSync(join(logDir, `anvil-${chain}.log`), 'utf8'); } catch { return null; }
  const line = log.split('\n').find(l => /failed to get fork block number|failed to get account|upstream unavailable|status: 50[234]|operation timed out/i.test(l));
  return line ? `environment fault: anvil-${chain} can't start, its upstream fails: ${line.trim().slice(0, 240)}` : null;
}

async function fork(chain: Chain, logDir: string): Promise<Fork> {
  const port = await freePort();
  // anvil forks from a loopback proxy: the upstream URL never reaches its argv, log or errors.
  const up = await upstreamProxy(upstream(chain)!);
  // One quick upstream read first: a network that can't reach its upstream is an environment fault, said as one.
  const pinned = process.env[BLOCK_VAR[chain]];
  let block: number;
  try {
    const head = Number(await jsonRpc(up.url, 'eth_blockNumber', [], 60_000));
    block = pinned ? Number(pinned) : head;
    await up.preload(block, knownReads(chain));
  } catch (e) {
    await up.close();
    throw new Error(`environment fault: anvil-${chain} can't start, its upstream does not answer (${String((e as Error)?.message ?? e).slice(0, 200)})`);
  }
  const args = ['--fork-url', up.url, '--port', String(port), '--host', '127.0.0.1', '--timeout', String(ANVIL_UPSTREAM_TIMEOUT_MS), '--retries', String(ANVIL_UPSTREAM_RETRIES)];
  if (chain === 'base') args.unshift('--base');
  args.push('--fork-block-number', String(block));
  const proc = start(`anvil-${chain}`, baseAnvil(), args, { log: join(logDir, `anvil-${chain}.log`), env: { PATH: process.env.PATH ?? '', TOKIO_WORKER_THREADS: ANVIL_WORKERS } });
  const door = await oneAtATime(`http://127.0.0.1:${port}`);
  const url = door.url;
  try {
    // Ready, or exited (its upstream failed under it): whichever comes first.
    let exited: () => void = () => {};
    const gone = new Promise<never>((_, reject) => {
      exited = () => reject(new Error(startFault(chain, logDir) ?? `environment fault: anvil-${chain} exited while starting; see logs/anvil-${chain}.log`));
      proc.child.once('exit', exited);
    });
    gone.catch(() => {});
    try {
      await Promise.race([until(`the ${chain} fork`, async () => (await jsonRpc(url, 'eth_chainId')) === `0x${CHAIN_ID[chain].toString(16)}`, 180_000, 500), gone]);
    } finally {
      proc.child.off('exit', exited);
    }
  } catch (e) {
    await stop(proc);
    await door.close();
    await up.close();
    // An upstream that failed under anvil is an environment fault naming it, not a timeout.
    throw new Error(startFault(chain, logDir) ?? String((e as Error)?.message ?? e));
  }
  const relay = await rpcRelay(url, undefined, line => { try { appendFileSync(join(logDir, `relay-${chain}.log`), `${line}\n`); } catch { /* the folder is gone: the test is over */ } });
  const listeners: ((fault: string) => void)[] = [];
  const f: Fork = {
    chain, url, relay, door, upstream: up, proc, clock: undefined as unknown as NodeJS.Timeout, fault: null, stopping: false,
    onFault(cb) { if (f.fault) cb(f.fault); else listeners.push(cb); },
  };
  const fail = (why: string) => {
    if (f.fault || f.stopping) return;
    f.fault = `environment fault: anvil-${chain} (the test ${chain} chain) ${why} (${door.report()}; ${up.report()}); see logs/anvil-${chain}.log`;
    for (const cb of listeners.splice(0)) cb(f.fault);
  };
  proc.child.once('exit', (code, signal) => fail(`exited (${signal ?? `code ${code}`})`));
  // The tick mines (keeping the head recent) and is the chain's health check: answers are timed.
  let lastAnswer = Date.now();
  f.clock = setInterval(() => {
    jsonRpc(url, 'evm_mine', [], FORK_TICK_MS)
      .then(() => { lastAnswer = Date.now(); })
      .catch(() => {
        // Stopping, or busy: the next tick mines. Silent for too long: the chain is gone.
        if (Date.now() - lastAnswer > FORK_SILENT_MS) fail(`stopped answering for ${Math.round((Date.now() - lastAnswer) / 1000)} s`);
      });
  }, FORK_TICK_MS);
  f.clock.unref();
  return f;
}

/** USDC on Base (Circle's), balance mapping at slot 9. */
export const USDC_BASE = '0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913';

export async function giveUsdc(url: string, who: string, dollars: bigint) {
  const { keccak256, encodeAbiParameters, toHex } = await import('viem');
  const slot = keccak256(encodeAbiParameters([{ type: 'address' }, { type: 'uint256' }], [who as `0x${string}`, 9n]));
  await jsonRpc(url, 'anvil_setStorageAt', [USDC_BASE, slot, toHex(dollars * 1_000_000n, { size: 32 })]);
}

/**
 * Orbit starts its watchdog in its own session, so it outlives orbit-mcp. It
 * is stopped by the pid its runtime file records, and only when that pid's
 * command line names this world's state dir (never by name).
 */
async function stopWatchdog(state: string): Promise<void> {
  const cycle = join(state, 'watchdog-runtime', 'cycle.json');
  if (!existsSync(cycle)) return;
  let pid = 0;
  try { pid = Number(JSON.parse(readFileSync(cycle, 'utf8')).pid); } catch { return; }
  if (!pid) return;
  let cmd = '';
  try { cmd = (await promisify(execFile)('ps', ['-o', 'command=', '-p', String(pid)])).stdout; } catch { return; }
  if (!cmd.includes(state)) return;
  try { process.kill(pid, 'SIGTERM'); } catch { return; }
  await until('the watchdog to stop', async () => { try { process.kill(pid, 0); return false; } catch { return true; } }, 10_000).catch(() => {
    try { process.kill(pid, 'SIGKILL'); } catch { /* gone */ }
  });
}

export async function startWorld(o: WorldOptions): Promise<World> {
  const dir = mkdtempSync(join(process.env.ORBIT_E2E_WORK_DIR || tmpdir(), `orbit-e2e-${o.name}-`));
  const home = join(dir, 'home');
  const state = join(dir, 'state');
  const logs = join(dir, 'logs');
  for (const d of [home, state, logs, join(home, '.config/orbit')]) mkdirSync(d, { recursive: true, mode: 0o700 });
  const procs: Proc[] = [];
  const forks: World['forks'] = {};
  const stopAll = async () => {
    for (const f of Object.values(forks)) { f!.stopping = true; clearInterval(f!.clock); }
    for (const f of Object.values(forks)) await f!.relay.close();
    for (const p of procs.reverse()) await stop(p);
    for (const f of Object.values(forks)) {
      await f!.door.close();
      await f!.upstream.close();
      try { f!.upstream.remember(knownReads(f!.chain)); } catch { /* the next run asks again */ }
    }
  };
  try {
    for (const c of o.chains) { const f = await fork(c, logs); forks[c] = f; procs.push(f.proc); }
    if (forks.base) await giveUsdc(forks.base.url, OWNER, 10_000n);

    // The fixture curator: re-signed published packages, billing states, the access-code check.
    const cport = await freePort();
    const root = o.curatorRoot ? join(o.curatorRoot, 'curator') : join(REPO, 'tests/fixtures/curator');
    const curator = start('curator', 'python3', [join(REPO, 'tests/fixtures/curator/serve.py'), '--port', String(cport), '--state', o.billing ?? 'free', '--access-code', ACCESS_CODE, '--mint', ...(o.curatorRoot ? ['--root', root] : [])], { log: join(logs, 'curator.log') });
    procs.push(curator);
    const curl = `http://127.0.0.1:${cport}`;
    await until('the fixture curator', async () => (await fetch(`${curl}/healthz`)).ok, 30_000);
    const pin = JSON.parse(readFileSync(join(root, 'test-curator.json'), 'utf8')).address as string;

    // A fresh install's config: the network connections go through the fault relays.
    const port = await freePort();
    const config = join(home, '.config/orbit/config.toml');
    const rpcs = Object.values(forks).map(f => `${f!.chain} = "${f!.relay.url}"`).join('\n');
    writeFileSync(config, `[mcp]
position_index_db = "${join(state, 'positions.db')}"
audit_log = "${join(state, 'audit.jsonl')}"

[owner]
port = ${port}
token_file = "${join(state, 'owner-token')}"

[rpc_urls]
${rpcs}

[packages]
catalog_url = "${curl}/v1/catalog"
dir = "${join(state, 'packages')}"

[packages.trusted_curators]
dialectic = "${pin}"

[fork]
base_anvil_path = "${baseAnvil()}"

# What \`orbit-mcp init\` writes before setup: a placeholder Safe.
[safes.my-safe]
chain = "base"
safe = "0x0000000000000000000000000000000000000000"
module = "0x0000000000000000000000000000000000000000"
default_context = true
`, { mode: 0o600 });

    // Only what Orbit needs: never the caller's ORBIT_* or RPC variables.
    const env: NodeJS.ProcessEnv = {
      PATH: process.env.PATH ?? '/usr/bin:/bin',
      TMPDIR: dir,
      LANG: 'en_US.UTF-8',
      HOME: home,
      XDG_CONFIG_HOME: join(home, '.config'),
      ORBIT_STATE_DIR: state,
      // No Safe Transaction Service: batches are approved on the owner page from the wallet.
      ORBIT_TX_SERVICE_URL: 'http://127.0.0.1:9',
      ORBIT_TEST_CURATOR_URL: curl,
      // acceptance-fixtures build only: Orbit's reference reads (its compiled-in public endpoints) go to the
      // forks too, through the same fault relay, so a fork-only Safe is visible and public-endpoint 429s are testable.
      ORBIT_TEST_REFERENCE_RPCS: Object.values(forks).map(f => `${f!.chain}=${f!.relay.url}`).join(';'),
      ORBIT_KEYSTORE_PASSPHRASE: 'orbit-e2e-test-passphrase',
      ORBIT_GUARDIAN_KEYSTORE_PASSPHRASE: 'orbit-e2e-test-passphrase',
      // Warnings, and when each simulation is started and ready.
      RUST_LOG: process.env.ORBIT_E2E_RUST_LOG ?? 'warn,makinax::sim::fork=info',
    };
    // stdout is the MCP wire (never logged); stderr goes to the log.
    const orbit = start('orbit-mcp', binary(), [], { log: join(logs, 'orbit.log'), stamp: true, env, stdio: ['pipe', 'pipe', 'pipe'], cwd: dir });
    orbit.child.stdout!.unpipe();
    procs.push(orbit);
    const mcp = new Mcp(orbit.child);
    await mcp.initialize();
    await until('the owner page', async () => (await fetch(`http://127.0.0.1:${port}/livez`)).status < 500, 120_000, 500);
    const { stdout } = await promisify(execFile)(binary(), ['owner-url', '--wait=30'], { env, cwd: dir });
    const ownerUrl = stdout.trim().split('\n').pop()!.trim();

    return {
      dir, home, state, config, forks,
      curator: {
        url: curl, proc: curator,
        setState: async body => (await fetch(`${curl}/__fixture/state`, { method: 'POST', body: JSON.stringify(body) })).json(),
      },
      orbit: { proc: orbit, mcp, ownerUrl, port },
      rpc: (chain, method, params = []) => jsonRpc(forks[chain]!.url, method, params),
      onEnvironmentFault: cb => { for (const f of Object.values(forks)) f!.onFault(cb); },
      stop: async () => {
        await stopAll();
        await stopWatchdog(state);
        if (!process.env.ORBIT_E2E_KEEP) rmSync(dir, { recursive: true, force: true });
      },
    };
  } catch (e) {
    await stopAll();
    throw new Error(scrub(String((e as Error)?.message ?? e)));
  }
}
