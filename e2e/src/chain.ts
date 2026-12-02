import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { decodeFunctionResult, encodeFunctionData, parseAbi, type Address } from 'viem';
import type { Chain, World } from './world.js';

/** End-state reads: the fork itself and Orbit's own files, never the page. */

const SAFE = parseAbi([
  'function getOwners() view returns (address[])',
  'function getThreshold() view returns (uint256)',
  'function isModuleEnabled(address) view returns (bool)',
]);
const ZERO = /^0x0{40}$/i;

/** Orbit's config, `[safes.<name>]` blocks as written. */
export function safes(world: World): { name: string; chain: string; safe: string; module: string }[] {
  const text = readFileSync(world.config, 'utf8');
  const out: { name: string; chain: string; safe: string; module: string }[] = [];
  const re = /^\[safes\.("?)([^\]"]+)\1\]\s*$([\s\S]*?)(?=^\[|(?![\s\S]))/gm;
  for (const m of text.matchAll(re)) {
    const body = m[3];
    const get = (k: string) => new RegExp(`^${k}\\s*=\\s*"([^"]*)"`, 'm').exec(body)?.[1] ?? '';
    out.push({ name: m[2], chain: get('chain'), safe: get('safe'), module: get('module') });
  }
  return out;
}

/** The Safe Orbit set up on `chain`, once it has an address. */
export function safeOf(world: World, chain: Chain): Address | null {
  const s = safes(world).find(x => x.chain === chain && x.safe && !ZERO.test(x.safe));
  return (s?.safe as Address) ?? null;
}

export function moduleOf(world: World, chain: Chain): Address | null {
  const s = safes(world).find(x => x.chain === chain && x.module && !ZERO.test(x.module));
  return (s?.module as Address) ?? null;
}

async function call<T>(world: World, chain: Chain, to: Address, fn: 'getOwners' | 'getThreshold' | 'isModuleEnabled', args: unknown[] = []): Promise<T> {
  const data = encodeFunctionData({ abi: SAFE, functionName: fn, args } as never);
  const raw = await world.rpc(chain, 'eth_call', [{ to, data }, 'latest']);
  return decodeFunctionResult({ abi: SAFE, functionName: fn, data: raw } as never) as T;
}

export async function owners(world: World, chain: Chain, safe: Address): Promise<string[]> {
  return (await call<readonly string[]>(world, chain, safe, 'getOwners')).map(a => a.toLowerCase());
}

export async function isOwner(world: World, chain: Chain, safe: Address, who: string): Promise<boolean> {
  return (await owners(world, chain, safe)).includes(who.toLowerCase());
}

export async function moduleEnabled(world: World, chain: Chain, safe: Address): Promise<boolean> {
  const module = moduleOf(world, chain);
  if (!module) return false;
  return call<boolean>(world, chain, safe, 'isModuleEnabled', [module]);
}

/** Package ids Orbit's registry lists as installed, on every Safe (`packages/<safe>.json`). */
export function installed(world: World): string[] {
  const root = join(world.state, 'packages');
  if (!existsSync(root)) return [];
  const ids = new Set<string>();
  for (const e of readdirSync(root)) {
    if (!e.endsWith('.json') || !statSync(join(root, e)).isFile()) continue;
    try {
      for (const p of JSON.parse(readFileSync(join(root, e), 'utf8')).packages ?? []) if (typeof p.package_id === 'string') ids.add(p.package_id);
    } catch { /* not a registry file */ }
  }
  return [...ids];
}

export async function balance(world: World, chain: Chain, who: string): Promise<bigint> {
  return BigInt(await world.rpc(chain, 'eth_getBalance', [who, 'latest']));
}

/** The first non-null value `f` returns within `timeoutMs`, or a failure naming `what`. */
export async function eventually<T>(what: string, f: () => T | null | Promise<T | null>, timeoutMs = 300_000): Promise<T> {
  const end = Date.now() + timeoutMs;
  for (;;) {
    const v = await f();
    if (v !== null && v !== undefined) return v;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise(r => setTimeout(r, 1_000));
  }
}
