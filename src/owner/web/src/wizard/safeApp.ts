// Links into the Safe app for this Safe. Never a settings page: the proposer is approved in the user's wallet, not under Safe Settings.

/**
 * The Safe app's own prefix per network, the same table as the server's `kit_chain` `safe_app_prefix` (a server test keeps the
 * two equal). HyperEVM is `hyper-evm`. A network not listed gets no link rather than another network's.
 */
export const SAFE_APP_PREFIX: Readonly<Record<string, string>> = {
  base: "base",
  mainnet: "eth",
  hyperevm: "hyper-evm",
};
const CHAIN_KEY_BY_ID: Readonly<Record<number, string>> = { 8453: "base", 1: "mainnet", 999: "hyperevm" };

/** The network key for a chain id this table knows, else null. */
export function chainKeyForId(chainId: number): string | null {
  return CHAIN_KEY_BY_ID[chainId] ?? null;
}
function prefixed(chain: string | null, safe: string | null): string | null {
  const prefix = chain ? SAFE_APP_PREFIX[chain] : undefined;
  if (!prefix || !safe || !/^0x[0-9a-fA-F]{40}$/.test(safe)) return null;
  return `${prefix}:${safe}`;
}
/** The Safe app's home page for this Safe: where the owner can see the address and its balances for themselves. */
export function safeHomeUrl(chain: string | null, safe: string | null): string | null {
  const s = prefixed(chain, safe);
  return s ? `https://app.safe.global/home?safe=${s}` : null;
}
/** The Safe's transaction queue. */
export function safeQueueUrl(chain: string | null, safe: string | null): string | null {
  const s = prefixed(chain, safe);
  return s ? `https://app.safe.global/transactions/queue?safe=${s}` : null;
}
/** The Safe app at this Safe, for opening a Safe App (Transaction Builder). */
export function safeAppsBase(chain: string | null, safe: string | null): string | null {
  const s = prefixed(chain, safe);
  return s ? `https://app.safe.global/apps/open?safe=${s}` : null;
}
