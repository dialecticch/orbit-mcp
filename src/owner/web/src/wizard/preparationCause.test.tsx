import { PREPARATION_COPY } from "./envelope";
import { renderToStaticMarkup } from "react-dom/server";
import { act, create } from "react-test-renderer";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BatchPrerequisites } from "../api";
import { preparationCause, type SetupReport } from "./envelope";
import { PreparePackages, UPDATE_WAITING } from "./PreparePackages";
import { SetupReview } from "./SetupReview";
import type { LiveSetupContext } from "./setupIntegration";

vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:false}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:vi.fn()})}));
vi.mock("../api", async original => ({ ...await original<typeof import("../api")>(), consoleCall: vi.fn() }));
afterEach(() => vi.unstubAllGlobals());

// A package whose instruction sources disagree on one shared key can never be composed with the user's current setup; the
// page shows a cause with no retry rather than "Preparation needs attention" and a retry that fails again.
const FILE = "instructions/morpho-market-collateral.yaml";
const FIRST = "MakinaHQ/makina-integrations";
const SECOND = "MakinaHQ/makina-test-integrations";
const collided: SetupReport = { corridor: { packages: [{ package_id: "dialectic/basic-ops-subscribe", ok: true }], composed: {
  ok: false, error: `compose unavailable: instruction key collision: \`${FILE}\` has different definitions in \`${FIRST}\` and \`${SECOND}\``,
  code: "instruction_key_collision", collision: { file: FILE, sources: [FIRST, SECOND] } } } };
const OWNER = "This package can’t be prepared with your current setup.";
const readiness = { chain: "base", safe_address: "0x" + "4".repeat(40), credential_saved: true, packages_ready: true, composition_available: false, can_generate: false, missing_packages: [] } as unknown as BatchPrerequisites;

describe("an instruction key collision is a typed cause with one way forward", () => {
  it("is read from the report's code, and its agent text names the file and both sources", () => {
    const cause = preparationCause(collided);
    expect(cause?.code).toBe("instruction_key_collision");
    for (const part of [FILE, FIRST, SECOND]) expect(cause?.detail).toContain(part);
    // The same words without the typed code are not this cause.
    expect(preparationCause({ corridor: { composed: { ok: false, error: collided.corridor!.composed!.error } } })).toBeNull();
    expect(preparationCause({ corridor: { composed: { ok: true, code: "instruction_key_collision" } } })).toBeNull();
  });

  it("the setup review says why and offers the agent the details, not a retry", () => {
    const live = { readiness, registrationUnknown: false, running: false, canRun: true, awaitingConfirmation: false, runError: null,
      preparationError: "Instruction preparation: collision", preparationCause: preparationCause(collided),
      recheck: vi.fn(), checkRequestStatus: vi.fn(), backToPackages: vi.fn() } as unknown as LiveSetupContext;
    const html = renderToStaticMarkup(<SetupReview context={{ chain: "base", chainId: 8453, destination: { safe: "base-test", chain: "base", chainId: 8453, address: "0x" + "1".repeat(40) } }}
      identity={null} live={live} onIdentity={vi.fn()} onVerified={vi.fn()}/>);
    expect(html).toContain(OWNER);
    expect(html).toContain("Your curator needs to publish an update.");
    expect(html).toContain("Copy details for your agent");
    expect(html).not.toContain("Preparation needs attention");
    expect(html).not.toContain("Prepare review");
    // Nothing technical on the user's screen.
    for (const part of [FILE, FIRST, SECOND, "collision"]) expect(html).not.toContain(part);
  });

  it("the preparation stop says the same, and the copy button hands the agent the exact cause", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("navigator", { clipboard: { writeText } });
    const cause = preparationCause(collided)!;
    let view = create(<div/>);
    await act(async () => { view = create(<PreparePackages readiness={readiness} running={false} canRun onRun={vi.fn()} onBack={vi.fn()}
      preparationError="Instruction preparation: collision" preparationCause={cause}/>); });
    const text = JSON.stringify(view.toJSON());
    expect(text).toContain(OWNER);
    expect(text).not.toContain("Try again");
    expect(text).not.toContain("try again in a moment");
    for (const part of [FILE, FIRST, SECOND]) expect(text).not.toContain(part);
    const copy = view.root.findAll(n => n.type === "button" && n.children.includes("Copy details for your agent"));
    expect(copy).toHaveLength(1);
    await act(async () => { copy[0].props.onClick(); });
    expect(writeText).toHaveBeenCalledWith(cause.detail);
    await act(async () => view.unmount());
  });

  it("an untyped preparation failure keeps today's retry", () => {
    const html = renderToStaticMarkup(<PreparePackages readiness={readiness} running={false} canRun onRun={vi.fn()} onBack={vi.fn()} preparationError="Instruction preparation: RPC down"/>);
    expect(html).toContain("Try again");
    expect(html).not.toContain(OWNER);
  });
});

// Saved but not activated: the packages screen shows the preparation copy itself, never another case's sentence.
it("shows the owner copy it was given", () => {
  for (const sentence of Object.values(PREPARATION_COPY)) {
    const html = renderToStaticMarkup(<PreparePackages readiness={{credential_saved:true} as never} running={false} canRun onRun={vi.fn()} onBack={vi.fn()} preparationError={sentence}/>);
    expect(html).toContain(sentence.replace(/’/g,"’"));
  }
});

describe("#310 review 5: a prepared update waiting in the Safe app is never generated again", () => {
  it("the preparation stop does not run by itself, offers no Prepare, and says it waits", async () => {
    const onRun = vi.fn(), onCheck = vi.fn();
    const waiting = { ...readiness, composition_available: true, owner_batch_ready: true } as unknown as BatchPrerequisites;
    let view = create(<div/>);
    await act(async () => { view = create(<PreparePackages readiness={waiting} running={false} canRun onRun={onRun} onCheck={onCheck} onBack={vi.fn()}/>); });
    expect(onRun).not.toHaveBeenCalled();
    const text = JSON.stringify(view.toJSON());
    expect(text).toContain(UPDATE_WAITING);
    expect(text).not.toContain("Prepare selected packages");
    const again = view.root.findAll(n => n.type === "button" && n.children.includes("Check again"));
    expect(again).toHaveLength(1);
    await act(async () => { again[0].props.onClick(); });
    expect(onCheck).toHaveBeenCalledTimes(1);
    await act(async () => view.unmount());
    // Without the flag, the same readiness still prepares by itself.
    const ready = { ...readiness, composition_available: true } as unknown as BatchPrerequisites;
    await act(async () => { view = create(<PreparePackages readiness={ready} running={false} canRun onRun={onRun} onBack={vi.fn()}/>); });
    expect(onRun).toHaveBeenCalledTimes(1);
    await act(async () => view.unmount());
  });
});
