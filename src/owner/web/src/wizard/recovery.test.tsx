import { needsLocalRootActivation, setupLocallyActive } from "./readiness";
import { renderToStaticMarkup } from "react-dom/server";
import { act, create } from "react-test-renderer";
import { describe, expect, it, vi, afterEach } from "vitest";
import { RailView, canResumeStage, canStartSetup, hasUnconfirmedRequest } from "./Wizard";
import { readSetupStatus } from "./useSetupStatus";
import { quickSetupChains, type BatchPrerequisites, type OnboardingStatus } from "../api";
import { fetchRail, runSetup } from "./envelope";
import { PreparePackages } from "./PreparePackages";
import type { Stage, WizardState } from "./types";

vi.hoisted(() => vi.stubGlobal("location", { href: "http://localhost/", search: "" }));

const stage = (id: string, status: Stage["status"], authority: Stage["authority"] = "auto"): Stage => ({ id, label: id, status, authority });
function render(stages: Stage[], current: string, outcome?: "unreachable") {
  const state: WizardState = { stages, current_stage_id: current, complete: false, operator: null, safe: null, tier: null, first_swap: null, payment_modes: ["operator_pays"] };
  return renderToStaticMarkup(<RailView state={state} outcome={outcome
    ? { outcome, chain: "base", why: "Connection interrupted", actor: "user" }
    : { outcome: "rail", chain: "base", rail: state }} presets={{ unavailable: "No presets in this fixture" }} onAdvance={() => {}} />);
}

afterEach(() => vi.unstubAllGlobals());

describe("live wizard recovery", () => {
  it("keeps an unconfirmed send blocked on its stage after a status check", () => {
    const log = { stopped: "Broadcast but not confirmed", stopped_state: "safe_deployed", broadcast: { step: "safe_deployed", state: "unconfirmed" as const, tx_hash: "0xabc" } };
    expect(hasUnconfirmedRequest(log, "safe_deployed")).toBe(true);
    expect(hasUnconfirmedRequest(log, "module_deployed")).toBe(false);
    // Words alone never decide: an "unconfirmed" sentence from a service read carries no record.
    expect(hasUnconfirmedRequest({ stopped: "Proposer read unconfirmed", stopped_state: "safe_deployed" }, "safe_deployed")).toBe(false);
    expect(hasUnconfirmedRequest({ stopped: "sent", stopped_state: "safe_deployed", broadcast: { step: "safe_deployed", state: "reverted" as const } }, "safe_deployed")).toBe(false);
    expect(hasUnconfirmedRequest(null, "safe_deployed")).toBe(false);
  });
  it("offers an explicit read-only status check after preparation request failure", () => {
    const result = renderToStaticMarkup(<PreparePackages readiness={null} running={false} canRun={false}
      runError="Connection interrupted" onRun={()=>{}} onBack={()=>{}} onCheck={()=>{}} />);
    expect(result).toContain("Setup stopped before finishing. Check the current status before continuing.");
    expect(result).toMatch(/<button[^>]*class="wz-primary"[^>]*>Check status<\/button>/);
    expect(result).not.toContain('class="warn"');
    expect(result).not.toContain("Connection interrupted");expect(result).not.toContain("Technical details");
    expect(result).not.toContain("Prepare selected packages</button>");
  });
  it("keeps package preparation visible but disabled while proposer access is unknown", () => {
    const readiness = {credential_saved:true,packages_ready:true,composition_available:false,missing_packages:[]} as unknown as BatchPrerequisites;
    const waiting = renderToStaticMarkup(<PreparePackages readiness={readiness} registrationUnknown running={false} canRun onRun={()=>{}} onBack={()=>{}}/>);
    expect(waiting).toContain("Prepare your setup packages");
    expect(waiting).toContain("Proposer access is still being checked. You can switch to owner export on the previous screen.");
    const withReason = renderToStaticMarkup(<PreparePackages readiness={readiness} registrationUnknown running={false} canRun onRun={()=>{}} onBack={()=>{}}/>);
    expect(withReason).not.toContain("Technical details");expect(withReason).not.toContain("HTTP 503");
    expect(waiting).not.toContain("Prepare selected packages");
    const loading = renderToStaticMarkup(<PreparePackages readiness={null} running={false} canRun onRun={()=>{}} onBack={()=>{}}/>);
    expect(loading).toContain("Checking packages and instructions");
    expect(loading).not.toContain("<button");
  });
  it("keeps wizard and chat completion locked until confirmed instructions are active locally", () => {
    const p = { execution_confirmed: true } as BatchPrerequisites;
    expect(setupLocallyActive(p)).toBe(false);
    expect(setupLocallyActive({...p, local_root_active: false})).toBe(false);
    expect(setupLocallyActive({...p, local_root_active: true})).toBe(true);
    expect(setupLocallyActive({...p, execution_confirmed: false, local_root_active: true})).toBe(false);
  });
  it("a configuration-only Safe is locally finished without a rootfile", () => {
    const p = { execution_confirmed: true, local_root_active: false, configuration_only: true } as BatchPrerequisites;
    expect(setupLocallyActive(p)).toBe(true);
    expect(setupLocallyActive({...p, execution_confirmed: false})).toBe(false);
    expect(setupLocallyActive({...p, configuration_only: false})).toBe(false);
  });
  it("does not ask to activate a root that configuration-only never installs", () => {
    const p = { execution_confirmed: true, local_root_active: false, configuration_only: true } as BatchPrerequisites;
    expect(needsLocalRootActivation(p)).toBe(false);
    expect(needsLocalRootActivation({...p, configuration_only: false})).toBe(true);
    expect(needsLocalRootActivation({...p, local_root_active: true})).toBe(false);
    expect(needsLocalRootActivation({...p, execution_confirmed: false})).toBe(false);
  });
  it("does not offer new-Safe console actions on an existing-only network", () => {
    const status = { quick_setup: { base: {}, hyperevm: {}, robinhood: {} }, networks: [
      { chain: "base", quick_setup: true }, { chain: "hyperevm", quick_setup: true }, { chain: "robinhood", quick_setup: false },
    ] } as unknown as OnboardingStatus;
    expect(quickSetupChains(status)).toEqual(["base", "hyperevm"]);
  });
  it("can resume a funded operator awaiting its recorded receipt", () => {
    expect(canResumeStage(stage("operator_ready", { kind: "pending" }))).toBe(true);
    expect(canResumeStage(stage("operator_ready", { kind: "waiting", on: "funding", actor: "user" }))).toBe(false);
    expect(canResumeStage(stage("collect_inputs", { kind: "pending" }))).toBe(false);
    expect(canResumeStage(stage("mandate_signed", { kind: "pending" }, "needs_owner_signature"))).toBe(false);
  });
  it("allows the funded operator to continue before a Safe exists to check proposer access", () => {
    const context = { railAvailable: true, recoveryPending: false, registrationUnknown: true,
      needsPackagePreparation: false, awaitingConfirmation: false, requestFailed: false };
    expect(canStartSetup(stage("operator_ready", { kind: "pending" }), context)).toBe(true);
    expect(canStartSetup(stage("safe_deployed", { kind: "pending" }), context)).toBe(true);
    expect(canStartSetup(stage("batch_proposed", { kind: "pending" }), { ...context, needsPackagePreparation: true })).toBe(false);
    for (const blocked of [{ recoveryPending: true }, { awaitingConfirmation: true }, { requestFailed: true }, { railAvailable: false }]) {
      expect(canStartSetup(stage("operator_ready", { kind: "pending" }), { ...context, ...blocked })).toBe(false);
    }
    expect(canStartSetup(stage("operator_ready", { kind: "active" }), context)).toBe(false);
    expect(canStartSetup(stage("operator_ready", { kind: "waiting", on: "Fund the operator", actor: "user" }), context)).toBe(false);
    expect(canStartSetup(stage("mandate_signed", { kind: "pending" }, "needs_owner_signature"), context)).toBe(false);
  });
  it("surfaces failed or incomplete recovery reads instead of interpreting them as a saved backup", async () => {
    const signal = new AbortController().signal;
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue({ ok: false, json: async () => ({ error: "Could not read recovery files" }) }));
    await expect(readSetupStatus("base", "test-token", signal)).rejects.toThrow("Could not read recovery files");
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue({ ok: true, json: async () => ({}) }));
    await expect(readSetupStatus("base", "test-token", signal)).rejects.toThrow("did not return recovery backup status");
    const data = { recovery_backup: { required: true, saved_by_user: true } };
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue({ ok: true, json: async () => data }));
    expect(await readSetupStatus("base", "test-token", signal)).toEqual(data);
    expect(fetch).toHaveBeenCalledWith("/api/console/get_onboarding_status", expect.objectContaining({ signal, body: '{"chain":"base"}' }));
  });
  it("shows the first useful question for a fresh envelope, but never covers a failure", () => {
    expect(render([stage("collect_inputs", { kind: "pending" })], "collect_inputs")).toContain('data-stop="gather"');
    const failed = render([stage("collect_inputs", { kind: "failed", reason: "Fix these inputs", actor: "user" })], "collect_inputs");
    expect(failed).toContain("Ask your agent to check this step");expect(failed).not.toContain("Fix these inputs");
    expect(failed).not.toContain('data-stop="welcome"');
  });
  it("retains the form under a hidden, disabled boundary when the next read fails", () => {
    const html = render([stage("routing", { kind: "done" }), stage("collect_inputs", { kind: "pending" })], "collect_inputs", "unreachable");
    expect(html).toContain("Orbit isn’t answering.");expect(html).not.toContain("Connection interrupted");
    expect(html).toContain('class="wz-screen" hidden="" disabled=""');
    expect(html).toContain('data-stop="gather"');
  });
  it("queued work is not announced as running, and owner authority never becomes unattended work", () => {
    const queued = render([stage("safe_deployed", { kind: "pending" })], "safe_deployed");
    // The create step says what happens next and what pays for it; nothing is shown running before the click.
    expect(queued).toContain("Your agent’s wallet is funded.");
    expect(queued).not.toContain('data-status="active"');
    const signing = render([stage("mandate_signed", { kind: "active" }, "needs_owner_signature")], "mandate_signed");
    expect(signing).toContain('data-stop="signing"');
    expect(signing).not.toContain('data-stop="working"');
  });
  it("maps a body-read failure into a retryable envelope", async () => {
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue({ text: () => Promise.reject(new Error("body disconnected")) }));
    expect((await fetchRail("base", "test-token")).outcome).toBe("unreachable");
  });
  it("refuses a valid response for a different chain", async () => {
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue({ ok: true, status: 200,
      headers: new Headers({ "Content-Type": "application/json" }),
      text: async () => JSON.stringify({ outcome: "not_started", chain: "mainnet", why: "No rail" }),
    }));
    expect((await fetchRail("base", "test-token")).outcome).toBe("malformed");
  });
  it("resumes only the requested chain over the shared authenticated console action", async () => {
    const fetch = vi.fn().mockResolvedValue({ ok: true, json: async () => ({ stopped: "Owner signature required" }) });
    vi.stubGlobal("fetch", fetch);
    expect(await runSetup("mainnet", "test-token")).toEqual({ stopped: "Owner signature required" });
    expect(fetch).toHaveBeenCalledWith("/api/console/run_quick_setup", {
      method: "POST", headers: { Authorization: "Bearer test-token", "Content-Type": "application/json" }, body: JSON.stringify({ chain: "mainnet" }),
    });
  });
});

describe("package preparation runs by itself after payment", () => {
  const readiness = (credential_saved: boolean) => ({chain:"base",safe_address:"0x"+"4".repeat(40),credential_saved,packages_ready:false,composition_available:false,missing_packages:[]} as unknown as BatchPrerequisites);
  it("starts once when the credential is paid for, and waits for a click when it is not", async () => {
    const onRun = vi.fn();
    let view = create(<div/>);
    await act(async () => { view = create(<PreparePackages readiness={readiness(true)} running={false} canRun onRun={onRun} onBack={() => {}}/>); });
    expect(onRun).toHaveBeenCalledOnce();
    await act(async () => { view.update(<PreparePackages readiness={readiness(true)} running={false} canRun onRun={onRun} onBack={() => {}}/>); });
    expect(onRun).toHaveBeenCalledOnce();
    expect(JSON.stringify(view.toJSON())).not.toContain("Prepare selected packages");
    await act(async () => view.unmount());
    const explicit = vi.fn();
    await act(async () => { view = create(<PreparePackages readiness={readiness(false)} running={false} canRun onRun={explicit} onBack={() => {}}/>); });
    expect(explicit).not.toHaveBeenCalled();
    expect(JSON.stringify(view.toJSON())).toContain("Prepare selected packages");
    await act(async () => view.unmount());
  });
  it("never starts while proposer access is unknown, a request is unconfirmed, or preparation failed", async () => {
    for (const props of [{registrationUnknown:true},{awaitingConfirmation:true},{runError:"stopped"},{preparationError:"Instruction preparation failed"}]) {
      const onRun = vi.fn();
      let view = create(<div/>);
      await act(async () => { view = create(<PreparePackages readiness={readiness(true)} running={false} canRun onRun={onRun} onBack={() => {}} onCheck={() => {}} {...props}/>); });
      expect(onRun).not.toHaveBeenCalled();
      await act(async () => view.unmount());
    }
  });
});
