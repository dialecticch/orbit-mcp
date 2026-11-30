import { act, create } from "react-test-renderer";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { preparationFailure, paidAccessWait, simulationNote, PAID_WAIT_WORDS } from "./envelope";
import { walletCreated } from "./setupIntegration";
import { SetupAllows } from "./SetupReview";
import { SigningCard } from "./Signing";
import type { SetupEffectReview } from "./setupIntegration";
import type { Stage } from "./types";
// The page side of the paid-access wait, installed-package, simulation-unverified and related stop words.

it("O2: lists every selected package once, gas and transfer lines included", async () => {
  const review = { operator: "0x" + "4".repeat(40), guardian: null, calls: [],
    packages: [["dialectic/starter-kit", true], ["dialectic/subscription-payment-rail", true], ["dialectic/orbit-free", false], ["dialectic/gas-top-up", false], ["dialectic/erc20-transfers", false]].map(([id, required]) => ({ id, name: String(id), version: "1", required })),
    permissions: [{ position_id: "1", description: "", instruction_key: "gas-top-up", source: "package:dialectic/gas-top-up", vars: { amount: "500000000000000", to: "${config.operator_address}" } }] } as unknown as SetupEffectReview;
  let view!: ReturnType<typeof create>;
  await act(async () => { view = create(<SetupAllows review={review} tokens={null} chain="base" unit="ETH"/>); });
  const names = view.root.findAll(n => n.props.className === "setup-allows-name").map(n => [n.props.children].flat().join(""));
  expect(names).toHaveLength(5);
  expect(new Set(names).size).toBe(5);
  const words = (n: unknown): string => typeof n === "string" ? n : Array.isArray(n) ? n.map(words).join("") : n && typeof n === "object" ? words((n as { children?: unknown }).children ?? "") : "";
  expect(words(view.toJSON())).toContain("0.0005 ETH each to");
});

it("O4: a wallet whose module is skipped (created in the approval) counts as created", () => {
  const st = (id: string, kind: string) => ({ id, status: { kind } }) as unknown as Stage;
  expect(walletCreated([st("safe_deployed", "done"), st("module_deployed", "skipped")])).toBe(true);
  expect(walletCreated([st("safe_deployed", "done"), st("module_deployed", "done")])).toBe(true);
  expect(walletCreated([st("safe_deployed", "pending"), st("module_deployed", "skipped")])).toBe(false);
  expect(walletCreated(undefined)).toBe(false);
});

it("O10: says why the batch wasn't test-run, and offers a re-run only where it can help", () => {
  const body = (code: string) => ({ sim: "NOT verified (x)", simulation_unverified: { code, owner_words: `Words for ${code}.`, next: "agent" } });
  expect(simulationNote(body("simulation_slow"), null)).toEqual({ words: "Words for simulation_slow.", retry: true });
  expect(simulationNote(body("simulator_missing"), null)).toEqual({ words: "Words for simulator_missing.", retry: false });
  expect(simulationNote(body("dev_connection"), null)?.retry).toBe(false);
  // The latest re-run's own reason wins.
  expect(simulationNote(body("simulation_slow"), { status: "unverified", unverified: { code: "simulator_missing", owner_words: "Newer.", next: "" } } as never)).toEqual({ words: "Newer.", retry: false });
  // Older servers: no typed reason, the old line and a re-run.
  expect(simulationNote({ sim: "NOT verified (x)" }, null)).toEqual({ words: null, retry: true });
  expect(simulationNote({ sim: "verified" }, null)).toBeNull();
});

it("O3: a paid package still waiting for the code's access is a short wait, not a failure", () => {
  const report = { corridor: { composed: { ok: false, code: "paid_access_pending", package_id: "dialectic/orbit-basic", error: "x" } } };
  expect(preparationFailure(report)).toBeNull();
  expect(paidAccessWait(report)).toBe(PAID_WAIT_WORDS("Basic"));
  expect(paidAccessWait({ corridor: { composed: { ok: false, code: "instruction_key_collision" } } })).toBeNull();
});

it("O3: the server's waiting words show with the chosen packages", () => {
  const st = { id: "mandate_signed", label: "Limits", authority: "needs_owner_signature", status: { kind: "waiting", actor: "user", on: "sign" } } as unknown as Stage;
  const html = renderToStaticMarkup(<SigningCard st={st} stages={[st]} presets={{ unavailable: "x" } as never} mandateWhy="why" packages={["dialectic/starter-kit"]} onChangePackages={() => {}} packagesNote="Basic is added once your access code is confirmed."/>);
  expect(html).toContain("Basic is added once your access code is confirmed.");
});
it("O3: preparing waits for the code's access without running again by itself, and offers Try again or choosing without it", async () => {
  const { PreparePackages } = await import("./PreparePackages");
  const onRun = () => { ran++; }; let ran = 0;
  const readiness = { chain: "base", safe_address: "0x" + "1".repeat(40), credential_saved: true, packages_ready: true, composition_available: false, selection_error: null } as never;
  let view!: ReturnType<typeof create>;
  await act(async () => { view = create(<PreparePackages readiness={readiness} running={false} canRun onRun={onRun} onBack={() => {}} paidWait="Your access code’s Basic access isn’t confirmed yet. Try again in a few minutes, or choose again without it. Nothing was sent."/>); });
  expect(ran).toBe(0);
  const labels = view.root.findAllByType("button").map(b => [b.props.children].flat().join(""));
  expect(labels).toEqual(expect.arrayContaining(["Try again", "Choose again without it"]));
  expect(JSON.stringify(view.toJSON())).toContain("isn’t confirmed yet");
  expect(JSON.stringify(view.toJSON())).not.toContain("needs attention");
});
it("O10 (ov-server2): Orbit's own retry flag decides whether testing again is offered", () => {
  const body = (retry: boolean) => ({ sim: "NOT verified (x)", simulation_unverified: { code: "setup_checks_failed", owner_words: "Don't approve; prepare again.", next: "", retry } });
  expect(simulationNote(body(false) as never, null)?.retry).toBe(false);
  expect(simulationNote(body(true) as never, null)?.retry).toBe(true);
});
