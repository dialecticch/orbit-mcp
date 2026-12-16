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
// The bar only moves forward. Creating the agent's wallet and saving its backup stay in Start (owner, 2 Dec); Fund lights
// when the page asks for the gas (the wallet exists, or the stage waits for the owner's funds); the Orbit wallet after it is
// Create. Never Start → Fund → Start.
it("Start lasts through creating the agent's wallet and its backup; Fund begins with the gas", async () => {
  const { SetupProgress } = await import("./Stepper");
  const stage = (id: string, kind: string) => ({ id, label: id, authority: "auto", status: kind === "waiting" ? { kind, actor: "user" } : { kind } });
  const rail = (opKind: string, safeKind: string, operator: string | null) => ({ chain: "base", complete: false, operator,
    current_stage_id: opKind === "done" ? "safe_deployed" : "operator_ready",
    stages: [stage("collect_inputs", "done"), stage("operator_ready", opKind), stage("safe_deployed", safeKind)] });
  const at = (r: unknown) => /data-phase-at="([^"]+)"/.exec(renderToStaticMarkup(<SetupProgress state={r as never}/>))![1];
  const agent = "0x" + "2".repeat(40);
  const order = [at(rail("active", "pending", null)), at(rail("pending", "pending", agent)), at(rail("waiting", "pending", agent)), at(rail("waiting", "pending", null)), at(rail("done", "pending", agent))];
  expect(order).toEqual(["Start", "Fund", "Fund", "Fund", "Create"]);
});
// The screens around the agent's wallet (create it, save its backup, reconnect a saved one) say Start, not Fund.
it("the agent-wallet and backup screens mark Start", async () => {
  const { readFileSync } = await import("node:fs");
  const wizard = readFileSync(new URL("./Wizard.tsx", import.meta.url), "utf8");
  for (const marker of ["<StopKeystore chain={chain}", "backupHoldsSetup(recovery) ? <RecoveryBackup onSaved={recoveryCompleted} />", "{recovery === null ? <p role=\"status\">Checking recovery backup…</p>"]) {
    const at = wizard.indexOf(marker);
    expect(at, marker).toBeGreaterThan(0);
    const sitting = wizard.lastIndexOf("<SetupSitting", at);
    expect(wizard.slice(sitting, at)).toContain('phase="Start"');
  }
});
// Adding a network calls the third phase "Add"; first setup keeps "Create". The phase keys do not change.
it("adding a network says Add where first setup says Create", async () => {
  const { AddNetworkPhases } = await import("./Stepper");
  const words = (html: string) => [...html.matchAll(/<li[^>]*>([^<]+)<\/li>/g)].map(m => m[1]);
  const first = renderToStaticMarkup(<PhaseSteps phase="Create"/>);
  expect(words(first)).toEqual(["Start", "Fund", "Create", "Approve", "Protect"]);
  const added = renderToStaticMarkup(<AddNetworkPhases.Provider value><PhaseSteps phase="Create"/></AddNetworkPhases.Provider>);
  expect(words(added)).toEqual(["Start", "Fund", "Add", "Approve", "Protect"]);
  expect(added).toContain('data-phase-at="Create"');
  expect(words(renderToStaticMarkup(<PhaseSteps phase="Start" addNetwork/>))[2]).toBe("Add");
});
