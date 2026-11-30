import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { dominantSetupScreen } from "./Wizard";
import { PreparationProgress, Working } from "./Working";
import { preparationFailure } from "./envelope";
import type { BatchPrerequisites } from "../api";
import type { Stage } from "./types";

const prereq = (handoff: BatchPrerequisites["handoff"], credential: BatchPrerequisites["credential"]): BatchPrerequisites => ({
  safe_address: "0x" + "1".repeat(40), credential_saved: false, execution_confirmed: false, machine: "m", chain: "mainnet",
  missing_packages: [], packages_ready: false, composition_available: false, can_generate: false, next: "", handoff, credential,
});
const cred = (state: NonNullable<BatchPrerequisites["credential"]>["state"], issuance_unavailable: string | null = null) => ({ state, checked_safe: "0x" + "1".repeat(40), curator: "dialectic", issuance_unavailable });

describe("one dominant next action from typed facts", () => {
  it("a pending ownership broadcast outranks every credential state", () => {
    const p = prereq({ state: "broadcast_unconfirmed", tx_hash: "0xabc" }, cred("missing"));
    expect(dominantSetupScreen(p, "ownership_transferred", { integrationCredential: true })).toBe("handoff_waiting");
    expect(dominantSetupScreen(prereq({ state: "reverted" }, cred("available")), "ownership_transferred", { integrationCredential: true })).toBe("handoff_reverted");
    expect(dominantSetupScreen(prereq({ state: "unknown", operator_is_owner: null }, cred("missing")), "ownership_transferred", { integrationCredential: true })).toBe("handoff_unknown");
  });
  it("operator still owner means the ownership step, not credential preparation", () => {
    expect(dominantSetupScreen(prereq({ state: "not_started", operator_is_owner: true }, cred("missing")), "ownership_transferred", { integrationCredential: true })).toBeNull();
  });
  it("after confirmed ownership a wrong-Safe key still counts as missing and a no-rail chain routes to Base", () => {
    expect(dominantSetupScreen(prereq({ state: "confirmed" }, cred("wrong_safe_only")), "batch_proposed", { integrationCredential: true })).toBe("credential");
    expect(dominantSetupScreen(prereq({ state: "confirmed" }, cred("missing", "Package access for this Safe needs a Dialectic credential, which is issued on Base. This Safe is on Robinhood Chain, and Orbit cannot yet acquire a credential for it.")), "batch_proposed", { integrationCredential: true })).toBe("credential_unavailable");
    expect(dominantSetupScreen(prereq({ state: "not_applicable" }, cred("missing")), "batch_proposed", { integrationCredential: true })).toBe("credential");
    expect(dominantSetupScreen(prereq({ state: "confirmed" }, cred("pending_settlement")), "batch_proposed", { integrationCredential: true })).toBeNull();
    expect(dominantSetupScreen(prereq({ state: "confirmed" }, cred("available")), "batch_proposed", { integrationCredential: true })).toBeNull();
  });
  it("without typed facts the legacy gates decide", () => {
    expect(dominantSetupScreen(prereq(undefined, undefined), "batch_proposed", { integrationCredential: true })).toBeNull();
  });
});

it("a later stage reads Up next while an earlier stage is still pending", () => {
  const stage = (id: string, status: Stage["status"]): Stage => ({ id, title: id, authority: "auto", status } as unknown as Stage);
  const stages = [stage("ownership_transferred", { kind: "pending" }), stage("batch_proposed", { kind: "waiting", on: "owner", actor: "user" })];
  const html = renderToStaticMarkup(<PreparationProgress stage={stages[0]} stages={stages} />);
  expect(html).not.toContain("Action required");
  expect(html.match(/Up next/g)).toHaveLength(2);
  const done = [stage("ownership_transferred", { kind: "done" }), stages[1]];
  expect(renderToStaticMarkup(<PreparationProgress stage={done[1]} stages={done} />)).toContain("Action required");
});

it("a typed credential prerequisite is not a preparation failure line", () => {
  expect(preparationFailure({ corridor: { packages: [{ package_id: "dialectic/starter-kit", ok: false, credential_required: true, error: "Package access for this Safe needs a credential." }] } })).toBeNull();
  expect(preparationFailure({ corridor: { packages: [{ package_id: "dialectic/basic-ops", ok: false, error: "catalog unreachable" }] } })).toBe("Your packages could not be prepared. They are saved; try again in a moment.");
});

it("the idle working card names the ownership handoff as the next step when told so", () => {
  const stage = { id: "ownership_transferred", title: "Transfer", authority: "auto", status: { kind: "pending" } } as unknown as Stage;
  const html = renderToStaticMarkup(<Working stage={stage} stages={[stage]} chain="mainnet" lede="Next: hand your wallet to your approval keys. Continue setup to send the ownership transfer." />);
  expect(html).toContain("Next: hand your wallet to your approval keys.");
  // The idle line says Orbit is ready for the next step.
  expect(renderToStaticMarkup(<Working stage={stage} stages={[stage]} chain="mainnet" />)).toContain("Orbit is ready for the next step.");
});

it("an unreadable or legacy credential never opens the quote review", () => {
  expect(dominantSetupScreen(prereq({ state: "confirmed" }, cred("unreadable")), "batch_proposed", { integrationCredential: true })).toBe("credential_unreadable");
  expect(dominantSetupScreen(prereq({ state: "confirmed" }, cred("legacy_unscoped")), "batch_proposed", { integrationCredential: true })).toBe("credential_legacy");
  expect(dominantSetupScreen(prereq({ state: "broadcast_unconfirmed" }, cred("unreadable")), "ownership_transferred", { integrationCredential: true })).toBe("handoff_waiting");
});

it("a legacy unscoped key is refused with the terminal repair, never a reuse or a quote", () => {
  expect(dominantSetupScreen(prereq({ state: "confirmed" }, cred("legacy_unscoped")), "batch_proposed", { integrationCredential: true })).toBe("credential_legacy");
});

// The module is created inside the setup the user approves, so Orbit reports it not done while later steps are done; listed in
// order it must not read as skipped ("Up next" between ✓ rows).
it("leaves a module that isn't created yet out of the run list, and lists it once it is", () => {
  const stage = (id: string, status: Stage["status"]): Stage => ({ id, title: id, authority: "auto", status } as unknown as Stage);
  const rail = (module: Stage["status"]) => [stage("safe_deployed", { kind: "done" }), stage("module_deployed", module), stage("proposer_set", { kind: "done" }), stage("ownership_transferred", { kind: "done" }), stage("batch_proposed", { kind: "pending" })];
  const pending = rail({ kind: "pending" });
  const html = renderToStaticMarkup(<PreparationProgress stage={pending[4]} stages={pending} />);
  expect(html).not.toContain('data-row="module_deployed"');
  expect(html).not.toContain("Prepare module");
  const done = rail({ kind: "done" });
  expect(renderToStaticMarkup(<PreparationProgress stage={done[4]} stages={done} />)).toContain('data-row="module_deployed"');
});
