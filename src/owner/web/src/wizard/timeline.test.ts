// The receipt timeline: each row's one-line note must exist exactly where a state carries a fact of its own.

import { describe, expect, it } from "vitest";

import { rowNote } from "./Working";
import type { Stage } from "./types";

describe("rowNote speaks exactly where a state carries its own fact", () => {
  const stage = (status: Stage["status"]): Stage => ({
    id: "x",
    label: "L",
    status,
    authority: "auto",
  });

  it("waiting says who is waited on, never the agent's own sentence", () => {
    expect(rowNote(stage({ kind: "waiting", on: "funds to land", actor: "user" }))).toBe("waiting for you");
    expect(rowNote(stage({ kind: "active" }))).toBe("running now");
  });

  it("the machine's own words ride the not-fine rows verbatim", () => {
    expect(rowNote(stage({ kind: "failed", reason: "the RPC refused", actor: "kit" }))).toBe(
      "the RPC refused",
    );
    expect(rowNote(stage({ kind: "skipped", reason: "already owned" }))).toContain("already owned");
    expect(
      rowNote(stage({ kind: "could_not_observe", why: "no provider", actor: "user" })),
    ).toContain("no provider");
  });

  it("done and pending stay silent — seven 'queued's is the repetition this replaced", () => {
    expect(rowNote(stage({ kind: "done" }))).toBeNull();
    expect(rowNote(stage({ kind: "pending" }))).toBeNull();
  });
});
