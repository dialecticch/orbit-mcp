// Facts of the working-kit screen, asserted on the pure functions the card renders from.
// The suite renders no DOM; whether the strings reach the screen is covered by the browser pass.

import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import { createElement } from "react";
import { Complete, depositLine, firstActionReady, planLine } from "./Complete";
import type { WizardState } from "./types";

function state(over: Partial<WizardState> = {}): WizardState {
  return {
    stages: [],
    current_stage_id: null,
    payment_modes: ["operator_pays"],
    operator: null,
    complete: true,
    safe: null,
    tier: null,
    first_swap: null,
    ...over,
  };
}

describe("the deposit address comes from the field or is not claimed at all", () => {
  // A canonical dummy: web sources may contain only repeated-character addresses, enforced by the allowlist guard.
  const SAFE = "0x5555555555555555555555555555555555555555";

  it("names the Safe when the machine states one", () => {
    const d = depositLine(state({ safe: SAFE }));
    expect(d.address).toBe(SAFE);
    expect(d.note).toContain("wallet shown below");
  });

  it("with no safe on the wire, points at where the address lives and invents none", () => {
    const d = depositLine(state());
    expect(d.address).toBeNull();
    // The pointer names real sources rather than a guess.
    expect(d.note).toContain("list_safes");
    expect(d.note).not.toMatch(/0x[0-9a-fA-F]{6}/);
  });
});

describe("the plan line separates `never asked` from an answer", () => {
  it("shows the recorded tier verbatim", () => {
    expect(planLine(state({ tier: "pro" }))).toBe("Plan: pro");
  });

  it("says the question was never asked rather than naming a tier", () => {
    const line = planLine(state());
    expect(line).toContain("No plan was recorded");
    for (const tier of ["free", "basic", "pro"]) {
      expect(line).not.toContain(`Plan: ${tier}`);
    }
  });
});

it("completion does not invent readiness when only the rail is complete", () => {
  const html=renderToStaticMarkup(createElement(Complete,{state:state(),onManage:()=>{}}));
  expect(html).toContain("Not reported");
  expect(html).toContain("Open console");
  expect(html).toContain("Check execution readiness");
  expect(html).not.toContain("Your agent is ready");
  expect(html).not.toContain("Copy example prompt");
  expect(html).not.toContain("recorded steps above");
  expect(html).not.toContain("read-only Orbit");
});

it("completion reports real outstanding prerequisites without treating a quote as execution", () => {
  const html=renderToStaticMarkup(createElement(Complete,{state:state({first_swap:{state:"available"}}),readiness:{safe_address:"0x1111111111111111111111111111111111111111",machine:"test",chain:"base",credential_saved:false,execution_confirmed:false,packages_ready:false,composition_available:true,can_generate:false,missing_packages:["starter"],next:"prepare"},onCheck:()=>{}}));
  expect(html).toContain("Not confirmed");expect(html).toContain("Packages not ready");expect(html).toContain("starter");
  expect(html).not.toContain("Your agent is ready");
  expect(html).toContain("Check execution readiness");
  expect(html).toContain("Check setup status");
  expect(html).not.toContain("Check readiness in Manage");
});


describe("first-action evidence gates the completion claim", () => {
  const prompt = "Swap 0.001 WETH from my Base Safe into USDC.";
  it("requires successful evidence, a prompt and a fresh finite expiry", () => {
    for (const action of [null, {ready:false,reason:"Fund your Safe",prompt,expires_in_s:30},
      {ready:true,reason:"checked",expires_in_s:30}, {ready:true,reason:"checked",prompt},
      {ready:true,reason:"checked",prompt,expires_in_s:Infinity,checked_at:new Date().toISOString()},
      {ready:true,reason:"checked",prompt,expires_in_s:30,checked_at:"not-a-date"},
      {ready:true,reason:"checked",prompt,expires_in_s:30},
      {ready:true,reason:"checked",prompt,expires_in_s:30,checked_at:new Date(Date.now()-60_000).toISOString()},
      {ready:true,reason:"checked",prompt,expires_in_s:0}, {ready:true,reason:"checked",prompt,expires_in_s:-1}]) {
      expect(firstActionReady(action)).toBe(false);
      const html=renderToStaticMarkup(createElement(Complete,{state:state(),firstAction:action,onManage:()=>{}}));
      expect(html).not.toContain("Your agent is ready");
      expect(html).not.toContain(prompt);
      expect(html).not.toContain("Copy example prompt");
    }
  });
  it("shows the actual fresh eligible prompt and console action", () => {
    const action={ready:true,reason:"Quoted and simulated",prompt,expires_in_s:30,checked_at:new Date().toISOString()};
    expect(firstActionReady(action)).toBe(true);
    const html=renderToStaticMarkup(createElement(Complete,{state:state(),firstAction:action,onManage:()=>{}}));
    expect(html).toContain("Your agent is ready");expect(html).toContain(prompt);
    expect(html).toContain("Copy example prompt");expect(html).toContain("Open console");
    expect(html).toContain("checks again before execution");
  });
  it("preserves a concrete funding blocker without presenting an example", () => {
    const html=renderToStaticMarkup(createElement(Complete,{state:state(),firstAction:{ready:false,reason:"Fund the Safe with an eligible token."},onManage:()=>{}}));
    expect(html).toContain("Fund the Safe with an eligible token.");
    expect(html).not.toContain("Your agent is ready");expect(html).not.toContain("Copy example prompt");
  });
});
