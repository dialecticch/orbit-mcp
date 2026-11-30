import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { SettingsApproval, readSettingsReview } from "./SettingsApproval";
import { NativePerpMarkets, offersSignerChoice } from "../console/NativePerpMarkets";

const TITLE = "Orbit's signer on your Hyperliquid account";
const TEXT = "After your first deposit reaches your Hyperliquid account, Orbit adds its own wallet there as a signer, so it can set stop-loss and take-profit orders for you without asking you to sign each time. Only Orbit's wallet can be added, and only for this Safe, a Safe smart wallet that you control. The signer can trade and move funds into a trading pool someone else runs, outside your limits, but it can't withdraw to another wallet. Keep only what you're ready to risk on Hyperliquid. You can remove it anytime.";
const LEAD = "When you sign this transaction in your Safe, a Safe smart wallet that you control, you also approve the settings below. You won't be asked to confirm them separately.";
const escaped = (s: string) => s.replace(/'/g, "&#x27;");

describe("package steps approved with the batch (#162)", () => {
  const review = {
    digest: `0x${"a".repeat(64)}`, root: `0x${"b".repeat(64)}`, entries: [],
    owner_text: { heading: "Settings you approve with this transaction", lead: LEAD, sections: [
      { kind: "activation_steps", title: "Also approved with this transaction", rows: [{ text: TITLE, status: "added", detail: TEXT }] },
    ] },
  };
  it("shows the section, the New tag and the signed words verbatim", () => {
    expect(readSettingsReview(review).blocked).toBe(false);
    const page = renderToStaticMarkup(<SettingsApproval value={review} chain={999} />);
    expect(page).toContain("Also approved with this transaction");
    expect(page).toContain(">New<");
    expect(page).toContain(escaped(TITLE));
    expect(page).toContain(escaped(TEXT));
    expect(page).not.toMatch(/co-?owner/i);
  });
  it("fails closed on a row whose words can't be read", () => {
    const broken = { ...review, owner_text: { ...review.owner_text, sections: [{ ...review.owner_text.sections[0], rows: [{ text: TITLE, status: "added", detail: 7 }] }] } };
    expect(readSettingsReview(broken).blocked).toBe(true);
  });
});

describe("the signer choice (#162 Q1)", () => {
  const step = { declared: true, without_signer: false, with: "With Orbit's signer: Orbit can set stop-loss and take-profit orders for you.", without: "Without Orbit's signer: Orbit can't set stop-loss or take-profit orders for you." };
  it("is offered only on first use of a package that declares the step", () => {
    expect(offersSignerChoice(step, true)).toBe(true);
    expect(offersSignerChoice(step, false)).toBe(false);
    expect(offersSignerChoice({ ...step, declared: false }, true)).toBe(false);
    expect(offersSignerChoice(undefined, true)).toBe(false);
  });
  it("defaults to with the signer, in plain words", () => {
    const page = renderToStaticMarkup(<NativePerpMarkets safe="hyper" active={[]} baselineRoot={`0x${"0".repeat(64)}`} initializeCash stepChoice={step} enabled onActivated={async () => {}} />);
    expect(page).toContain(escaped(step.with));
    expect(page).toMatch(/type="checkbox" checked=""/);
    const later = renderToStaticMarkup(<NativePerpMarkets safe="hyper" active={[]} baselineRoot={`0x${"0".repeat(64)}`} initializeCash={false} stepChoice={step} enabled onActivated={async () => {}} />);
    expect(later).not.toContain(escaped(step.with));
  });
});
