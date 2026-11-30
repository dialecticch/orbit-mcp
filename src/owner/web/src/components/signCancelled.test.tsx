import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
vi.mock("wagmi", () => ({ useAccount: () => ({}), useSignMessage: () => ({}) }));
vi.mock("@rainbow-me/rainbowkit", () => ({ ConnectButton: () => null }));
import { SignTrouble } from "./SignCeremony";

// A cancelled signature's card says what to do next and carries the Sign button.
describe("a cancelled signature", () => {
  it("says what to do next and offers Sign in the same card", () => {
    const html = renderToStaticMarkup(<SignTrouble error="You cancelled the signing request." canRetry={false} onSign={() => {}} signDisabled={false}/>);
    expect(html).toContain("Signing was cancelled.");
    expect(html).toContain("Sign again when you’re ready.");
    expect(html).toMatch(/<button[^>]*>Sign with your approval key<\/button>/);
  });
  it("keeps the other errors as they were", () => {
    const html = renderToStaticMarkup(<SignTrouble error="boom" canRetry={false} onSign={() => {}} signDisabled={false}/>);
    expect(html).toContain("That signature could not be submitted.");
    expect(html).not.toContain("Sign again when you’re ready.");
  });
  it("is what the sign screen shows, with no second Sign button beside it", () => {
    const src = readFileSync(fileURLToPath(new URL("./SignCeremony.tsx", import.meta.url)), "utf8");
    expect(src).toMatch(/<SignTrouble /);
    expect(src).toMatch(/\{!cancelled && <button className="primary" disabled=\{signDisabled\} onClick=\{connectAndSign\}>/);
  });
});
