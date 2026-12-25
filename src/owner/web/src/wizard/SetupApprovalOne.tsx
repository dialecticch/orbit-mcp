// One owner signature approves the spending plan and the limits together.
// Security requirement: every limits row is shown in plain words above the sign button, every time; the page signs
// Orbit's message byte for byte (personal_sign) and nothing else. What the check code covers and a new wallet's
// owners are shown. When Orbit says the two can't be signed together, the existing two steps (`fallback`) show.
import {signerHint} from '../ownerSign';
import {callOrbit,lostAnswer} from '../transport';
import {APPROVAL_NOT_SAVED,APPROVAL_UNCONFIRMED} from './FundingPlanCard';
import {useEffect,useRef,useState,type ReactNode} from 'react';
import {useAccount,useSignMessage} from 'wagmi';
import {useConnectModal} from '@rainbow-me/rainbowkit';
import {SETUP_APPROVAL_APPROVE,SETUP_APPROVAL_QUESTION,TOKEN,consoleCall,refusalData,type SetupApprovalQuestion,type SetupApprovalRefusal,type SetupApprovalResult} from '../api';
import {chainName} from '../console/ChainIcon';
import {AddressInline} from './Address';
import {OtherKeysNote} from './OtherKeysNote';
import type {FundingPlan} from './FundingPlanCard';

type Ask={kind:'asking'}|{kind:'question';q:SetupApprovalQuestion}|{kind:'two';line:string|null;again?:boolean;/** Only the line and Check again. */only?:boolean}|{kind:'done';sentence:string};
/** Refusals one signature can never satisfy; the two steps show even if an older answer omits two_signatures. */
const TWO_SIGNATURE_CODES=['no_common_owner','predicted_safe_owners_differ','predicted_from_earlier_install','limits_currency_unreadable','combined_too_long','combined_not_available'];
const RETRY_QUESTION=['confirmation_unknown','confirmation_expired','confirmation_changed','predicted_safe_changed'];

async function post<T>(path:string,body:unknown):Promise<{ok:true;body:T}|{ok:false;body:SetupApprovalRefusal|null}> {
 const r=await callOrbit(path,{method:'POST',cache:'no-store',headers:{Authorization:`Bearer ${TOKEN}`,'Content-Type':'application/json'},body:JSON.stringify(body)});
 const b=await r.json().catch(e=>{if(r.ok)throw e;return null;});
 if(r.status>=500&&!b?.code)throw Object.assign(new Error('Orbit didn’t answer.'),{status:r.status});
 return r.ok?{ok:true,body:b as T}:{ok:false,body:b&&typeof b.error==='string'?b as SetupApprovalRefusal:null};
}
const planDate=(s:number)=>new Date(s*1000).toLocaleString([], {day:'numeric',month:'short',hour:'2-digit',minute:'2-digit'});

/** A question already asked (the add-network picker asks on Add) is shown as it is; otherwise it is asked here. */
export function usableQuestion(q:SetupApprovalQuestion|null|undefined):q is SetupApprovalQuestion {return !!q&&Array.isArray(q.mandate)&&q.mandate.length>0&&typeof q.message_to_sign==='string'&&typeof q.confirm==='string';}
export const askSetupApprovalQuestion=()=>post<SetupApprovalQuestion>(SETUP_APPROVAL_QUESTION,{});

/** A new plan Orbit can't price for a moment (`retry: true`) is asked for again, this often and this far apart. A page wait. */
export const NEW_PLAN_RETRY_MS=5000,NEW_PLAN_TRIES=4;
const NO_NEW_PLAN='Orbit couldn’t prepare a new plan just now. Try again in a moment.';
/**
 * There is no one question while the saved spending plan has run out. Then Orbit is asked for a new plan: that only prices it,
 * nothing is approved or sent, and a plan still in force is never replaced (Orbit's own rule). 'none': the plan isn't the reason.
 */
async function renewExpiredPlan(alive:()=>boolean):Promise<'renewed'|'none'|{failed:string}> {
 try{if((await consoleCall<FundingPlan>('get_funding_plan',{})).status!=='expired')return 'none';}catch{return 'none';}
 for(let tries=0;alive();tries++){
  try{return (await consoleCall<FundingPlan>('get_funding_plan',{refresh:true})).status==='expired'?{failed:NO_NEW_PLAN}:'renewed';}
  catch(e){if(refusalData(e)?.retry!==true||tries>=NEW_PLAN_TRIES)return {failed:(e instanceof Error&&e.message)||NO_NEW_PLAN};}
  await new Promise(done=>setTimeout(done,NEW_PLAN_RETRY_MS));
 }
 return 'none';
}

export function SetupApprovalOne({onApproved,onPartial,fallback,question}:{onApproved:(r:SetupApprovalResult)=>void;onPartial:(r:SetupApprovalResult)=>void;fallback:ReactNode;question?:SetupApprovalQuestion}) {
 const [ask,setAsk]=useState<Ask>(usableQuestion(question)?{kind:'question',q:question}:{kind:'asking'}),[round,setRound]=useState(0);
 const given=useRef(usableQuestion(question));
 const [busy,setBusy]=useState(false),[line,setLine]=useState<string|null>(null);
 // A wallet that can't sign the message (a contract wallet, say) can approve in two steps instead.
 const [cantSign,setCantSign]=useState(false);
 const {signMessageAsync}=useSignMessage();
 const {isConnected,address}=useAccount();
 const {openConnectModal}=useConnectModal();
 // The signed approval got no answer: it may be saved.
 const lost=useRef(false);
 useEffect(()=>{
  if(given.current){given.current=false;return;}
  let alive=true;setAsk({kind:'asking'});
  askSetupApprovalQuestion().then(async r=>{
   if(!alive)return;
   if(!r.ok&&r.body?.code==='combined_not_available'){
    const plan=await renewExpiredPlan(()=>alive);
    if(!alive)return;
    if(typeof plan==='object')return setAsk({kind:'two',line:plan.failed,again:true});
    // Asked once more with the new plan; whatever Orbit answers then stands.
    if(plan==='renewed'){r=await askSetupApprovalQuestion();if(!alive)return;}
   }
   if(r.ok){
    // Without every limits row on screen there is nothing to sign here: the two steps show them their own way.
    if(!usableQuestion(r.body))return setAsk({kind:'two',line:null});
    if(lost.current)setLine(APPROVAL_NOT_SAVED);
    lost.current=false;
    return setAsk({kind:'question',q:r.body});
   }
   lost.current=false;
   setAsk({kind:'two',line:r.body&&!r.body.two_signatures&&!TWO_SIGNATURE_CODES.includes(r.body.code??'')?r.body.error:null});
  // After an approval with no answer nothing can be approved before Orbit answered again.
  },()=>{if(alive)setAsk(lost.current?{kind:'two',line:APPROVAL_UNCONFIRMED,again:true,only:true}:{kind:'two',line:'Orbit couldn’t be reached, so nothing was asked. Approve the steps below instead.'});});
  return()=>{alive=false;};
 },[round]);

 const approve=async(q:SetupApprovalQuestion)=>{
  // A question that ran out of time is never signed: Orbit is asked for a fresh one and the owner checks it again.
  if(typeof q.expires_at==='number'&&q.expires_at*1000<=Date.now()){setLine('This approval ran out of time, so Orbit prepared a fresh one. Check it, then sign.');setRound(n=>n+1);return;}
  // No wallet connected: connect first, as the setup's own approve button does; nothing is signed or sent.
  if(!isConnected){setLine('Connect your wallet, then sign.');openConnectModal?.();return;}
  setBusy(true);setLine(null);setCantSign(false);
  let signature:string;
  try{signature=await signMessageAsync({message:q.message_to_sign});}
  catch(e){const cancelled=/reject|denied|cancel/i.test(String((e as Error)?.message??''));setLine(cancelled?'You cancelled in your wallet. Nothing was signed.':'Your wallet didn’t sign. Nothing was changed; try again.');setCantSign(!cancelled);setBusy(false);return;}
  try{
   const r=await post<SetupApprovalResult>(SETUP_APPROVAL_APPROVE,{confirm:q.confirm,signature,...(signerHint(signature,address)?{signer_address:signerHint(signature,address)}:{})});
   if(r.ok){
    setAsk({kind:'done',sentence:r.body.owner_sentence});
    if(r.body.status==='approved')onApproved(r.body);else onPartial(r.body);
    return;
   }
   const refusal=r.body;
   setLine(refusal?.error||'Orbit couldn’t check this approval. Nothing was changed; try again.');
   if(refusal?.two_signatures||TWO_SIGNATURE_CODES.includes(refusal?.code??'')){setAsk({kind:'two',line:refusal!.error});return;}
   // A question that changed or ran out is asked again; the old one is never re-sent.
   if(refusal&&RETRY_QUESTION.includes(refusal.code))setRound(n=>n+1);
  }catch(e){if(!lostAnswer(e))throw e;lost.current=true;setRound(n=>n+1);}
  finally{setBusy(false);}
 };

 if(ask.kind==='asking')return <section className="wz-stop wz-working" data-stop="setup-approval"><p className="wz-small wz-muted" role="status">Getting your approval ready…</p></section>;
 if(ask.kind==='two')return <>{ask.line&&<p className="wz-small" role="status">{ask.line}{ask.again&&<> <button type="button" className="wz-text-link" onClick={()=>setRound(n=>n+1)}>Check again</button></>}</p>}{!ask.only&&fallback}</>;
 if(ask.kind==='done')return <section className="wz-stop" data-stop="setup-approval" data-approved=""><p className="wz-lede" role="status">{ask.sentence}</p></section>;
 const q=ask.q,plan=q.plan as FundingPlan|null;
 const planLines=(plan?.networks??[]).flatMap(n=>[...(n.lines??[]).map(l=>({key:`${n.chain}:${l.id}`,where:n.name||chainName(n.chain),words:l.words})),...(n.reserve?[{key:`${n.chain}:reserve`,where:n.name||chainName(n.chain),words:n.reserve}]:[])]);
 const parts=q.check_code_parts;
 return <section className="wz-stop" data-stop="setup-approval">
  <h2 className="wz-h">Approve your setup</h2>
  <p className="wz-lede">One signature approves your spending plan and your agent’s limits.</p>

  <h3 className="wz-label">Spending plan</h3>
  {planLines.length?<dl className="readable-details" data-plan-rows="">{planLines.map(l=><div key={l.key}><dt>{l.where}</dt><dd>{l.words}</dd></div>)}</dl>:<p className="wz-small wz-muted">Nothing to spend.</p>}
  <p className="wz-small wz-muted">{`${plan?.note?plan.note+' ':''}Valid until ${planDate(parts.plan_expires_at)}.`}</p>

  <h3 className="wz-label">Your agent’s limits</h3>
  <p className="wz-small">{q.limits_change}</p>
  <dl className="readable-details" data-limits-rows="">{q.mandate.map((row,i)=><div key={i}><dt>{row.label}</dt><dd>{row.value}</dd></div>)}</dl>
  <p className="wz-small wz-muted">Your limits stay until you sign new ones.</p>
  {q.connections?.shown?.length?<dl className="readable-details" data-connections-rows="">{q.connections.shown.map(c=><div key={c.chain_id}><dt>{`Connections on ${c.network}`}</dt><dd>{c.addresses.join(', ')}</dd></div>)}</dl>:null}

  <h3 className="wz-label">Wallets this covers</h3>
  <ul className="wz-list" data-approval-safes="">{parts.safes.map(s=><li key={`${s.chain_id}:${s.address}`}>
   <div>{`${chainName(s.network)}${s.not_created_yet?', not created yet':''}`}</div><AddressInline value={s.address} chain={s.chain_id}/>
   {s.owners?.length?<div className="wz-small wz-muted">{s.owners.length===1&&(s.threshold??1)===1?'Its owner: ':`Needs ${s.threshold??1} of ${s.owners.length} to approve: `}{s.owners.map(o=><AddressInline key={o} value={o} chain={s.chain_id}/>)}</div>:null}
   {s.owners?.length?<OtherKeysNote owners={s.owners} chain={s.chain_id}/>:null}
  </li>)}</ul>
  {parts.safes.some(s=>s.not_created_yet)&&<p className="wz-small wz-muted">A wallet not created yet is covered only if it is created at exactly the address shown.</p>}

  <details className="wz-small">
   <summary>{`Check code ${parts.check_code}`}</summary>
   <p className="wz-muted">Your wallet shows this code at the end of the message. It covers all of these:</p>
   <dl className="readable-details">
    <div><dt>Spending plan</dt><dd>{parts.plan_digest}</dd></div>
    <div><dt>Plan valid until</dt><dd>{planDate(parts.plan_expires_at)}</dd></div>
    <div><dt>Limits proposal</dt><dd>{parts.proposal_id}</dd></div>
    <div><dt>Limits fingerprint</dt><dd>{parts.mandate_keccak}</dd></div>
    <div><dt>Wallets</dt><dd>{parts.safes.map(s=>`${chainName(s.network)} ${s.address}`).join(', ')}</dd></div>
   </dl>
   <p className="wz-muted">The exact message your wallet signs:</p>
   <pre className="wz-message">{q.message_to_sign}</pre>
  </details>

  <p className="wz-small wz-muted">{q.who_signs}</p>
  {line&&<p className="wz-small" role="status">{line}</p>}
  <div className="wz-actions"><button type="button" className="wz-primary" disabled={busy} onClick={()=>void approve(q)}>{busy?'Check your wallet…':'Sign and approve'}</button>{cantSign&&<button type="button" className="wz-ghost" disabled={busy} onClick={()=>setAsk({kind:'two',line:null})}>Approve in two steps instead</button>}</div>
 </section>;
}
