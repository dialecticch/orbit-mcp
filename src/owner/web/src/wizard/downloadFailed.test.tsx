// When Orbit can't download what it needs to prepare a setup, the page says so in plain words, stops waiting as soon as
// the run reports it, and offers one "Try again" that runs the preparation again. No host and no tool is named.
import { renderToStaticMarkup } from "react-dom/server";
import { act, create } from "react-test-renderer";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BatchPrerequisites } from "../api";
import { PREPARATION_COPY, preparationFailure, type SetupReport } from "./envelope";
import { PreparePackages } from "./PreparePackages";
import { SetupReview } from "./SetupReview";
import type { LiveSetupContext } from "./setupIntegration";

vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:false}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:vi.fn()})}));
vi.mock("../api", async original => ({ ...await original<typeof import("../api")>(), consoleCall: vi.fn() }));
afterEach(() => vi.unstubAllGlobals());

const WORDS = "Orbit couldn’t download what it needs to prepare your setup. Check your internet connection, then try again. Nothing was changed.";
const unreachable: SetupReport = { corridor: { packages: [{ package_id: "dialectic/starter-kit", ok: true }], composed: { ok: false, code: "package_source_unreachable",
  error: "compose unavailable: the package source could not be downloaded: git clone failed: fatal: unable to access '[endpoint]': CONNECT tunnel failed, response 403" } } };
const readiness = { chain: "base", safe_address: "0x" + "4".repeat(40), credential_saved: true, packages_ready: false, composition_available: false, can_generate: false, missing_packages: [] } as unknown as BatchPrerequisites;
const context = { chain: "base", chainId: 8453, destination: { safe: "base-test", chain: "base", chainId: 8453, address: "0x" + "1".repeat(40) } };
const TECHNICAL = ["git", "GitHub", "clone", "endpoint", "403", "compose", "package_source_unreachable", "Recover reviewed transaction", "Check status", "ask your agent"];

describe("a package source that can’t be downloaded", () => {
  it("is read from the report’s code and has its own plain words", () => {
    expect(PREPARATION_COPY.download).toBe(WORDS);
    expect(preparationFailure(unreachable)).toBe(WORDS);
    // The same words without the code stay the general line.
    expect(preparationFailure({ corridor: { composed: { ok: false, error: unreachable.corridor!.composed!.error } } })).toBe(PREPARATION_COPY.instructions);
  });

  it("the setup review says the cause with one Try again, and nothing technical", async () => {
    const run = vi.fn();
    const live = { readiness, registrationUnknown: false, running: false, canRun: true, awaitingConfirmation: false, runError: null,
      preparationError: WORDS, preparationCause: null, run, recheck: vi.fn(), checkRequestStatus: vi.fn(), backToPackages: vi.fn() } as unknown as LiveSetupContext;
    let view = create(<div/>);
    await act(async () => { view = create(<SetupReview context={context} identity={null} live={live} onIdentity={vi.fn()} onVerified={vi.fn()}/>); });
    const text = JSON.stringify(view.toJSON());
    expect(text).toContain("Your setup couldn’t be prepared.");
    expect(text).toContain(WORDS);
    expect(text).not.toContain("Preparation needs attention");
    expect(text).not.toContain("That step did not complete");
    expect(text).not.toContain("Preparing your setup.");
    for (const w of TECHNICAL) expect(text).not.toContain(w);
    const buttons = view.root.findAllByType("button").map(b => b.children.join(""));
    expect(buttons).toEqual(["Try again"]);
    await act(async () => { view.root.findByType("button").props.onClick(); });
    expect(run).toHaveBeenCalledOnce();
    await act(async () => view.unmount());
  });

  it("while the retry runs the page shows the preparing list again, not the failure", () => {
    const live = { readiness, registrationUnknown: false, running: true, canRun: false, awaitingConfirmation: false, runError: null,
      preparationError: null, preparationCause: null, run: vi.fn(), recheck: vi.fn(), checkRequestStatus: vi.fn(), backToPackages: vi.fn() } as unknown as LiveSetupContext;
    const html = renderToStaticMarkup(<SetupReview context={context} identity={null} live={live} onIdentity={vi.fn()} onVerified={vi.fn()}/>);
    expect(html).not.toContain("couldn’t download");
  });

  it("the preparation stop says the same words with Try again", () => {
    const html = renderToStaticMarkup(<PreparePackages readiness={{ ...readiness, credential_saved: true } as BatchPrerequisites} running={false} canRun onRun={vi.fn()} onBack={vi.fn()} preparationError={WORDS}/>);
    expect(html).toContain(WORDS);
    expect(html).toContain("Try again");
    for (const w of ["git", "GitHub", "clone"]) expect(html).not.toContain(w);
  });
});
