import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
vi.mock("wagmi", () => ({ useAccount: () => ({}), useSignMessage: () => ({}) }));
vi.mock("@rainbow-me/rainbowkit", () => ({ ConnectButton: () => null }));
import { OwnerGuard } from "./SignCeremony";

const WHO = "One signature activates this mandate. Sign with an approval key you control that is on every wallet it covers.";
const ADDR = `0x${"a".repeat(40)}`;

// The pre-sign guard says who signs a global mandate,
// and why this wallet cannot.
describe("the pre-sign owner guard", () => {
  it("shows who signs a global mandate", () => {
    const html = renderToStaticMarkup(<OwnerGuard schema="g1" isOwner={true} address={ADDR} owners={{ machine: "g", safe: "s", owners: [ADDR], who_signs: WHO }}/>);
    expect(html).toContain(WHO);
  });
  it("says a wallet that owns some but not all Safes cannot activate", () => {
    const html = renderToStaticMarkup(<OwnerGuard schema="g1" isOwner={false} address={ADDR} owners={{ machine: "g", safe: "s", owners: [], who_signs: WHO }}/>);
    expect(html).toContain("This account isn’t an approval key for every wallet this mandate covers; switch accounts.");
    expect(html).not.toContain("isn’t an approval key;");
  });
  it("gives the plain reason when a Safe is not run on this computer", () => {
    const note = "Orbit cannot confirm this wallet owns elsewhere, because this computer does not run that Safe. Sign from the Orbit that runs every Safe this mandate covers. Nothing was activated.";
    const html = renderToStaticMarkup(<OwnerGuard schema="g1" isOwner={false} address={ADDR} owners={{ machine: "g", safe: "s", owners: [], note, who_signs: WHO }}/>);
    expect(html).toContain("because this computer does not run that Safe");
    expect(html).not.toContain("switch accounts");
  });
  it("keeps the per-chain wording", () => {
    const html = renderToStaticMarkup(<OwnerGuard schema="per_chain" isOwner={false} address={ADDR} owners={{ machine: "m", safe: "s", owners: ["0x1"] }}/>);
    expect(html).toContain("This account isn’t an approval key; switch accounts.");
  });
});
