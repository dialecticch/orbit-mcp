import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { getEnsName, getEnsAvatar } from "wagmi/actions";
import { mainnet, base, optimism, hyperEvm, robinhood } from "wagmi/chains";
import { injected } from "wagmi/connectors";
import { buildWagmiConfig, ownRpcUrl } from "./wagmi";

// The owner page makes no third-party calls: wagmi's default transports would reach each chain's public RPC (eth.merkle.io for
// ENS lookups once a wallet connects, and the Base, OP, HyperEVM and Robinhood public nodes).

const ORIGIN = "http://127.0.0.1:4321";
// viem's rpc.hyperliquid.xyz is rate-limited; the wallet's add-network prompt gets PublicNode instead (the URL Orbit itself uses
// for HyperEVM).
const HYPEREVM_WALLET_RPC = "https://hyperliquid-rpc.publicnode.com";
const PUBLIC_RPCS = allUrls([mainnet, base, optimism, hyperEvm, robinhood].map((c) => c.rpcUrls));

function allUrls(value: unknown, out: string[] = [], seen = new Set<unknown>()): string[] {
  if (typeof value === "string") {
    if (/^(https?|wss?):\/\//i.test(value)) out.push(value);
    return out;
  }
  if (!value || typeof value !== "object" || seen.has(value)) return out;
  seen.add(value);
  for (const v of Object.values(value as Record<string, unknown>)) allUrls(v, out, seen);
  return out;
}

// With a WalletConnect project id, the WalletConnect kit asks its own service for the project's configuration when the config
// is built. That request is asynchronous, so one started by an earlier test can land during a later one. No test reaches the
// network: every request is recorded here and answered locally.
const WALLETCONNECT_PROJECT_CONFIG = "https://api.web3modal.org/appkit/v1/config?";
let requested: string[] = [];
const notWalletConnectConfig = (url: string) => !url.startsWith(WALLETCONNECT_PROJECT_CONFIG);
beforeEach(() => {
  requested = [];
  const seen = requested;
  vi.stubGlobal("fetch", vi.fn(async (input: unknown) => {
    seen.push(String((input as { url?: string })?.url ?? input));
    return new Response("{}", { status: 403 });
  }));
});
afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); });

describe("owner page wagmi config (F1)", () => {
  it("knows the public RPCs it must avoid", () => {
    expect(PUBLIC_RPCS.some((u) => u.includes("merkle.io"))).toBe(true);
    expect(PUBLIC_RPCS.length).toBeGreaterThanOrEqual(5);
  });

  // The chain's own RPC list is what a wallet stores when it adds a network: the chain's canonical public endpoint, never this
  // page's /no-rpc. The page itself still reads nothing through it: every transport refuses, and everything derived from the
  // transports (such as WalletConnect's rpcMap) names only this page's own origin.
  it("gives wallets the chain's canonical RPC to add a network, and nothing else to read from", () => {
    const config = buildWagmiConfig(null, ORIGIN);
    expect(config.chains.map((c) => c.id).sort()).toEqual(
      [mainnet, base, optimism, hyperEvm, robinhood].map((c) => c.id).sort(),
    );
    const canonical = new Map<number, string>([mainnet, base, optimism, hyperEvm, robinhood].map((c) => [c.id, c.rpcUrls.default.http[0]]));
    // Only chain 999 differs from viem's default, and only its default list.
    canonical.set(hyperEvm.id, HYPEREVM_WALLET_RPC);
    expect(hyperEvm.id).toBe(999);
    expect(canonical.get(hyperEvm.id)).not.toBe(hyperEvm.rpcUrls.default.http[0]);
    for (const chain of config.chains) {
      expect(chain.rpcUrls.default.http).toEqual([canonical.get(chain.id)]);
      expect(allUrls(chain.rpcUrls)).not.toContain(ownRpcUrl(ORIGIN));
      const transport = config._internal.transports[chain.id]({ chain });
      expect((transport.value as { url?: string } | undefined)?.url).toBe(ownRpcUrl(ORIGIN));
    }
  });

  it("registers the canonical RPC, never /no-rpc, when a wallet lacks the chain", async () => {
    const config = buildWagmiConfig(null, ORIGIN);
    const added: { rpcUrls: string[] }[] = [];
    let current = 1;
    const provider = {
      async request({ method, params }: { method: string; params?: unknown[] }) {
        if (method === "wallet_switchEthereumChain") throw Object.assign(new Error("Unrecognized chain"), { code: 4902 });
        if (method === "wallet_addEthereumChain") { added.push(params![0] as { rpcUrls: string[] }); current = hyperEvm.id; return null; }
        if (method === "eth_chainId") return `0x${current.toString(16)}`;
        throw new Error(`unexpected ${method}`);
      },
      on() {}, removeListener() {},
    };
    const handlers = new Map<string, ((d: unknown) => void)[]>();
    const emitter = {
      on: (e: string, f: (d: unknown) => void) => handlers.set(e, [...(handlers.get(e) ?? []), f]),
      off: (e: string, f: (d: unknown) => void) => handlers.set(e, (handlers.get(e) ?? []).filter((x) => x !== f)),
      emit: (e: string, d: unknown) => (handlers.get(e) ?? []).forEach((f) => f(d)),
    };
    vi.stubGlobal("window", {});
    const connector = injected({ target: { id: "fake", name: "Fake", provider: provider as never } })({
      chains: config.chains, emitter: emitter as never, storage: null, transports: config._internal.transports,
    } as never);
    await connector.switchChain!({ chainId: hyperEvm.id });
    expect(added).toHaveLength(1);
    expect(added[0].rpcUrls).toEqual([HYPEREVM_WALLET_RPC]);
    expect(added[0].rpcUrls.join()).not.toContain("/no-rpc");
  });

  // No third-party telemetry: the Base Account (Coinbase) and MetaMask SDK connectors report telemetry by default, so neither is
  // among the page's wallets. Installed browser wallets, MetaMask included, are still found through EIP-6963 as plain injected
  // providers.
  const TELEMETRY = /^(coinbase\w*|base|baseAccount|metaMask(SDK)?)$/i;
  it.each([null, "test-project-id"])("offers no wallet SDK that reports telemetry (WalletConnect %s)", (wc) => {
    const connectors = buildWagmiConfig(wc, ORIGIN).connectors;
    expect(connectors.length).toBeGreaterThan(0);
    for (const c of connectors) {
      const rk = (c as { rkDetails?: { id?: string } }).rkDetails?.id ?? "";
      expect(c.id).not.toMatch(TELEMETRY);
      expect(rk).not.toMatch(TELEMETRY);
    }
  });

  it("keeps WalletConnect when a project id is configured", () => {
    const ids = buildWagmiConfig("test-project-id", ORIGIN).connectors.map((c) => (c as { rkDetails?: { id?: string } }).rkDetails?.id);
    expect(ids).toContain("walletConnect");
  });

  it.each([null, "test-project-id"])("gives every chain a refusing transport that names only this page (WalletConnect %s)", (wc) => {
    const config = buildWagmiConfig(wc, ORIGIN);
    const everyUrl = allUrls(config.chains.map((c) => config._internal.transports[c.id]({ chain: c }).value));
    for (const pub of PUBLIC_RPCS) expect(everyUrl).not.toContain(pub);
    for (const chain of config.chains) {
      const transport = config._internal.transports[chain.id]({ chain });
      expect(transport.config.type).toBe("custom");
      // The only URL a transport names is this page's own, which it never calls.
      expect((transport.value as { url?: string } | undefined)?.url).toBe(ownRpcUrl(ORIGIN));
    }
  });

  it("resolves no ENS name or avatar and never fetches", async () => {
    const config = buildWagmiConfig(null, ORIGIN);
    const address = "0x1111111111111111111111111111111111111111" as const;
    await expect(getEnsName(config, { address, chainId: mainnet.id })).rejects.toThrow();
    await expect(getEnsAvatar(config, { name: "orbit.eth", chainId: mainnet.id })).rejects.toThrow();
    expect(requested.filter(notWalletConnectConfig)).toEqual([]);
  });

  it("without a project id, building the config requests nothing", async () => {
    await new Promise((r) => setTimeout(r, 1500)); // let requests started by earlier tests land first
    const before = requested.length;
    buildWagmiConfig(null, ORIGIN);
    await new Promise((r) => setTimeout(r, 1500));
    expect(requested.slice(before)).toEqual([]);
  });

  it("with a project id, the only request is WalletConnect's own project configuration", async () => {
    buildWagmiConfig("test-project-id", ORIGIN);
    await new Promise((r) => setTimeout(r, 2500));
    expect(requested.filter(notWalletConnectConfig)).toEqual([]);
  });

  // RainbowKit resolves the connected owner's ENS name through wagmi (our refusing transport) only while mainnet is among the
  // configured chains. Without mainnet it asks enhanced-provider.rainbow.me with the owner's address, and the avatar lookup goes
  // the same way. So mainnet must stay configured, and its transport must stay the refusing one.
  it.each([null, "test-project-id"])("keeps mainnet configured so ENS lookups never leave the page (WalletConnect %s)", (wc) => {
    const config = buildWagmiConfig(wc, ORIGIN);
    expect(config.chains.map((c) => c.id)).toContain(mainnet.id);
    const transport = config._internal.transports[mainnet.id]({ chain: mainnet });
    expect(transport.config.type).toBe("custom");
    expect((transport.value as { url?: string } | undefined)?.url).toBe(ownRpcUrl(ORIGIN));
  });
});
