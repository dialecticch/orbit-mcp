import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { RailView } from "./Wizard";
import { SETTLE_MS, settlingSince } from "./useRail";
import type { Envelope } from "./envelope";
import type { Stage, WizardState } from "./types";

vi.hoisted(() => vi.stubGlobal("location", { href: "http://localhost/", search: "" }));

// Right after the Safe deploys (the page still asks about the network alone until it picks up the new Safe) or a batch
// executes, one read can fail for a moment. That expected gap shows no error card.

const stage = (id: string, status: Stage["status"]): Stage => ({ id, label: id, status, authority: "auto" });
const state: WizardState = {
  stages: [stage("safe_deployed", { kind: "done" }), stage("module_deployed", { kind: "pending" })],
  current_stage_id: "module_deployed", complete: false, operator: null, safe: null, tier: null, first_swap: null, payment_modes: ["operator_pays"],
};
const rail: Envelope = { outcome: "rail", chain: "base", rail: state };
const unobserved: Envelope = { outcome: "could_not_observe", chain: "base", why: "not yet", actor: "user" };
const unreachable: Envelope = { outcome: "unreachable", chain: "base", why: "down", actor: "user" };

describe("the expected short gap after a step lands", () => {
  it("starts a quiet window only when a could-not-check follows a good read", () => {
    expect(settlingSince({ env: rail, rail: state, unobservedSince: null }, unobserved, 1000)).toBe(1000);
    // The window keeps its start, so it ends even if every read fails.
    expect(settlingSince({ env: unobserved, rail: state, unobservedSince: 1000 }, unobserved, 1000 + SETTLE_MS + 1)).toBe(1000);
    expect(settlingSince({ env: rail, rail: state, unobservedSince: null }, rail, 1000)).toBeNull();
    expect(settlingSince({ env: rail, rail: state, unobservedSince: null }, unreachable, 1000)).toBeNull();
    expect(settlingSince(null, unobserved, 1000)).toBeNull();
    expect(settlingSince({ env: unreachable, rail: state, unobservedSince: null }, unobserved, 1000)).toBeNull();
  });

  const render = (settling: boolean) => renderToStaticMarkup(
    <RailView state={state} outcome={unobserved} settling={settling}
      presets={{ unavailable: "No presets in this fixture" }} onAdvance={() => {}} />);

  it("keeps the last screen, disabled, with no card while settling", () => {
    const html = render(true);
    expect(html).not.toContain("outcome-could_not_observe");
    expect(html).not.toContain('role="alert"');
    expect(html).not.toContain("hidden=\"\"");
    expect(html).toContain('disabled=""');
  });

  // The hold can last about 20 s. One quiet line says the page is still working, so it never looks frozen.
  it("says it is checking while settling, and only then", () => {
    expect(render(true)).toContain(">Checking…</p>");
    expect(render(false)).not.toContain("Checking…");
    const onRail = renderToStaticMarkup(<RailView state={state} outcome={rail} settling={false}
      presets={{ unavailable: "No presets in this fixture" }} onAdvance={() => {}} />);
    expect(onRail).not.toContain("Checking…");
  });

  it("shows the card once the gap outlasts the window", () => {
    const html = render(false);
    expect(html).toContain("outcome-could_not_observe");
    expect(html).toContain("Check again");
  });
});
