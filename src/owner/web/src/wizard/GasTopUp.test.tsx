import { describe, expect, it } from "vitest";
import { gasEvery } from "./gasEvery";
import { renderToStaticMarkup } from "react-dom/server";
import { ActiveGasRows, editableGasRecipients, validGasRecipients, gasRowProblem, GasTopUp, gasChoiceComplete, validGasDecimal, type GasStatus } from "./GasTopUp";
const status: GasStatus = { chain:"base", draft:{chain:"base",values:{unit:"ETH",operator_amount:"0.0005",guardian_amount:"0.00025"},revision:"r1",skipped:false,confirmed:null},confirmed_for_current_recipients:false,operator_address:"0x1111111111111111111111111111111111111111",guardian_address:"0x2222222222222222222222222222222222222222",active:null,package_installed:false };
describe("gas top-ups editor (W1)", () => {
 it("shows the rows as the review, native units and one primary, without claiming activation", () => {
  const html=renderToStaticMarkup(<GasTopUp status={status} chain="base" onChanged={()=>{}}/>);
  // One quiet list, "operator wallet", Continue; no skip in setup (go back and turn the package off).
  for(const text of ["Fee top-ups.","0.0005 ETH","0.00025 ETH","Your agent’s wallet","Protection wallet","Continue","Receiving top-ups gives these wallets no control over your Orbit wallet."]) expect(html).toContain(text);
  for(const gone of ["Skip for now","Agent wallet"]) expect(html).not.toContain(gone);
  expect(html.match(/class="wz-primary"/g)).toHaveLength(1);
  const console_=renderToStaticMarkup(<GasTopUp status={status} chain="base" compact onChanged={()=>{}}/>);
  for(const text of ["0.0005 ETH each","Amounts are per top-up, not a total","Save and add to pending changes","Cancel"]) expect(console_).toContain(text);
  for(const gone of ["Review top-up amounts","Confirm top-up amounts","base units","Active chain root"]) expect(html).not.toContain(gone);
  expect(html).not.toContain("Add a wallet");
 });
 it("says how often a top-up can be sent: as often as needed, or the package's wait in plain words", () => {
  const plain=renderToStaticMarkup(<GasTopUp status={status} chain="base" onChanged={()=>{}}/>);
  expect(plain).toContain("Each top-up sends the amount shown, as often as needed.");
  const timed={...status,min_interval_seconds:28800};
  const setup=renderToStaticMarkup(<GasTopUp status={timed} chain="base" onChanged={()=>{}}/>);
  expect(setup).toContain("Each top-up sends the amount shown, at most once every 8 hours for each wallet.");
  expect(setup).not.toContain("as often as needed");
  const console_=renderToStaticMarkup(<GasTopUp status={timed} chain="base" compact onChanged={()=>{}}/>);
  expect(console_).toContain("to each wallet below, at most once every 8 hours for each wallet. You approve the list.");
  expect(console_).not.toContain("as often as needed");
  for(const [seconds,words] of [[28800,"8 hours"],[3600,"hour"],[86400,"24 hours"],[2592000,"720 hours"],[5400,"1 hour 30 minutes"],[1800,"30 minutes"],[60,"1 minute"],[45,"45 seconds"]] as const) expect(gasEvery(seconds)).toBe(words);
 });
 it("does not finish from an unconfirmed or stale draft; an explicit skip can finish", () => {
  expect(gasChoiceComplete(status)).toBe(false);
  expect(gasChoiceComplete({...status,draft:{...status.draft,confirmed:{revision:"old"}}})).toBe(false);
  expect(gasChoiceComplete({...status,confirmed_for_current_recipients:true})).toBe(true);
  expect(gasChoiceComplete({...status,draft:{...status.draft,skipped:true}})).toBe(true);
 });
 it("rejects signs, exponent, zero and excessive precision", () => {
  for(const s of ["0","-1","+1","1e3",".2","1.","0.0000000000000000001","NaN"]) expect(validGasDecimal(s)).toBe(false);
  for(const s of ["0.005","1","0.000000000000000001"]) expect(validGasDecimal(s)).toBe(true);
 });
 it("names each row's problem in plain words", () => {
  const ok={recipient:status.operator_address!,amount:"0.0005"};
  expect(gasRowProblem([ok],0)).toBeNull();
  expect(gasRowProblem([{recipient:"",amount:"0.0005"}],0)).toBe("Enter a wallet address.");
  expect(gasRowProblem([ok,ok],1)).toBe("This wallet is already listed.");
  expect(gasRowProblem([{...ok,amount:"abc"}],0)).toBe("Enter an amount like 0.0005.");
  expect(gasRowProblem([{recipient:"0x2222222222222222222222222222222222222222",amount:"1"}],0,"hyperevm")).toContain("HyperCore deposit address");
 });
});
it("requires explicit signed recipient support, keeps approved rows behind Details, and offers Add a wallet only when supported", () => {
 const rows=editableGasRecipients(status,status.draft.values);
 expect(rows).toHaveLength(2); expect(validGasRecipients(rows)).toBe(true);
 expect(validGasRecipients([...rows,rows[0]])).toBe(false);
 expect(validGasRecipients([{recipient:"0x0000000000000000000000000000000000000000",amount:"1"}])).toBe(false);
 expect(validGasRecipients([])).toBe(true);
 const edited={...status,recipient_binding_supported:true,draft:{...status.draft,values:{...status.draft.values,recipients:[]}},active_permission:{status:"permission_available",permissions:[{action:"fixed",recipient:"0x3333333333333333333333333333333333333333",amount_base_units:"100"}]}};
 const html=renderToStaticMarkup(<GasTopUp status={edited} chain="base" onChanged={()=>{}}/>);
 expect(html).toContain("Add a wallet"); expect(html).toContain("No wallets. Your agent won’t be able to top up network fees.");
 expect(html.indexOf("0x3333333333333333333333333333333333333333")).toBeGreaterThan(html.indexOf("<summary>Approved today</summary>"));
 expect(html).not.toContain('id="gas-guardian"');
 const compact=renderToStaticMarkup(<GasTopUp compact status={edited} chain="base" onChanged={()=>{}}/>);
 expect(compact).toContain("Save and add to pending changes");expect(compact).toContain(">Cancel<");expect(compact).not.toContain("Optional");
 expect(renderToStaticMarkup(<ActiveGasRows status={{...edited,active_permission:{status:"unknown",permissions:edited.active_permission.permissions}}}/>)).toContain("Couldn’t read the approved list");
 expect(renderToStaticMarkup(<GasTopUp status={status} chain="base" onChanged={()=>{}}/>)).not.toContain("Add a wallet");
});

// The page refuses every HyperCore system address on HyperEVM, the same rule as Orbit.
// Built from parts, so no literal address sits in the wizard's sources (bundle.test.ts keeps that class closed).
import { CORE_CREDIT_VIA_FORWARDER_NOTICE, CORE_SYSTEM_ADDRESS_NOTICE, isCoreSystemAddress } from "./GasTopUp";
it("HyperCore system addresses are never offered as HyperEVM gas recipients", () => {
  const row = (recipient: string) => [{ recipient, amount: "0.0005" }];
  const rep = (h: string) => "0x" + h.repeat(40);
  const token = (index: string) => "0x20" + "00".repeat(11) + index.padStart(16, "0");
  const deposit = rep("2"), writer = rep("3");
  for (const a of [deposit, writer, token("0"), token("96"), token("ff")]) {
    expect(isCoreSystemAddress(a)).toBe(true);
    expect(validGasRecipients(row(a), "hyperevm")).toBe(false);
    // Orbit keeps the deposit address's own sentence; the others get the system-address one.
    expect(gasRowProblem(row(a), 0, "hyperevm")).toBe(a === deposit ? CORE_CREDIT_VIA_FORWARDER_NOTICE : CORE_SYSTEM_ADDRESS_NOTICE);
    // Base and Ethereum are untouched.
    expect(gasRowProblem(row(a), 0, "base")).toBeNull();
  }
  // Case doesn't matter to the rule.
  expect(isCoreSystemAddress(token("FF"))).toBe(true);
  // Near misses are ordinary wallets.
  const nearMisses = ["0x21" + "00".repeat(19), "0x20" + "00".repeat(10) + "01" + "00".repeat(8), writer.slice(0, -1) + "4"];
  for (const a of nearMisses) {
    expect(isCoreSystemAddress(a)).toBe(false);
    expect(gasRowProblem(row(a), 0, "hyperevm")).toBeNull();
  }
});
