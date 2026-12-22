import React, { useCallback, useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { WagmiProvider, type Config } from "wagmi";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { RainbowKitProvider, darkTheme } from "@rainbow-me/rainbowkit";
import "@rainbow-me/rainbowkit/styles.css";
import "./styles.css";
import "./quiet.css";
import "./flow-v2.css";
import { consoleCall, getConfig, getPending, TOKEN, type Pending, type NetworkCapability } from "./api";
import { forgetReadsOnEveryWrite } from "./sharedReads";
import { installOwnerSign } from "./ownerSign";
import { OwnerSignDialog } from "./components/OwnerSignDialog";

// DIA-3418: before any request, so every change that needs the owner's wallet can ask for it.
installOwnerSign();

// Every write, from anywhere on the page, forgets kept reads (sharedReads.ts).
forgetReadsOnEveryWrite();
import type { ManagedSafe } from "./console/Console";
import { createSetupTransports } from "./wizard/productionSetupTransport";
import { buildWagmiConfig } from "./wagmi";
import { App } from "./App";
import { productionAdapters } from "./console/productionAdapters";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { fetchRail } from "./wizard/envelope";
import { presetsOrReason, type ServedPresets } from "./wizard/presets";
import { configuredSafeCount, initialTab, onboardingFrom, onlyUnconfirmedSafes, type Tab } from "./landing";
import { DegradedSign } from "./components/DegradedSign";
import { boundaryProbeRequested } from "./probe";

const queryClient = new QueryClient();

// Poll the pending proposals above the wallet providers, so they survive a crash of the wallet/provider subtree (e.g. a
// WalletConnect init failure after load): the ErrorBoundary swaps in the paste-only DegradedSign and the proposals it needs are
// still here. `setBusy` pauses the poll while a signature is mid-flight so nothing flickers.
function usePending() {
  const [pending, setPending] = useState<Pending | null>(null);
  const [pollErr, setPollErr] = useState<string | null>(null);
  const busy = useRef(false);
  const setBusy = useCallback((b: boolean) => {
    busy.current = b;
  }, []);

  useEffect(() => {
    let alive = true;
    const tick = async () => {
      if (busy.current) return; // never wipe an in-progress signing UI
      try {
        const p = await getPending();
        if (alive) {
          setPending(p);
          setPollErr(null);
        }
      } catch (e) {
        if (alive) setPollErr((e as Error).message);
      }
    };
    tick();
    const h = setInterval(tick, 5000);
    return () => {
      alive = false;
      clearInterval(h);
    };
  }, []);

  return { pending, pollErr, setBusy };
}

// The only thing signed here is a mandate (activation + revision, Safe-owner EIP-191). Per-action reviews (veto_window /
// explicit_approval) are a different surface: token-gated, chat-resolvable, never signed here.
//
// There is no mock wizard and no dev entry to one.

// Legacy tab aliases still inform the default; App parses canonical navigation
// and legacy chain intent before choosing any setup surface.
const REQUESTED_TAB = new URLSearchParams(window.location.search).get("tab");

// The deliberate boundary trip (see `probe.ts`). Read once at module load,
// beside the other URL answers, so nothing re-reads the address bar mid-run.
const CRASH_PROBE = boundaryProbeRequested(window.location.search);

/// Throws during render, inside the providers, where the crashes this boundary exists for happen. Its message says it was
/// deliberate, because it is rendered on the degraded screen.
function BoundaryProbe(): never {
  throw new Error("deliberate boundary probe (?crash=boundary) — the wallet layer did not really fail");
}

/// How long the boot rail read may hold the page. The landing tab needs the machine's `complete` flag and the rail does chain
/// reads; past this deadline the answer is `unknown`.
const BOOT_RAIL_DEADLINE_MS = 4000;

/// The Safes Orbit lists, read once at boot. `null` when the list could not be read, which is not the same as an empty list.
async function bootSafes(): Promise<ManagedSafe[] | null> {
  const safes = await consoleCall<ManagedSafe[]>("list_safes", {}).catch(() => null);
  return Array.isArray(safes) ? safes : null;
}

/// The boot rail read, scoped to the Safe once one exists: when Orbit lists exactly one Safe on the onboarding chain the rail is
/// read for that Safe; otherwise the chain-only read stays (a chain-only read is refused as ambiguous once a Safe is configured).
async function bootRail(chain: string, networks: NetworkCapability[], safes: ManagedSafe[] | null) {
  const network = networks.find((n) => n.chain === chain);
  const mine = (safes ?? []).filter((s) => s.chain === chain && !/^0x0{40}$/i.test(s.safe));
  if (network && mine.length === 1) {
    const scope = { chain, chainId: network.chain_id, safe: mine[0].name, address: mine[0].safe.toLowerCase() };
    return createSetupTransports(TOKEN).transport.readRail({ chain, chainId: network.chain_id, destination: scope }, new AbortController().signal);
  }
  return fetchRail(chain, TOKEN);
}

/// Resolve to `null` rather than wait forever: `fetchRail` maps every transport failure into an envelope, so this only guards
/// against slowness.
function withDeadline<T>(p: Promise<T>, ms: number): Promise<T | null> {
  return Promise.race([p, new Promise<null>((r) => window.setTimeout(() => r(null), ms))]);
}

/// What boot established: which chain Orbit named, and which tab the page opens on. Both are settled before the shell renders,
/// so the page never jumps between tabs.
type Boot = {
  networks?: NetworkCapability[];
  chain: string | null;
  tab: Tab;
  /// The served preset block, parsed once at the boundary, or the parse refusal's words, which the wizard shows instead of cards.
  presets: ServedPresets | { unavailable: string };
};

function Root() {
  const [wagmiConfig, setWagmiConfig] = useState<Config | null>(null);
  const [wcConfigured, setWcConfigured] = useState(false);
  const [boot, setBoot] = useState<Boot | null>(null);
  const [error, setError] = useState<string | null>(null);
  const { pending, pollErr, setBusy } = usePending();
  // Bumped when a confirm card kept across a reload sends its request: the views read again.
  const [views, setViews] = useState(0);

  useEffect(() => {
    // Whether this page can act is answered by asking Orbit, not by the query string: the first load trades the token for a
    // session cookie and the address bar returns to plain http://localhost:<port>/.
    // The Safe list doesn't depend on the config: read both at once, and the shell's own list_safes read shares this answer
    // (sharedReads.ts).
    const safesRead = withDeadline(bootSafes(), BOOT_RAIL_DEADLINE_MS);
    getConfig()
      .then(async (cfg) => {
        setWcConfigured(!!cfg.wc_project_id);
        setWagmiConfig(buildWagmiConfig(cfg.wc_project_id));
        // The landing is the machine's answer: one rail read, folded into the load the page already blocks on, so a user
        // mid-setup lands in the wizard and a finished rig does not.
        const chain = cfg.onboarding_chain;
        const safes = await safesRead;
        const env = chain ? await withDeadline(bootRail(chain, cfg.networks ?? [], safes), BOOT_RAIL_DEADLINE_MS) : null;
        setBoot({
          networks: cfg.networks,
          chain,
          tab: initialTab(REQUESTED_TAB, onlyUnconfirmedSafes(safes) ? "settled" : onboardingFrom(env, configuredSafeCount(safes))),
          presets: presetsOrReason(cfg.presets),
        });
      })
      .catch((e) =>
        setError(
          (e as {status?: number}).status === 401
            ? "This page needs a fresh link. Ask your agent to open your owner page again."
            : (e as {status?: number}).status === 403
              ? e.message
              : `Could not load page config: ${e.message}`,
        ),
      );
  }, []);

  if (error) return <div className="fatal">{error}</div>;
  if (!wagmiConfig || !boot) return <div className="loading">Loading…</div>;

  // The ErrorBoundary wraps the entire provider tree: a WalletConnect/wagmi render-phase crash is caught and shows the
  // paste-only fallback, which needs no wallet library.
  return (
    <ErrorBoundary fallback={(e) => <DegradedSign error={e} pending={pending} onBusy={setBusy} />}>
      <WagmiProvider config={wagmiConfig}>
        <QueryClientProvider client={queryClient}>
          <RainbowKitProvider theme={darkTheme({ fontStack: "system", accentColor: "#e92c2c", accentColorForeground: "#ffffff" })} modalSize="compact">
            {CRASH_PROBE && <BoundaryProbe />}
            <OwnerSignDialog onResumed={() => setViews((n) => n + 1)} />
            <App
              key={views}
              adapters={productionAdapters}
              pending={pending}
              pollErr={pollErr}
              wcConfigured={wcConfigured}
              onBusy={setBusy}
              initialTab={boot.tab}
              onboardingChain={boot.chain}
              networks={boot.networks}
              presets={boot.presets}
            />
          </RainbowKitProvider>
        </QueryClientProvider>
      </WagmiProvider>
    </ErrorBoundary>
  );
}

createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <Root />
  </React.StrictMode>,
);
