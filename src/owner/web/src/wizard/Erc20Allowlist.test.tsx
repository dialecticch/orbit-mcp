import { describe, expect, it } from "vitest";
import { getAddress } from "viem";
import { renderToStaticMarkup } from "react-dom/server";
import { Erc20Allowlist, allowlistChoiceComplete, validateAllowlist, type AllowlistStatus } from "./Erc20Allowlist";
const token="0x1111111111111111111111111111111111111111";
const recipient="0x2222222222222222222222222222222222222222";
const other="0x3333333333333333333333333333333333333333";
const status:AllowlistStatus={chain:"base",draft:{entries:[{token_address:token,recipient}],revision:"draft-1",skipped:false},confirmed:false,active:{status:"not_active"},diff:{added:[{token_address:token,recipient}],removed:[]}};
describe("token transfers editor (W2)",()=>{
  it("names the problem for a malformed or zero address on either side",()=>{
    for(const invalid of ["", "0x123", "0x0000000000000000000000000000000000000000"]) {
      expect(validateAllowlist([{token_address:invalid,recipient}])).toBe("Enter a token address.");
      expect(validateAllowlist([{token_address:token,recipient:invalid}])).toBe("Enter a wallet address.");
    }
  });
  it("rejects duplicate pairs while permitting a token with different recipients",()=>{
    expect(validateAllowlist([{token_address:token,recipient},{token_address:token,recipient}])).toBe("This pair is already listed.");
    expect(validateAllowlist([{token_address:token,recipient},{token_address:token,recipient:other}])).toBeNull();
    expect(validateAllowlist([])).toBeNull();
    const lower="0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const upper=getAddress(lower);
    expect(validateAllowlist([{token_address:lower,recipient},{token_address:upper,recipient}])).toBe("This pair is already listed.");
  });
  it("requires explicit confirmation or skip, never draft presence alone",()=>{
    expect(allowlistChoiceComplete(null)).toBe(false);expect(allowlistChoiceComplete(status)).toBe(false);
    expect(allowlistChoiceComplete({...status,confirmed:true})).toBe(true);
    expect(allowlistChoiceComplete({...status,draft:{...status.draft,skipped:true}})).toBe(true);
  });
  // Setup has no skip; to drop transfers the owner goes back and turns the package off.
  it("shows the rows as the review with one primary and the change count, and no skip in setup",()=>{
    const html=renderToStaticMarkup(<Erc20Allowlist status={status} chain="base" onChanged={()=>{}}/>);
    for(const text of ["Token transfers.","only add wallets you trust",token,recipient,"Any amount","Continue","1 transfer added","Add a transfer"]) expect(html).toContain(text);
    expect(html.match(/class="wz-primary"/g)).toHaveLength(1);
    for(const gone of ["Review transfer permissions","Confirm transfer permissions","Choose a token and recipient","Skip for now","Continue without transfers"]) expect(html).not.toContain(gone);
  });
  it("the console editor keeps its footer, pending-changes save and Cancel",()=>{
    const html=renderToStaticMarkup(<Erc20Allowlist status={status} chain="base" compact onChanged={()=>{}}/>);
    for(const text of ["Allowed transfers.","The agent picks the amount each time; there is no cap.","Save and add to pending changes","Cancel"]) expect(html).toContain(text);
  });
  it("an empty list in setup cannot continue, and says how to drop transfers instead",()=>{
    const html=renderToStaticMarkup(<Erc20Allowlist status={{...status,draft:{...status.draft,entries:[]},diff:{added:[],removed:[]}}} chain="base" onChanged={()=>{}}/>);
    expect(html).toMatch(/<button class="wz-primary" disabled="">Continue<\/button>/);
    expect(html).toContain("Add a wallet to continue, or go back and turn off Token Transfers.");
    for(const gone of ["Skip for now","Continue without transfers"]) expect(html).not.toContain(gone);
  });
  it("shows a loading failure as a card and prevents saving without loaded draft state",()=>{
    const html=renderToStaticMarkup(<Erc20Allowlist status={null} chain="base" error="Could not load current permissions" onChanged={()=>{}}/>);
    expect(html).toContain("Couldn’t read the approved list.");expect(html).toContain("Reload settings");expect(html).not.toContain("Technical details");expect(html).not.toContain("Could not load current permissions");
    expect(html).toMatch(/disabled=""[^>]*>Continue/);
  });
});
