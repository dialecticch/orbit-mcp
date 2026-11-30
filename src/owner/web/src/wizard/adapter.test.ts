// The boundary's contract, exercised.
//
// Pure functions over payloads: no DOM, no layout, no clicks, no effects, no network. It proves what the adapter produces
// from a given wire shape, not how the wizard behaves in a browser.
//
// Assertions read the parsed model and its typed fields, never a rendered string, because a string can be present for
// reasons unrelated to the property being claimed.

import { describe, expect, it } from "vitest";

import { parseWizardState } from "./adapter";
import { isSignPrompt, progressLabel } from "./types";

/// A minimal well-formed stage. Tests mutate a copy; every fixture is built from this.
function stage(over: Record<string, unknown> = {}) {
  return {
    id: "safe_deployed",
    label: "Create your wallet, controlled by your approval keys",
    status: { kind: "done" },
    authority: "auto",
    receipt: { source: "verified_on_chain", detail: { safe: "0xabc" } },
    ...over,
  };
}

function payload(stages: unknown[], over: Record<string, unknown> = {}) {
  return { stages, current_stage_id: null, complete: false, payment_modes: ["operator_pays"], ...over };
}

describe("the rail is data, not an enum", () => {
  it("renders whatever list it is handed, in order", () => {
    const s = parseWizardState(
      payload([
        stage({ id: "a", label: "A" }),
        stage({ id: "b", label: "B" }),
      ]),
    );
    // The model's order and ids, not a rendered string.
    expect(s.stages.map((x) => x.id)).toEqual(["a", "b"]);
  });

  it("refuses an empty rail rather than rendering a finished-looking page", () => {
    // A blank rail would render as "nothing left to do" for a setup that has not started, so it is refused.
    expect(() => parseWizardState(payload([]))).toThrow(/EMPTY rail/);
  });

  // The field exists so the UI can offer what exists instead of guessing; defaulting it would move the guess into the surface least able to know.
  it("refuses a rail that states no payment_modes", () => {
    expect(() =>
      parseWizardState({ stages: [stage({ id: "a" })], current_stage_id: null, complete: false }),
    ).toThrow(/payment_modes/);
  });

  it("refuses an EMPTY payment_modes — no modes is not a mode", () => {
    expect(() => parseWizardState(payload([stage({ id: "a" })], { payment_modes: [] }))).toThrow(
      /payment_modes/,
    );
  });

  it("refuses a payment mode this build cannot render, rather than dropping it", () => {
    // Silently filtering an unknown mode would remove an option the machine offered.
    expect(() =>
      parseWizardState(payload([stage({ id: "a" })], { payment_modes: ["barter"] })),
    ).toThrow(/unknown payment mode/);
  });

  it("carries the stated modes through untouched", () => {
    const st = parseWizardState(
      payload([stage({ id: "a" })], { payment_modes: ["operator_pays", "user_pays"] }),
    );
    expect(st.payment_modes).toEqual(["operator_pays", "user_pays"]);
  });

  it("refuses a current_stage_id that is not in the rail", () => {
    expect(() =>
      parseWizardState(payload([stage({ id: "a" })], { current_stage_id: "ghost" })),
    ).toThrow(/not in the rail/);
  });
});

describe("authority — the centrepiece, both directions", () => {
  // A payload missing `authority` must not become a renderable rail: defaulting it to "auto" would show a stage that needs an
  // owner's signature as auto-running, and it would never advance.
  it("a payload missing authority does NOT parse into a renderable rail", () => {
    const bad = stage();
    delete (bad as Record<string, unknown>).authority;
    expect(() => parseWizardState(payload([bad]))).toThrow(/authority/);
  });

  // The mirror: the refusal is only worth having if the honoured case is actually honoured.
  it("a needs_owner_signature stage that is waiting renders as a sign prompt, never a spinner", () => {
    const s = parseWizardState(
      payload([
        stage({
          id: "batch",
          label: "Execute the setup batch",
          authority: "needs_owner_signature",
          status: { kind: "waiting", on: "sign the batch in your wallet", actor: "user" },
          receipt: null,
        }),
      ]),
    );
    const st = s.stages[0];
    expect(st.authority).toBe("needs_owner_signature");
    expect(isSignPrompt(st)).toBe(true);
  });

  it("an auto stage is never a sign prompt", () => {
    const s = parseWizardState(payload([stage({ status: { kind: "active" }, authority: "auto" })]));
    expect(isSignPrompt(s.stages[0])).toBe(false);
  });
});

describe("a skip must survive as a skip", () => {
  it("parses skipped with its reason intact", () => {
    const s = parseWizardState(
      payload([
        stage({
          id: "mandate_signed",
          status: {
            kind: "skipped",
            reason: "a signed global mandate already covers this Safe",
          },
          receipt: null,
        }),
      ]),
    );
    const st = s.stages[0];
    // The property is that it is not done: a skipped stage must not read as work that happened.
    expect(st.status.kind).toBe("skipped");
    expect(st.status.kind === "skipped" && st.status.reason).toMatch(/mandate already covers/);
  });

  it("refuses a skip with no reason", () => {
    expect(() =>
      parseWizardState(payload([stage({ status: { kind: "skipped", reason: "" }, receipt: null })])),
    ).toThrow(/silent skip/);
  });
});

describe("receipt provenance — a tick has no room to hedge", () => {
  it("keeps chain-read and disk-derived distinguishable", () => {
    const s = parseWizardState(
      payload([
        stage({ id: "a", receipt: { source: "verified_on_chain", detail: {} } }),
        stage({ id: "b", receipt: { source: "from_disk_receipt", detail: {} } }),
      ]),
    );
    expect(s.stages.map((x) => x.receipt?.source)).toEqual([
      "verified_on_chain",
      "from_disk_receipt",
    ]);
  });

  it("refuses a receipt with no source", () => {
    expect(() =>
      parseWizardState(payload([stage({ receipt: { detail: {} } })])),
    ).toThrow(/provenance/);
  });

  it("refuses an unverified receipt with no reason", () => {
    expect(() =>
      parseWizardState(payload([stage({ receipt: { source: "unverified", detail: {} } })])),
    ).toThrow(/could-not-check with no reason/);
  });
});

describe("failure names the actor", () => {
  it("carries reason and actor through", () => {
    const s = parseWizardState(
      payload([
        stage({
          status: { kind: "failed", reason: "the tx-service rejected the delegate", actor: "curator" },
          receipt: null,
        }),
      ]),
    );
    const st = s.stages[0];
    expect(st.status.kind === "failed" && st.status.actor).toBe("curator");
  });

  it("refuses an unknown actor rather than guessing whose move it is", () => {
    expect(() =>
      parseWizardState(
        payload([stage({ status: { kind: "failed", reason: "x", actor: "somebody" }, receipt: null })]),
      ),
    ).toThrow(/actor/);
  });
});

describe("complete is the machine's, not derived", () => {
  it("a rail with a skipped stage can still be complete", () => {
    // Deriving `complete` from "every stage is done" would make the UI decide whether a skip counts as finished.
    const s = parseWizardState(
      payload(
        [
          stage({ id: "a" }),
          stage({ id: "b", status: { kind: "skipped", reason: "not enabled" }, receipt: null }),
        ],
        { complete: true },
      ),
    );
    expect(s.complete).toBe(true);
    expect(s.stages.some((x) => x.status.kind === "skipped")).toBe(true);
  });
});

describe("the header counter — one rule, and it holds still", () => {
  /// The same rail twice, differing in one field: a stage flips `pending` → `skipped`. The total must not move, since a
  /// denominator that drops skips changes when the machine learns something rather than when the user achieves something.
  const rail = (last: unknown) =>
    payload([
      stage({ id: "a" }),
      stage({ id: "b", status: { kind: "pending" }, receipt: null }),
      stage({ id: "c", status: last, receipt: null }),
    ]);

  it("the total is the rail's length, whether or not a stage is skipped", () => {
    const before = progressLabel(parseWizardState(rail({ kind: "pending" })));
    const after = progressLabel(
      parseWizardState(rail({ kind: "skipped", reason: "x402 is not enabled" })),
    );
    expect(before).toMatch(/of 3 done/);
    expect(after).toMatch(/of 3 done/);
  });

  it("a skip is never counted as done", () => {
    const after = parseWizardState(rail({ kind: "skipped", reason: "x402 is not enabled" }));
    // One stage is `done`. If the skip were folded into progress this reads 2.
    expect(progressLabel(after)).toMatch(/^1 of 3 done/);
  });

  it("names the skips rather than absorbing them", () => {
    // Without this clause a finished rail carrying a skip would read "n-1 of n done" forever.
    expect(progressLabel(parseWizardState(rail({ kind: "skipped", reason: "not enabled" })))).toBe(
      "1 of 3 done · 1 skipped",
    );
  });

  it("says nothing about skips when there are none", () => {
    // The mirror: a clause that always appears carries no information.
    expect(progressLabel(parseWizardState(rail({ kind: "pending" })))).toBe("1 of 3 done");
  });
});

// Refusal samples from the shared contract: the adapter refuses them, and the endpoint must refuse to emit them too.
// `contract.test.ts` only asserts that each refusal throws, so the message is asserted here.
describe("the new refusals fire on the field they are named for", () => {
  it("`contradicted` with one side blank is refused for the MISSING SIDE", () => {
    expect(() =>
      parseWizardState(
        payload([
          stage({
            status: { kind: "contradicted", receipt_says: "0xAAA" },
            receipt: null,
          }),
        ]),
      ),
      // Not "and the chain says —": a blank half reads as `unverified`, which
      // is the one meaning this kind exists to separate.
    ).toThrow(/contradicted` without both sides/);
  });

  it("`failed` with no reason is refused for the REASON", () => {
    expect(() =>
      parseWizardState(payload([stage({ status: { kind: "failed", actor: "curator" }, receipt: null })])),
    ).toThrow(/`failed` with no reason/);
  });

  it("`failed` with no actor is refused for the ACTOR", () => {
    expect(() =>
      parseWizardState(
        payload([stage({ status: { kind: "failed", reason: "the tx-service is down" }, receipt: null })]),
      ),
      // The reason is present, so this cannot pass by refusing the reason.
    ).toThrow(/actor `undefined`/);
  });
});
