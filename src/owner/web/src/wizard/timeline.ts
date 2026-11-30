// The receipt timeline's link rule: tx-hash links where they exist.
//
// Receipt detail is free-form (factory, singleton, saltNonce, tx hash, key last-4), so a value links only when both hold: the
// key says it is a transaction and the value has a transaction's shape (a merkle root and a tx hash are both 32 bytes of hex).
// Everything else renders as copyable text.

/// The explorer, by the config's own chain key. Unknown chain gives no link; the hash stays copyable.
const EXPLORERS: Record<string, string> = {
  mainnet: "https://etherscan.io/tx/",
  ethereum: "https://etherscan.io/tx/",
  base: "https://basescan.org/tx/",
  optimism: "https://optimistic.etherscan.io/tx/",
  hyperevm: "https://hyperevmscan.io/tx/",
  robinhood: "https://robinhoodchain.blockscout.com/tx/",
  sepolia: "https://sepolia.etherscan.io/tx/",
  "base-sepolia": "https://sepolia.basescan.org/tx/",
};

/// The config chain key for a numeric chain id, as Orbit names it.
const CHAIN_KEYS: Record<number, string> = {1:"mainnet",10:"optimism",999:"hyperevm",4663:"robinhood",8453:"base"};
export function chainKey(chain:string|number|null):string|null {
  return typeof chain==="number"?CHAIN_KEYS[chain]??null:chain;
}

/** A transaction's explorer page, or null for an unknown network or a malformed hash. */
export function txExplorerUrl(chain:string|null,hash:string):string|null {
  const base=chain?EXPLORERS[chain]:undefined;
  return base&&/^0x[0-9a-fA-F]{64}$/.test(hash)?`${base}${hash}`:null;
}

export function addressExplorerUrl(chain:string|null,value:string):string|null {
  const base=chain?EXPLORERS[chain]:undefined;
  return base&&/^0x[0-9a-fA-F]{40}$/.test(value)?`${base.replace(/\/tx\/$/,'/address/')}${value}`:null;
}

