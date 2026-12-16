// Automatic renewal in one step. Offered before the checkout card (and from Billing's switch): one line that names
// the plan, its price and period from the signed plan, then "Approve automatic renewal" (one signature) or "No, ask
// me each time" (one click). Turning it off is one button and one signature.
//
// The signature is the existing limits approval (`signAndApproveMandate`): Orbit prepares limits that differ from the
// signed ones in the automatic-renewal line only (`POST /api/owner/renewal-consent`), and refuses anything else.
// Nothing is on, or off, until that signature.
import {useEffect,useRef,useState,type ReactNode} from 'react';
import {useAccount,useSignMessage} from 'wagmi';
import {useConnectModal} from '@rainbow-me/rainbowkit';
import {TOKEN,getProposal,type Proposal} from '../api';
import {mandateActive,signAndApproveMandate} from '../components/SignCeremony';
import {forgetReads} from '../sharedReads';
import {TIER_NAME} from './packagesModel';

/** What the step names: the plan, and its signed price and period. */
export interface RenewalTerms {
 tier:'basic'|'pro';
 /** The plan's signed price for one period, as Orbit states it ("0.02"). This is the maximum that is signed. */
 price:string;
 period_s:number;
 /** The other plan automatic renewal is signed for now; the signature replaces it. */
 replaces?:'basic'|'pro'|null;
}

export const APPROVE_RENEWAL='Approve automatic renewal';
export const DECLINE_RENEWAL='No, ask me each time';
export const TURN_OFF_RENEWAL='Turn off automatic renewal';
export const RENEWAL_TROUBLE='Automatic renewal couldn’t be set up just now. Nothing changed. Try again in a moment.';
export const RENEWAL_OFF_TROUBLE='Automatic renewal couldn’t be turned off just now. Nothing changed. Try again in a moment.';
export const RENEWAL_CANCELLED='You cancelled in your wallet. Nothing was signed.';
export const RENEWAL_CONNECT='Connect your approval key, then try again. Nothing was signed.';
export const RENEWAL_WRONG_KEY='This account can’t approve. Switch to an approval key and sign again.';
export const RENEWAL_PRICE_CHANGED='The price changed. Please read it again.';

const amount=(a:string)=>/^\d+\.0+$/.test(a)?a.replace(/\.0+$/,''):a;
/** "30 days", as the plan details say it. */
export function periodWords(s:number):string {
 return s===86400?'day':s%86400===0?`${s/86400} days`:s%3600===0?`${s/3600} hours`:`${s} seconds`;
}
/** The offer, with the plan, price and period from the signed plan. */
export function renewalLine(t:RenewalTerms):string {
 const plan=TIER_NAME[t.tier],price=amount(t.price);
 const lead=t.replaces&&t.replaces!==t.tier?`Automatic renewal is signed for ${TIER_NAME[t.replaces]}. Change it to ${plan}?`:`Renew ${plan} automatically?`;
 return `${lead} Your agent then pays ${price} USDC every ${periodWords(t.period_s)} from your Base wallet, and never more than ${price} USDC a period. You sign this once and can turn it off any time.`;
}

/** What Orbit answers to the step. */
export interface RenewalAnswer {
 state:'sign'|'on'|'off'|'declined'|'price_changed'|'rules_waiting'|'try_later'|string;
 proposal_id?:string;owner_words?:string;
 renewal?:{tier:'basic'|'pro';max_price_per_period:string;period_s:number};
}
export type RenewalBody={safe:string;tier:'basic'|'pro';choice:'approve'|'decline'|'turn_off';expected_max?:string};
/** The owner route; any failure reads as "try again in a moment". */
export async function postRenewal(body:RenewalBody,f:typeof fetch=fetch):Promise<RenewalAnswer> {
 try{
  const res=await f('/api/owner/renewal-consent',{method:'POST',headers:{Authorization:`Bearer ${TOKEN}`,'Content-Type':'application/json'},body:JSON.stringify(body)});
  const b=await res.json().catch(()=>({}));
  return typeof b?.state==='string'?b as RenewalAnswer:{state:'try_later',owner_words:typeof b?.owner_words==='string'?b.owner_words:undefined};
 }catch{return {state:'try_later'};}
}

/** What the wallet did with the limits Orbit prepared. */
export type SignOutcome='active'|'cancelled'|'connect'|'wrong_key'|'failed';
export type RenewalSign=(proposal:Proposal)=>Promise<SignOutcome>;
export interface RenewalDeps {sign:RenewalSign;post?:typeof postRenewal;load?:(id:string)=>Promise<{proposal:Proposal}>}

/** How one press ended. `words` is what the page says; none when it simply went through. */
export type RenewalResult={state:'done'}|{state:'price';terms:{price:string;period_s:number}}|{state:'say';words:string};

/** One press of Approve, or of Turn off: Orbit prepares the one-line change, the wallet signs it. */
export async function runRenewal(o:{safe:string;tier:'basic'|'pro';choice:'approve'|'turn_off';expectedMax?:string},deps:RenewalDeps):Promise<RenewalResult> {
 const post=deps.post??postRenewal,load=deps.load??getProposal;
 const trouble=o.choice==='approve'?RENEWAL_TROUBLE:RENEWAL_OFF_TROUBLE;
 const r=await post({safe:o.safe,tier:o.tier,choice:o.choice,...(o.expectedMax?{expected_max:o.expectedMax}:{})});
 // Already as asked: nothing to sign.
 if(r.state==='on'&&o.choice==='approve'||r.state==='off'&&o.choice==='turn_off')return {state:'done'};
 if(r.state==='price_changed'&&r.renewal)return {state:'price',terms:{price:r.renewal.max_price_per_period,period_s:r.renewal.period_s}};
 if(r.state!=='sign'||!r.proposal_id)return {state:'say',words:r.owner_words??trouble};
 let proposal:Proposal;
 try{proposal=(await load(r.proposal_id)).proposal;}catch{return {state:'say',words:trouble};}
 const signed=await deps.sign(proposal);
 if(signed==='active'){forgetReads();return {state:'done'};}
 return {state:'say',words:signed==='cancelled'?RENEWAL_CANCELLED:signed==='connect'?RENEWAL_CONNECT:signed==='wrong_key'?RENEWAL_WRONG_KEY:trouble};
}

/** The offer: one line, then approve (one signature) or decline (one click). `onDone` runs after either. */
export function RenewalOffer({safe,terms:first,onDone,deps}:{safe:string;terms:RenewalTerms;onDone:()=>void;deps:RenewalDeps}) {
 const [terms,setTerms]=useState(first),[busy,setBusy]=useState<null|'approve'|'decline'>(null),[note,setNote]=useState<string|null>(null);
 const approve=async()=>{
  setBusy('approve');setNote(null);
  try{
   const r=await runRenewal({safe,tier:terms.tier,choice:'approve',expectedMax:terms.price},deps);
   if(r.state==='done')onDone();
   else if(r.state==='price'){setTerms(t=>({...t,...r.terms}));setNote(RENEWAL_PRICE_CHANGED);}
   else setNote(r.words);
  }finally{setBusy(null);}
 };
 const decline=async()=>{
  setBusy('decline');setNote(null);
  try{
   const r=await (deps.post??postRenewal)({safe,tier:terms.tier,choice:'decline'});
   if(r.state==='declined')onDone();else setNote(r.owner_words??RENEWAL_TROUBLE);
  }finally{setBusy(null);}
 };
 return <div className="v-co" data-renewal-step="offer">
  <p className="v-small" data-renewal-words>{renewalLine(terms)}</p>
  {note&&<p role="status" className="v-small" data-renewal-note>{note}</p>}
  <span className="v-pk-tags"><button type="button" className="v-btn ghost" disabled={!!busy} onClick={()=>void decline()}>{DECLINE_RENEWAL}</button><button type="button" className="v-btn primary" disabled={!!busy} onClick={()=>void approve()}>{busy==='approve'?'Check your approval key…':APPROVE_RENEWAL}</button></span>
 </div>;
}

/** Turning it off: one button, one signature. `started`: the press that opened it already asked for it. */
export function RenewalOff({safe,tier,onDone,deps,started=false}:{safe:string;tier:'basic'|'pro';onDone:()=>void;deps:RenewalDeps;started?:boolean}) {
 const [busy,setBusy]=useState(false),[note,setNote]=useState<string|null>(null),ran=useRef(false);
 const off=async()=>{
  setBusy(true);setNote(null);
  try{const r=await runRenewal({safe,tier,choice:'turn_off'},deps);if(r.state==='done')onDone();else setNote(r.state==='say'?r.words:RENEWAL_OFF_TROUBLE);}
  finally{setBusy(false);}
 };
 useEffect(()=>{if(started&&!ran.current){ran.current=true;void off();}},[]); // eslint-disable-line react-hooks/exhaustive-deps
 return <span className="v-co" data-renewal-step="off">
  <span className="v-pk-tags"><button type="button" className="v-btn" disabled={busy} onClick={()=>void off()}>{busy?'Check your approval key…':TURN_OFF_RENEWAL}</button></span>
  {note&&<span role="status" className="v-small" data-renewal-note>{note}</span>}
 </span>;
}

/** The wallet's part: sign the limits Orbit prepared, exactly as every limits approval does. */
export function useRenewalSigner():RenewalSign {
 const {signMessageAsync}=useSignMessage(),{isConnected,address}=useAccount(),{openConnectModal}=useConnectModal();
 return async proposal=>{
  if(!isConnected){openConnectModal?.();return 'connect';}
  try{
   const r=await signAndApproveMandate(proposal,signMessageAsync,address);
   return mandateActive(r)?'active':r.error==='owner_signature_invalid'?'wrong_key':'failed';
  }catch(e){return /rejected|cancel/i.test(String((e as Error).message))?'cancelled':'failed';}
 };
}

/** The step as the pages show it; the parts with a wallet are made here, so the page views stay plain. */
export interface RenewalControls {
 offer:(p:{safe:string;terms:RenewalTerms;onDone:()=>void})=>ReactNode;
 off:(p:{safe:string;tier:'basic'|'pro';onDone:()=>void;started?:boolean})=>ReactNode;
}
function WiredOffer(p:{safe:string;terms:RenewalTerms;onDone:()=>void}) {
 const sign=useRenewalSigner();
 return <RenewalOffer {...p} deps={{sign}}/>;
}
function WiredOff(p:{safe:string;tier:'basic'|'pro';onDone:()=>void;started?:boolean}) {
 const sign=useRenewalSigner();
 return <RenewalOff {...p} deps={{sign}}/>;
}
export const wiredRenewal:RenewalControls={
 offer:p=><WiredOffer key={`${p.safe}:${p.terms.tier}`} {...p}/>,
 off:p=><WiredOff key={`${p.safe}:${p.tier}`} {...p}/>,
};
