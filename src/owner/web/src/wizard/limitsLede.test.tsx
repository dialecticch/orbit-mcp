import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { SigningCard } from "./Signing";
import type { Stage } from "./types";
// One plain line says what the limits are for, before the presets are read.
it("says what the limits cap, right under the heading", () => {
  const st = { id: "mandate_signed", label: "Limits", authority: "needs_owner_signature", status: { kind: "waiting", actor: "user", on: "sign" } } as unknown as Stage;
  const html = renderToStaticMarkup(<SigningCard st={st} stages={[st]} presets={{ unavailable: "x" } as never} mandateWhy="why" onLimitsReady={() => {}} />);
  expect(html).toContain("Limits cap what your agent can do with your Orbit wallet, such as how much it can move in one action or in a day. Orbit refuses anything outside them.");
});

// In a first setup the limits screen is the first half of Approve: the same heading, the chosen packages with Change, then
// the care level and "Continue to approve".
it("frames the limits as part of Approve when the chosen packages are known", async () => {
  const { act, create } = await import("react-test-renderer");
  const st = { id: "mandate_signed", label: "Limits", authority: "needs_owner_signature", status: { kind: "waiting", actor: "user", on: "sign" } } as unknown as Stage;
  const onChange = () => { changed++; }; let changed = 0;
  let view!: ReturnType<typeof create>;
  await act(async () => { view = create(<SigningCard st={st} stages={[st]} presets={{ unavailable: "x" } as never} mandateWhy="why" onLimitsReady={() => {}} packages={["dialectic/starter-kit", "dialectic/gas-top-up"]} onChangePackages={onChange} />); });
  const text = JSON.stringify(view.toJSON());
  expect(text).toContain("Approve your setup.");
  expect(text).toContain("What your agent can use");
  expect(text).toContain("Gas Top Up");
  // Before the approval that creates the wallet's limits, one line says swaps may pay a fee that follows the plan; no figure.
  expect(text).toContain("Swaps may pay a fee, depending on your Orbit plan. Your agent shows it before each swap.");
  expect("Swaps may pay a fee, depending on your Orbit plan. Your agent shows it before each swap.").not.toMatch(/\d/);
  const change = view.root.findAllByType("button").find(b => [b.props.children].flat().join("") === "Change")!;
  await act(async () => { change.props.onClick(); });
  expect(changed).toBe(1);
  await act(async () => view.unmount());
});

// No flicker: before Orbit's readiness read lands, a first setup's limits step already reads as Approve and offers nothing
// to click; it never flashes "Sign your agent's limits." first.
it("holds the Approve framing, with nothing to click, until readiness is read", () => {
  const st = { id: "mandate_signed", label: "Limits", authority: "needs_owner_signature", status: { kind: "waiting", actor: "user", on: "sign" } } as unknown as Stage;
  const html = renderToStaticMarkup(<SigningCard st={st} stages={[st]} onCeremonies={() => {}} mandateWhy={null} onChangePackages={() => {}} readinessKnown={false} />);
  expect(html).toContain("Approve your setup.");
  expect(html).not.toContain("Sign your agent");
  expect(html).not.toContain("<button");
  // Add-network (no Change) and a read that has landed keep their own words.
  expect(renderToStaticMarkup(<SigningCard st={st} stages={[st]} onCeremonies={() => {}} mandateWhy={null} readinessKnown={false} />)).toContain("Sign your agent’s limits.");
  expect(renderToStaticMarkup(<SigningCard st={st} stages={[st]} onCeremonies={() => {}} mandateWhy={null} onChangePackages={() => {}} readinessKnown />)).toContain("Sign your agent’s limits.");
});

// In a first setup the limits are signed on Approve in the wizard; the card never sends the user to the console to sign.
it("never offers the console's Review and sign in a first setup", () => {
  const st = { id: "mandate_signed", label: "Limits", authority: "needs_owner_signature", status: { kind: "waiting", actor: "user", on: "sign" } } as unknown as Stage;
  const html = renderToStaticMarkup(<SigningCard st={st} stages={[st]} onCeremonies={() => {}} mandateWhy={null} onChangePackages={() => {}} readinessKnown />);
  expect(html).not.toContain("Review and sign");
  expect(html).toContain("Getting your approval ready");
  // Elsewhere (no first-setup framing) the console route stays.
  expect(renderToStaticMarkup(<SigningCard st={st} stages={[st]} onCeremonies={() => {}} mandateWhy={null} readinessKnown />)).toContain("Review and sign");
});
