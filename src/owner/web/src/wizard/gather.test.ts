// The gather screen: the budget and the cost-honesty rules.

import { describe, expect, it } from "vitest";

import { d6IsAStop, d6Line, gatherProblems, STOP_TABLE, stopCount } from "./Gather";
import type { GatherAnswers } from "./Gather";
import { showProblems } from "./GatherForm";

const OK: GatherAnswers = {
  hasSafe: false,
  safeAddress: "",
  rpcProfile: "private",
  rpcUrl: "https://base-mainnet.g.alchemy.com/v2/example",
  signers: ["0x1111111111111111111111111111111111111111"],
  threshold: 1,
  tier: "free",
  balanceAnchor: "10000",
  preset: "cautious",
};

describe("D6 costs a stop only when it is a real choice", () => {
  // The budget is capability-dependent (`payment_modes` is on the wire so this number cannot be answered wrongly).
  // No total is written here: the two configurations must differ by exactly one, only through the conditional payment-mode row.
  it("one mode is not a question", () => {
    expect(d6IsAStop(["operator_pays"])).toBe(false);
  });

  it("two modes is a question, and it is worth exactly one stop", () => {
    expect(d6IsAStop(["operator_pays", "user_pays"])).toBe(true);
    expect(stopCount(["operator_pays", "user_pays"])).toBe(stopCount(["operator_pays"]) + 1);
  });

  it("the count is the table's sum — no magic base to drift", () => {
    for (const modes of [["operator_pays"], ["operator_pays", "user_pays"]] as const) {
      const summed = STOP_TABLE.reduce((n, row) => n + row.counts([...modes]), 0);
      expect(stopCount([...modes])).toBe(summed);
    }
  });

  it("every non-D6 row is capability-independent", () => {
    // The mirror: a second conditional row would change the budget's meaning, and this makes that a failing test.
    for (const row of STOP_TABLE) {
      if (row.stop.startsWith("D6")) continue;
      expect(row.counts(["operator_pays"]), row.stop).toBe(
        row.counts(["operator_pays", "user_pays"]),
      );
    }
  });

  it("the table's rows are the spec's rows", () => {
    // Names, not counts: the budget table and this one must list the same stops.
    expect(STOP_TABLE.map((r) => r.stop)).toEqual([
      "D2 Safe have/new",
      "D-rpc connection profile",
      "D3 signers + threshold",
      "D4 tier",
      "D5 balance anchor B",
      "D5 preset pick",
      "D6 payment",
      "review confirm",
    ]);
  });

  it("states how the key is paid for when there is no choice", () => {
    expect(d6Line(["operator_pays"])).toMatch(/your agent pays/i);
    expect(d6Line(["user_pays"])).toMatch(/your own wallet/i);
  });

  it("refuses to write a single-mode line when there are several", () => {
    // Silently picking one to describe would tell the user something untrue about a choice they still have.
    expect(() => d6Line(["operator_pays", "user_pays"])).toThrow();
  });
});

describe("the form says WHICH answer is wrong, never just 'invalid'", () => {
  it("accepts a well-formed set", () => {
    expect(gatherProblems(OK)).toEqual([]);
  });

  it("names a malformed Safe address, but only when they said they have one", () => {
    expect(gatherProblems({ ...OK, hasSafe: true, safeAddress: "not-an-address" })).toHaveLength(1);
    // Default route is no Safe: an empty address must not be an error there.
    expect(gatherProblems({ ...OK, hasSafe: false, safeAddress: "" })).toEqual([]);
  });

  it("catches a threshold no set of owners could ever meet", () => {
    // The Safe would be permanently unusable: worth catching before any money moves.
    const p = gatherProblems({ ...OK, threshold: 3 });
    expect(p.join(" ")).toMatch(/could never be used/);
  });

  it("requires at least one owner", () => {
    expect(gatherProblems({ ...OK, signers: [""] }).join(" ")).toMatch(/at least one approval key/i);
  });

  it("counts malformed owner addresses rather than reporting one", () => {
    const p = gatherProblems({ ...OK, signers: ["0xnope", "0xalsonope"] });
    expect(p.join(" ")).toMatch(/2 owner addresses/);
  });

  it("catches a duplicated owner BEFORE the money moment", () => {
    // The chain checks this after: a duplicate owner reverts at Safe deployment, once the user has funded.
    const a = "0x1111111111111111111111111111111111111111";
    const p = gatherProblems({ ...OK, signers: [a, a], threshold: 1 });
    expect(p.join(" ")).toMatch(/listed twice/);
  });

  it("duplicate detection is case-insensitive — 0xAA and 0xaa are one wallet", () => {
    // Both spellings are canonical dummies and lowercased they are the same wallet.
    const lower = `0x${"a".repeat(40)}`;
    const upper = `0x${"A".repeat(40)}`;
    const p = gatherProblems({ ...OK, signers: [lower, upper], threshold: 1 });
    expect(p.join(" ")).toMatch(/listed twice/);
  });

  it("distinct owners are not flagged as duplicates", () => {
    // The mirror, so the dedup cannot pass by flagging everything.
    const p = gatherProblems({
      ...OK,
      signers: [
        "0x1111111111111111111111111111111111111111",
        "0x2222222222222222222222222222222222222222",
      ],
      threshold: 1,
    });
    expect(p).toEqual([]);
  });

  it("a private connection without an address is refused; public is not", () => {
    expect(gatherProblems({ ...OK, rpcProfile: "private", rpcUrl: "" }).join(" ")).toMatch(
      /private connection/i,
    );
    expect(gatherProblems({ ...OK, rpcProfile: "public", rpcUrl: "" })).toEqual([]);
  });
});

describe("D5's answers gate the submit with sentences", () => {
  it("the OK fixture passes whole", () => {
    expect(gatherProblems(OK)).toEqual([]);
  });

  it("an empty anchor says what the number is FOR", () => {
    const p = gatherProblems({ ...OK, tier: "basic", balanceAnchor: "" });
    expect(p.some((s) => s.includes("safety caps are sized from it"))).toBe(true);
  });

  it("a zero or non-numeric anchor is refused by shape — the machine's parser stays the authority", () => {
    for (const bad of ["0", "0.0", "ten grand", "-5", "1,000"]) {
      const p = gatherProblems({ ...OK, tier: "basic", balanceAnchor: bad });
      expect(p.some((s) => s.includes("plain positive number")), bad).toBe(true);
    }
  });

  it("a plain decimal passes", () => {
    for (const ok of ["10000", "2500.50", "0.5"]) {
      expect(gatherProblems({ ...OK, tier: "basic", balanceAnchor: ok })).toEqual([]);
    }
  });

  it("no preset picked is a sentence, not a silently disabled button", () => {
    const p = gatherProblems({ ...OK, tier: "basic", preset: "" });
    expect(p.some((s) => s.includes("safety presets"))).toBe(true);
  });
});

describe("the problem list waits for the reader", () => {
  it("stays hidden on first paint, when every problem is true and none is news", () => {
    expect(showProblems(false, ["Add at least one owner — these are the addresses…"])).toBe(false);
  });

  it("appears once the reader has touched a control", () => {
    expect(showProblems(true, ["Add at least one owner — these are the addresses…"])).toBe(true);
  });

  it("stays hidden when there is nothing to say, touched or not", () => {
    expect(showProblems(true, [])).toBe(false);
    expect(showProblems(false, [])).toBe(false);
  });
});


describe("free setup needs no mandate answers", () => {
  it("accepts owner inputs without a preset or balance anchor", () => {
    expect(gatherProblems({ ...OK, tier: "free", preset: "", balanceAnchor: "" })).toEqual([]);
  });
  it("rejects fractional and non-finite thresholds before a request", () => {
    for (const threshold of [1.5, NaN, Infinity]) {
      expect(gatherProblems({ ...OK, threshold }).join(" ")).toContain("whole number");
    }
  });
});

it('rejects zero and the Safe sentinel owner before final submission',()=>{
 for(const signers of [['0x'+'0'.repeat(40)],['0x'+'0'.repeat(39)+'1']])expect(gatherProblems({...OK,signers}).join(' ')).toContain('zero and reserved');
});
