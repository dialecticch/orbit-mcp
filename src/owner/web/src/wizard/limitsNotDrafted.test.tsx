import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { LIMITS_NOT_DRAFTED, Working } from "./Working";
import { isSignPrompt, type Stage } from "./types";

// With no mandate proposal, the machine reports the mandate step as not done yet. The wizard says what is being prepared
// and offers no signature.
describe("the mandate step before a proposal exists", () => {
  const st: Stage = { id: "mandate_signed", label: "Sign the mandate", authority: "needs_owner_signature", status: { kind: "pending" } };

  it("is not a sign prompt", () => {
    expect(isSignPrompt(st)).toBe(false);
  });

  it("says what is prepared next and that nothing is there to sign", () => {
    const html = renderToStaticMarkup(<Working stage={st} stages={[st]} chain="base"/>);
    expect(html).toContain(LIMITS_NOT_DRAFTED);
    expect(html).toContain("nothing to sign yet");
    expect(html).not.toContain("Review and sign");
  });

  it("other pending steps keep the plain line", () => {
    const other: Stage = { ...st, id: "batch_proposed" };
    // The idle line says Orbit is ready for the next step (the create step has its own words).
    expect(renderToStaticMarkup(<Working stage={other} stages={[other]} chain="base"/>)).toContain("Orbit is ready for the next step.");
  });
});
