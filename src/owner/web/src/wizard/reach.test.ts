// Does the recommended path reach the action: this walks the machine's own payload for the key stop and asks what the screen
// would put in front of the reader, and prints what it examined so a run that examined nothing cannot read as a pass.
//
// Not measured here: the rendered DOM (the suite has no jsdom), and the shipped bundle that `page.rs` embeds (the
// `owner-page` CI job ties the TypeScript sources to it).

import { describe, expect, it } from "vitest";

import { parseWizardState } from "./adapter";
import { keystoreStopActions } from "./keystoreStop";
import type { Stage } from "./types";

/// The rail a first-time user gets after answering the questions: inputs recorded, and every chain-reading stage unreadable
/// because there is no operator key to predict the Safe address from. `operator` is null, the one cause.
const NO_KEY_YET = {
  stages: [
    {
      id: "collect_inputs",
      label: "Record your approval keys and threshold",
      status: { kind: "done" },
      authority: "auto",
      receipt: { source: "from_disk_receipt", facts: {} },
    },
    {
      id: "operator_ready",
      label: "Create the operator key and fund it",
      status: {
        kind: "could_not_observe",
        why:
          "no operator address is configured (no [signer] keystore), so the Safe this run would " +
          "deploy cannot be predicted and the chain cannot be asked about this step — it is " +
          "unknown, not undone",
        actor: "user",
      },
      authority: "auto",
      receipt: null,
    },
    {
      id: "safe_deployed",
      label: "Create your wallet, controlled by your approval keys",
      status: { kind: "could_not_observe", why: "same cause", actor: "user" },
      authority: "auto",
      receipt: null,
    },
  ],
  current_stage_id: "operator_ready",
  payment_modes: ["operator_pays"],
  operator: null,
  complete: false,
};

/// Everything the reader could act on at a stop, as ids, from the same producer the screen renders from.
function offersAt(st: Stage, operator: string | null): string[] {
  return keystoreStopActions(st, operator);
}

describe("the recommended path reaches the key action", () => {
  it("walks the machine's own dead-end payload and arrives with something to do", () => {
    const w = parseWizardState(NO_KEY_YET);

    // Control 1: the walk got somewhere specific; every assertion below is about a stage.
    const st = w.stages.find((s) => s.id === w.current_stage_id);
    expect(st, "the machine's current_stage_id is not in its own rail").toBeDefined();
    expect(st!.id).toBe("operator_ready");
    expect(st!.status.kind).toBe("could_not_observe");
    console.log(`walk reached: ${st!.id} (${st!.status.kind}), rail of ${w.stages.length} stages`);

    // Control 2: the cause is the one this stop is for; the rail says it in a field, so the screen never reads the sentence.
    expect(w.operator).toBeNull();

    // The assertion: zero offers is a dead end.
    const offers = offersAt(st!, w.operator);
    console.log(`actions offered at the stop: ${offers.length} — ${JSON.stringify(offers)}`);
    expect(
      offers.length,
      "the key stage offers the reader NOTHING — this is the dead end, and a passing " +
        "button test would not have seen it",
    ).toBeGreaterThan(0);
    expect(offers).toContain("create-operator-keystore");
  });

  it("offers nothing once a key exists, so the assertion above discriminates", () => {
    const w = parseWizardState({
      ...NO_KEY_YET,
      operator: "0x2222222222222222222222222222222222222222",
    });
    const st = w.stages.find((s) => s.id === w.current_stage_id)!;
    const offers = offersAt(st, w.operator);
    console.log(`with a key present, actions offered: ${offers.length}`);
    expect(
      offers.length,
      "a stop that offers key creation whatever the state is not reachability, it is a " +
        "button that is always on",
    ).toBe(0);
  });

  it("offers nothing at a stage this stop is not about", () => {
    const w = parseWizardState(NO_KEY_YET);
    const other = w.stages.find((s) => s.id === "safe_deployed")!;
    expect(offersAt(other, w.operator)).toEqual([]);
  });
});
