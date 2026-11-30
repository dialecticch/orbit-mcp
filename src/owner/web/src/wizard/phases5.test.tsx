import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { PhaseSteps, SETUP_PHASES } from "./Stepper";
// Five phases: Start, Fund, Create, Approve, Protect. Choosing what the agent can use is part of Approve, so the screens that
// said "Packages" mark Approve.
it("shows the approved five phases", () => {
  expect([...SETUP_PHASES]).toEqual(["Start", "Fund", "Create", "Approve", "Protect"]);
});
it("marks Approve for the package and limits screens", () => {
  const html = renderToStaticMarkup(<PhaseSteps phase="Packages"/>);
  expect(html).toContain('data-phase-at="Approve"');
  expect(html).not.toContain(">Packages<");
});
// The bar only moves forward. Creating the agent's wallet (operator_ready, not yet waiting on funds) is the Fund phase, like
// its backup and funding that follow; the Orbit wallet after it is Create.
it("creating the agent's wallet marks Fund, so the bar never goes back from Fund to Create and back", async () => {
  const { SetupProgress } = await import("./Stepper");
  const stage = (id: string, kind: string) => ({ id, label: id, authority: "auto", status: kind === "waiting" ? { kind, actor: "user" } : { kind } });
  const rail = (opKind: string, safeKind: string) => ({ chain: "base", complete: false, operator: null,
    current_stage_id: opKind === "done" ? "safe_deployed" : "operator_ready",
    stages: [stage("collect_inputs", "done"), stage("operator_ready", opKind), stage("safe_deployed", safeKind)] });
  const at = (r: unknown) => /data-phase-at="([^"]+)"/.exec(renderToStaticMarkup(<SetupProgress state={r as never}/>))![1];
  const order = [at(rail("active", "pending")), at(rail("waiting", "pending")), at(rail("done", "pending"))];
  expect(order).toEqual(["Fund", "Fund", "Create"]);
});
