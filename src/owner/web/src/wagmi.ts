import { createConfig, custom, type Config, type Transport } from "wagmi";
import { mainnet, base, optimism, hyperEvm, robinhood } from "wagmi/chains";
import { injected } from "wagmi/connectors";
import { connectorsForWallets } from "@rainbow-me/rainbowkit";
import { injectedWallet, safeWallet, walletConnectWallet } from "@rainbow-me/rainbowkit/wallets";

// Builds the wagmi config from the server-provided boot config.
//
// Signing a mandate is a chain-agnostic EIP-191 `personal_sign`, and the Hyperliquid settings sign EIP-712 data: both go to the
// WALLET, never to an RPC. The chain list only needs to be non-empty for wagmi to initialize; it lists the chains Orbit signs for.
//
// PRIVACY: this page makes no third-party calls. wagmi's defaults would give every chain its public RPC, and RainbowKit's
// account button looks up the connected owner's ENS name and avatar on Ethereum through that transport about once a second.
// Here:
//   - every transport is local and refuses every request, so an ENS lookup (or any other read) fails inside the page without
//     leaving it;
//   - every transport names this page's own origin as its URL, so what is derived from the transports (WalletConnect's rpcMap)
//     is never pointed at a public provider either.
// A chain's own `rpcUrls` stays its canonical public endpoint. Only a wallet's add-network prompt uses it: a wallet that lacks
// the chain stores that endpoint, and the wallet, not this page, reads from it. Registering this page's /no-rpc there would
// leave the owner's wallet with a network that points at nothing.
//
// projectId (WalletConnect) is OPTIONAL:
//   - SET   → injected wallets, the Safe app and WalletConnect (QR + mobile deep-links). The WalletConnect relay is a network
//             service the owner opts into by configuring a project id. The wallet list is explicit (no third-party telemetry):
//             RainbowKit's default list adds the Base Account (Coinbase) and MetaMask SDK connectors, and both report
//             telemetry by default. They are left out; an installed MetaMask or Coinbase extension still connects as an
//             EIP-6963 injected wallet.
//   - UNSET → a minimal config with only the `injected` connector. wagmi v2's
//             EIP-6963 multi-injected discovery still surfaces every installed
//             browser wallet (MetaMask, Rabby, Frame…) side by side; the
//             WalletConnect QR path is simply absent (the UI notes why).

/** What a wallet stores when it adds HyperEVM (never read by this page). */
export const HYPEREVM_WALLET_RPC = "https://hyperliquid-rpc.publicnode.com";

/** The one RPC URL any chain advertises: Orbit's own page, never a public node. */
export function ownRpcUrl(origin: string): string {
  return `${origin.replace(/\/+$/, "")}/no-rpc`;
}

/** A transport that answers nothing and never touches the network. */
export const noRpc = custom({
  async request({ method }: { method: string }) {
    throw new Error(`This page does not read the chain (${method}).`);
  },
});

/** [noRpc], naming this page's own URL for anything that asks a transport where it goes. */
function ownOnly(rpc: string): Transport {
  return ((params: Parameters<typeof noRpc>[0]) => ({ ...noRpc(params), value: { url: rpc } })) as Transport;
}

function pageOrigin(): string {
  try {
    if (typeof window !== "undefined" && window.location?.origin) return window.location.origin;
  } catch {
    // fall through
  }
  return "http://localhost";
}

export function buildWagmiConfig(wcProjectId: string | null, origin: string = pageOrigin()): Config {
  const rpc = ownRpcUrl(origin);
  // Keep mainnet here: RainbowKit resolves ENS through wagmi, and so through the refusing transport, only while mainnet is
  // configured. Without it, RainbowKit sends the owner's address to its own ENS service.
  // The add-network prompt for HyperEVM offers PublicNode, not viem's rate-limited default. Only `rpcUrls.default` changes;
  // every transport below still refuses, so the page itself never reads from it.
  const hyperEvmForWallet = {
    ...hyperEvm,
    rpcUrls: { ...hyperEvm.rpcUrls, default: { http: [HYPEREVM_WALLET_RPC] } },
  } as unknown as typeof hyperEvm;
  const chains = [mainnet, base, optimism, hyperEvmForWallet, robinhood] as const;
  const own = ownOnly(rpc);
  const transports = {
    [mainnet.id]: own, [base.id]: own, [optimism.id]: own,
    [hyperEvm.id]: own, [robinhood.id]: own,
  };

  if (wcProjectId) {
    return createConfig({
      chains,
      connectors: connectorsForWallets(
        [{ groupName: "Wallets", wallets: [injectedWallet, safeWallet, walletConnectWallet] }],
        { appName: "Makina owner", projectId: wcProjectId },
      ),
      transports,
      multiInjectedProviderDiscovery: true,
    });
  }

  return createConfig({
    chains,
    connectors: [injected()],
    transports,
    multiInjectedProviderDiscovery: true,
  });
}
