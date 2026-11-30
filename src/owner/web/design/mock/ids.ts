// DESIGN HARNESS mock: obviously fake identities. Every address starts 0xfa4e
// ("fake"); none is a real Safe, wallet, token or contract.
export interface FakeSafe { name: string; chain: string; safe: string; module: string; display_name: string | null; default_context: boolean; action_count: number }

export const CHAIN_IDS: Record<string, number> = { mainnet: 1, base: 8453, hyperevm: 999, optimism: 10 };
export const CHAIN_LABEL: Record<string, string> = { mainnet: "Ethereum", base: "Base", hyperevm: "HyperEVM", optimism: "Optimism" };

const addr = (tag: string) => ("0xfa4e" + tag).padEnd(42, "0");
/** The address the anonymized staging replay uses for its Safe (see replay.json). */
export const REPLAY_SAFE = addr("0003");
export const REPLAY_MODULE = addr("0002");

export const OPERATOR = addr("09e7a7");
export const GUARDIAN = addr("06a7d1");

export const SAFES: FakeSafe[] = [
  { name: "base-safe", chain: "base", safe: addr("5afe0001"), module: addr("30d0001"), display_name: null, default_context: true, action_count: 9 },
  { name: "mainnet-safe", chain: "mainnet", safe: addr("5afe0002"), module: addr("30d0002"), display_name: null, default_context: false, action_count: 7 },
  { name: "hyperevm-safe", chain: "hyperevm", safe: addr("5afe0003"), module: addr("30d0003"), display_name: null, default_context: false, action_count: 16 },
];

const TOKENS: Record<string, string> = {};
export function fakeToken(symbol: string): string {
  if (!TOKENS[symbol]) TOKENS[symbol] = addr("70c" + (Object.keys(TOKENS).length + 1).toString(16).padStart(3, "0"));
  return TOKENS[symbol];
}
export function fakeHash(n: number): string {
  return ("0xfeed" + n.toString(16).padStart(4, "0")).padEnd(66, "0");
}

export function listSafes(safes: FakeSafe[]) {
  return safes.map((s, i) => ({
    action_count: s.action_count, chain: s.chain, default_context: s.default_context, display_name: s.display_name,
    library_root: fakeHash(0x100 + i), module: s.module, name: s.name, rootfile_source: "Local(\"~/.orbit/calibers/onboarding-reviewed/root.toml\")", safe: s.safe,
  }));
}
