import {vi} from 'vitest';
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { Proposer } from "./Proposer";
import type { Stage } from "./types";
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:false}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:vi.fn()})}));
const safe = "0x1111111111111111111111111111111111111111";
const operator = "0x2222222222222222222222222222222222222222";
const why = "Safe’s monthly API quota is exhausted. Wait for the quota reset or resolve the service account limit. Refreshing setup or registering the proposer again will not restore quota.";
const unknown: Stage = { id: "proposer_set", label: "Proposer", authority: "auto", status: { kind: "could_not_observe", why, actor: "kit" } };
const humans = { operatorIsOwner: false, humanOwnerCount: 2 };
it.each([["base", "base"], ["mainnet", "eth"]])("keeps review context when the first %s proposer read hits monthly quota", (_chain, prefix) => {
  // No preceding waiting/success render or cached registration evidence.
  const html = renderToStaticMarkup(<Proposer stage={unknown} safe={safe} operator={operator} owners={humans}/>);
  void prefix; expect(html).not.toContain("app.safe.global/settings");
  // The operator is not the proposal key the user approves; no address is shown.
  expect(html).not.toContain(operator);
  expect(html).toContain("Its status is unknown");
  expect(html).not.toContain("monthly API quota is exhausted");
  expect(html).toContain("Do not approve again or sign again");
  expect(html).not.toContain("Proposer registration confirmed");
  expect(html).not.toContain("Approve Orbit’s proposal key once");
  expect(html).not.toContain("This page checks automatically");
});
it.each([["unknown", safe, operator], ["base", null, operator], ["base", "0x123", operator], ["base", safe, null]])("does not invent a settings destination when context is missing", (_chain, safe, operator) => {
  const html = renderToStaticMarkup(<Proposer stage={unknown} safe={safe} operator={operator} owners={humans}/>);
  expect(html).not.toContain('href=');
});
it("keeps confirmed and owner-action states distinct", () => {
  const done = renderToStaticMarkup(<Proposer stage={{...unknown,status:{kind:"done"}}} safe={safe} operator={operator}/>);
  expect(done).toContain("Proposer registration confirmed");
  expect(done).not.toContain("Review Safe settings");
  const waiting = renderToStaticMarkup(<Proposer stage={{...unknown,status:{kind:"waiting",actor:"user",on:"Add proposer"}}} safe={safe} operator={operator} owners={humans}/>);
  expect(waiting).toContain("Approve Orbit’s proposal key once");
  expect(waiting).not.toContain("Safe settings");
  expect(waiting).not.toContain(operator);
  expect(waiting).toContain("a Safe smart wallet that you control");
  expect(waiting).not.toContain("co-owner");
  expect(waiting).toContain('class="wz-proposer-safe"');
  expect(waiting).toContain('Copy wallet address');
  expect(waiting).not.toContain("Its status is unknown");
});
it.each([["could_not_observe", unknown], ["waiting", {...unknown, status: {kind: "waiting", actor: "user", on: "Add proposer"}} as Stage]])("never sends a human to Safe settings while the operator still owns the Safe (%s)", (_kind, stage) => {
  const html = renderToStaticMarkup(<Proposer stage={stage} safe={safe} operator={operator} owners={{operatorIsOwner: true, humanOwnerCount: 0}}/>);
  expect(html).toContain("Checking proposer access");
  expect(html).toContain("nothing for you to do");
  expect(html).not.toContain('href=');
  expect(html).not.toContain("Proposer address");
  expect(html).not.toContain("Open Safe settings");
  expect(html).not.toContain("Review Safe settings");
});
it("shows no owner action when the owners could not be read", () => {
  for (const owners of [null, {operatorIsOwner: null, humanOwnerCount: null}]) {
    const html = renderToStaticMarkup(<Proposer stage={unknown} safe={safe} operator={operator} owners={owners}/>);
    expect(html).toContain("Could not verify who controls your wallet");
    expect(html).not.toContain("monthly API quota is exhausted");
    expect(html).not.toContain('href=');
    expect(html).not.toContain("Proposer address");
    // The way out names only what is on the page: no "Check proposer status" button exists.
    expect(html).not.toContain("Check proposer status");
    expect(html).not.toContain("<button");
    const withRecheck = renderToStaticMarkup(<Proposer stage={unknown} safe={safe} operator={operator} owners={owners} onRecheck={() => {}}/>);
    expect(withRecheck).toContain("Orbit couldn’t confirm this yet. Check again in a moment.");
    expect(withRecheck.match(/<button[^>]*>([^<]*)<\/button>/g)?.map(b => b.replace(/<[^>]+>/g, ""))).toEqual(["Check again"]);
  }
});
