import { it, expect } from "vitest";
import { proposalKey, readProposalAttempt, recordProposalResult } from "./proposalAttempt";
function store() {
  const values = new Map<string,string>();
  return {getItem:(key:string)=>values.get(key)??null,setItem:(key:string,value:string)=>{values.set(key,value);},removeItem:(key:string)=>{values.delete(key);}};
}
it("retains unknown or accepted proposals across reload but permits definite refusal retry", () => {
  const s=store(), key=proposalKey("base","0xABC");
  s.setItem(key,JSON.stringify({outcome:"unknown"}));
  expect(readProposalAttempt(s,key)?.outcome).toBe("unknown");
  recordProposalResult(s,key,{outcome:"unreachable",safe_tx_hash:"0x123"});
  expect(readProposalAttempt(s,key)?.outcome).toBe("unknown");
  recordProposalResult(s,key,{outcome:"proposed",safe_tx_hash:"0x123"});
  expect(readProposalAttempt(s,key)).toEqual({outcome:"proposed",safe_tx_hash:"0x123"});
  for(const outcome of ["refused","wait"]) {
    recordProposalResult(s,key,{outcome}); expect(readProposalAttempt(s,key)).toBeNull();
  }
});
it("does not adopt another Safe/network attempt or treat malformed evidence as permission to retry", () => {
  const s=store(), key=proposalKey("base","0xABC");s.setItem(key,"broken");
  expect(readProposalAttempt(s,key)?.outcome).toBe("unknown");
  expect(readProposalAttempt(s,proposalKey("mainnet","0xABC"))).toBeNull();
  expect(readProposalAttempt(s,proposalKey("base","0xDEF"))).toBeNull();
});
