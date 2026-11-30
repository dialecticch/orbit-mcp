import {UtilityButton} from "./UtilityButton";
import { useEffect, useState } from "react";
import { consoleCall } from "../api";
// The working-kit screen: what a finished setup says.
//
// Shown on the machine's `complete` flag and nothing else (a rail can be complete with skipped stages; whether a skip counts is
// not this file's call).
//
// Every fact here is a structured field: the deposit address, the plan and the first-swap line arrive as their own fields on the
// rail, never mined out of receipt prose, because no renderer can safely get an address out of a sentence.
//
// A missing field is never rendered as a negative verdict. No `first_swap` means this build did not probe: said as "not checked
// in this build", never as "cannot swap" and never as "checking". No `tier` means the question was never asked. No `safe` on a
// complete rail means the machine did not state one, and the card points at where the address really lives instead of
// inventing it.
//
// These are the same facts the chat rail states, deliberately not the same sentences: a text rail is not a card.

import { DetailRows } from "../components/DetailRows";
import { chainName } from "../console/ChainIcon";
import type { BatchPrerequisites } from "../api";
import { Address } from "./Address";
import type { WizardState } from "./types";

/// The deposit address line, pure for test: the structured field when the
/// wire carries one, an honest pointer when it does not — never a mined or
/// guessed address.
export function depositLine(state: WizardState): { address: string | null; note: string } {
  if (state.safe !== null) {
    return {
      address: state.safe,
      note: "Your portfolio address is the wallet shown below.",
    };
  }
  return {
    address: null,
    note: "Your deposit address is the wallet itself — your agent can show it in chat (list_safes), or check it in Manage.",
  };
}

/// The plan line. `null` is "never asked", which is not one of the tiers.
export function planLine(state: WizardState): string {
  return state.tier === null
    ? "No plan was recorded during setup — your agent can still show what it is running under."
    : `Plan: ${state.tier}`;
}

/// A swap-only finish says how packages are added, in one plain line.
export function addPackagesNotice(readiness?: BatchPrerequisites | null): string | null {
  return readiness?.first_selection_open
    ? "Swaps are ready. To add more, ask your agent; you'll approve the permissions once."
    : null;
}

export interface FirstActionResult { ready:boolean; reason:string; prompt?:string; expires_in_s?:number; checked_at?:string }
export function firstActionReady(result:FirstActionResult|null):boolean {
  const ttl=result?.expires_in_s??0, checked=Date.parse(result?.checked_at??"");
  return result?.ready===true && !!result.prompt?.trim() && Number.isFinite(ttl) && ttl>0 && Number.isFinite(checked) && checked<=Date.now()+5000 && checked+ttl*1000>Date.now();
}

export function Complete({ state, readiness, onManage, onCheck, firstAction: suppliedAction, addedNetwork }: {
  state: WizardState; readiness?: BatchPrerequisites | null;
  /** The network this setup added to an existing Safe. Its end says so, and nothing technical. */
  addedNetwork?: string;
  onManage?: () => void; onCheck?: () => void; firstAction?: FirstActionResult|null;
}) {
  const [firstAction,setFirstAction]=useState<FirstActionResult|null>(suppliedAction??null);
  const [checkingFirst,setCheckingFirst]=useState(false);
  const [retry,setRetry]=useState(0);
  const [copied,setCopied]=useState(false);
  useEffect(()=>{
    if(suppliedAction!==undefined||!readiness?.machine||!readiness.local_root_active)return;
    let alive=true;setCheckingFirst(true);setFirstAction(null);
    void consoleCall<FirstActionResult>("get_first_action",{safe:readiness.machine})
      .then(r=>{if(alive)setFirstAction(r);}).catch(()=>{if(alive)setFirstAction({ready:false,reason:"The first swap could not be checked. Check your connection and try again."});})
      .finally(()=>{if(alive)setCheckingFirst(false);});
    return()=>{alive=false;};
  },[readiness?.machine,readiness?.local_root_active,retry,suppliedAction]);
  useEffect(()=>{if(!firstActionReady(firstAction))return;const timer=setTimeout(()=>setFirstAction({ready:false,reason:"The quote has expired. Check again for a current first-swap example."}),Math.min(Math.max(0,Date.parse(firstAction!.checked_at!)+firstAction!.expires_in_s!*1000-Date.now()),3600000));return()=>clearTimeout(timer);},[firstAction]);
  const ready=firstActionReady(firstAction);
  const deposit = depositLine(state);
  const known = (value: boolean | undefined, yes: string, no: string) => value === undefined ? "Not reported" : value ? yes : no;
  if (addedNetwork) return <section className="wz-stop" data-stop="complete" data-complete="network-added">
    <h2 className="wz-h">{chainName(addedNetwork)} is added.</h2>
    <p className="wz-lede">Your wallet is set up on {chainName(addedNetwork)}.</p>
    {onManage ? <button className="wz-primary" onClick={onManage}>Open console</button>
      : onCheck && <button className="wz-primary" onClick={onCheck}>Check setup status</button>}
  </section>;
  return <section className="wz-stop" data-stop="complete">
    <h2 className="wz-h">{ready?"Your agent is ready":"Setup steps complete."}</h2>
    <p className="wz-lede">{ready?"You can now ask your agent…":checkingFirst?"Checking your wallet’s funding and first swap…":firstAction?.reason??"Check execution readiness before funding your portfolio."}</p>
    {ready&&<div className="wz-field"><p>{firstAction!.prompt}</p><button className="wz-ghost" onClick={()=>void navigator.clipboard.writeText(firstAction!.prompt!).then(()=>setCopied(true)).catch(()=>setCopied(false))}>{copied?"Copied":"Copy example prompt"}</button><p className="wz-small wz-muted">Quoted and simulated when checked. Your agent checks again before execution.</p></div>}
    <DetailRows rows={[
      {label:"Setup steps",value:"Complete — reported by Orbit"},
      {label:"Owner execution",value:known(readiness?.execution_confirmed??undefined,"Confirmed","Not confirmed")},
      {label:"Local instructions",value:known(readiness?.local_root_active,"Active","Not active")},
      {label:"Execution readiness",value:ready?"Setup and first swap verified":checkingFirst?"Checking…":firstAction?.reason??"Not checked"},
    ]}/>
    {!!readiness?.missing_packages.length && <p className="wz-small" role="status">Packages not ready: {readiness.missing_packages.join(", ")}. Ask your agent to finish installation.</p>}
    <div className="wz-deposit" data-deposit>
      {deposit.address ? <div data-deposit-address><Address label="Portfolio wallet" value={deposit.address}/></div>
        : <p className="wz-small">{deposit.note}</p>}
    </div>
    {addPackagesNotice(readiness)&&<p className="wz-small wz-muted">{addPackagesNotice(readiness)}</p>}
    {onManage ? <button className="wz-primary" onClick={onManage}>Open console</button>
      : onCheck ? <button className="wz-primary" onClick={onCheck}>Check setup status</button>
      : <p className="wz-small">Ask your agent to check package installation, the instruction root and runtime permissions.</p>}
    {!ready&&!checkingFirst&&firstAction?.reason&&<p className="wz-small">Ask your agent to resolve the readiness issue above, then check again here.</p>}
    {readiness?.local_root_active&&!checkingFirst&&<UtilityButton icon="refresh" onClick={()=>setRetry(v=>v+1)}>Check readiness again</UtilityButton>}

  </section>;
}
