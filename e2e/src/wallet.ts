import type { BrowserContext } from '@playwright/test';
import { privateKeyToAccount } from 'viem/accounts';
import type { Hex } from 'viem';
import { scrub } from './scrub.js';
import { CHAIN_OF_ID, OWNER_KEY, jsonRpc, type Chain, type World } from './world.js';

export const WALLET_NAME = 'Orbit Test Wallet';

export interface TestWallet {
  /** Every request the page made, in order (method and params). */
  calls: { method: string; params: unknown[] }[];
  /** Transactions the wallet sent, by chain. */
  sent: { chain: Chain; hash: string }[];
  /** The next request of this method is refused as a person would ("User rejected"). */
  rejectNext(method: string): void;
  chainId(): number;
}

/** What the wallet is asked to sign or send, by kind only: the log never carries the content. */
export function askedToSign(method: string, params: unknown[]): string | null {
  switch (method) {
    case 'personal_sign': return /^0x[0-9a-fA-F]{64}$/.test(String(params[0])) ? 'signature of a 32-byte code' : 'signature of a readable text';
    case 'eth_sign': return 'signature of raw data';
    case 'eth_signTypedData_v4': return 'signature of typed data';
    case 'eth_sendTransaction': return 'transaction';
    default: return null;
  }
}

/**
 * An EIP-1193 wallet announced over EIP-6963 (the way installed wallets are
 * found), backed by Anvil's dev account #0. Each request crosses into Node
 * through a binding: signatures are made here with the test key, which never
 * enters the page; transactions and reads go to the fork of the wallet's
 * current network directly (a wallet has its own connection, not Orbit's).
 * Like a real wallet, the site sees no account until the person connects.
 */
export async function installWallet(context: BrowserContext, world: World, startChain: Chain = 'base'): Promise<TestWallet> {
  const account = privateKeyToAccount(OWNER_KEY);
  let chainId = { base: 8453, mainnet: 1, hyperevm: 999 }[startChain];
  let connected = false;
  const rejects = new Set<string>();
  const calls: TestWallet['calls'] = [];
  const sent: TestWallet['sent'] = [];
  const forkUrl = () => {
    const c = CHAIN_OF_ID[chainId];
    const f = c && world.forks[c];
    if (!f) throw Object.assign(new Error('This network is not available in the test wallet.'), { code: 4902 });
    return f.url;
  };

  await context.exposeBinding('__orbitTestWallet', async (_src, method: string, params: unknown[]) => {
    calls.push({ method, params });
    const kind = askedToSign(method, params);
    if (kind) console.log(`wallet ${new Date().toISOString()} on ${CHAIN_OF_ID[chainId] ?? chainId}: ${kind}`);
    if (rejects.has(method)) { rejects.delete(method); return { error: { code: 4001, message: 'User rejected the request.' } }; }
    try {
      switch (method) {
        case 'eth_requestAccounts':
        case 'wallet_requestPermissions':
          connected = true;
          return { result: method === 'eth_requestAccounts' ? [account.address] : [{ parentCapability: 'eth_accounts' }], events: [['accountsChanged', [account.address]]] };
        case 'eth_accounts': return { result: connected ? [account.address] : [] };
        case 'wallet_getPermissions': return { result: connected ? [{ parentCapability: 'eth_accounts' }] : [] };
        case 'wallet_revokePermissions': connected = false; return { result: null, events: [['accountsChanged', []]] };
        case 'eth_chainId': return { result: `0x${chainId.toString(16)}` };
        case 'net_version': return { result: String(chainId) };
        case 'wallet_addEthereumChain':
        case 'wallet_switchEthereumChain': {
          const id = parseInt((params[0] as { chainId: string }).chainId, 16);
          if (!CHAIN_OF_ID[id] || !world.forks[CHAIN_OF_ID[id]]) return { error: { code: 4902, message: 'Unrecognized chain.' } };
          chainId = id;
          return { result: null, events: [['chainChanged', `0x${id.toString(16)}`]] };
        }
        case 'personal_sign': {
          const [data] = params as [Hex, string];
          return { result: await account.signMessage({ message: { raw: data } }) };
        }
        case 'eth_sign': {
          const [, data] = params as [string, Hex];
          return { result: await account.signMessage({ message: { raw: data } }) };
        }
        case 'eth_signTypedData_v4': {
          const raw = (params as [string, string | object])[1];
          const typed = typeof raw === 'string' ? JSON.parse(raw) : raw;
          // The domain's types are kept as the page sent them: the Safe Queue Service's proposer approval
          // carries a non-standard `safe` field that a domain type list derived from the usual fields would drop.
          return { result: await account.signTypedData({ domain: typed.domain, types: typed.types, primaryType: typed.primaryType, message: typed.message }) };
        }
        case 'eth_sendTransaction': {
          // Anvil holds the dev account unlocked, so the fork signs exactly as this key would.
          const tx = { ...(params[0] as Record<string, unknown>), from: account.address };
          const hash = await jsonRpc(forkUrl(), 'eth_sendTransaction', [tx]);
          sent.push({ chain: CHAIN_OF_ID[chainId], hash });
          return { result: hash };
        }
        default:
          // Reads (balance, receipt, call, estimate) from the wallet's own connection.
          return { result: await jsonRpc(forkUrl(), method, params) };
      }
    } catch (e: any) {
      // The wallet's own words reach the page: never an upstream URL.
      return { error: { code: e?.code ?? -32603, message: scrub(String(e?.message ?? e)) } };
    }
  });

  await context.addInitScript(({ name }) => {
    const listeners: Record<string, Set<(a: unknown) => void>> = {};
    const emit = (ev: string, arg: unknown) => listeners[ev]?.forEach(fn => { try { fn(arg); } catch { /* the page's own */ } });
    const provider = {
      isOrbitTestWallet: true,
      request: async ({ method, params = [] }: { method: string; params?: unknown[] }) => {
        const out = await (window as any).__orbitTestWallet(method, params);
        if (out.error) { const e: any = new Error(out.error.message); e.code = out.error.code; throw e; }
        for (const [ev, arg] of out.events ?? []) emit(ev, arg);
        return out.result;
      },
      on: (ev: string, fn: (a: unknown) => void) => { (listeners[ev] ??= new Set()).add(fn); return provider; },
      removeListener: (ev: string, fn: (a: unknown) => void) => { listeners[ev]?.delete(fn); return provider; },
    };
    const icon = 'data:image/svg+xml;base64,' + btoa('<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" rx="8" fill="#334"/></svg>');
    const info = Object.freeze({ uuid: crypto.randomUUID(), name, icon, rdns: 'invalid.orbit-e2e.wallet' });
    const announce = () => window.dispatchEvent(new CustomEvent('eip6963:announceProvider', { detail: Object.freeze({ info, provider }) }));
    window.addEventListener('eip6963:requestProvider', announce);
    announce();
  }, { name: WALLET_NAME });

  return {
    calls, sent,
    rejectNext: m => { rejects.add(m); },
    chainId: () => chainId,
  };
}
