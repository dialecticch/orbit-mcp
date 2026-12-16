// Before setup is done, Home leads with the three setup steps: one at a time, the next one highlighted.
import {callOrbit} from '../transport';
import {useEffect,useState,type ReactNode} from 'react';
import {TOKEN} from '../api';
import {fetchRail,parseScopedEnvelope,scopedRail,type Envelope} from '../wizard/envelope';
import type {SafeScope} from './ownerNavigation';
import {checklist,dollarsCard,dollarsWaiting,fundCard,nextStep,walletsLine,type ChecklistStep,type DollarsCard,type FundCard} from './setupChecklist';
import {consoleCall,type OnboardingStatus} from '../api';
import {StopFund} from '../wizard/StopFund';
import {FundingDestination,fundingChainName} from '../wizard/FundingDestination';
import {FundingPlanCard} from '../wizard/FundingPlanCard';
import {OtherKeysNote} from '../wizard/OtherKeysNote';
import './ui/pages-setup.css';

/** Screen 2 inside Home: the one transfer the setup waits for, with its
 * address and a live check; the wizard's own funding card, not a copy. */
export function HomeFund({card,onCheck,dollars=null,waiting=null,dollarsNote=null}:{card:FundCard;onCheck:()=>void;dollars?:DollarsCard|null;waiting?:string|null;dollarsNote?:ReactNode}) {
 if(card.kind==='gas')return <><div className="op-setup-fund" data-fund="gas"><StopFund address={card.address} chain={card.chain} backup={null} lastSeen={null} onDone={onCheck}/></div>
  {dollars&&<div className="op-setup-fund" data-fund="dollars"><FundingDestination title="Put in your dollars." description={`${dollars.words} ${walletsLine(dollars)} Send USDC on ${fundingChainName(dollars.chain)} only.`.replace(/\s+/g,' ').trim()} address={dollars.address} chain={dollars.chain} label="Your wallet" status="It arrives in your wallet as soon as it's created."/>{dollarsNote}</div>}
  {!dollars&&waiting&&<p className="op-setup-fund-wait wz-small" data-fund="dollars-wait">{waiting}</p>}</>;
 return <div className="op-setup-fund" data-fund="safe"><FundingDestination title="Put in your dollars." description={`Send USDC on ${fundingChainName(card.chain)} to a Safe smart wallet that you control. Your agent never holds it.`} address={card.address} chain={card.chain} label="Your wallet" status="Updates automatically."/></div>;
}

/** Which inline screen Home shows for the next step: the funding card for
 * step 2 while a transfer is awaited, the live setup engine for steps 1
 * and 3 (choices; approvals and the progress after them). */
export function inlineScreen(next:ChecklistStep|null,fund:FundCard|null,engine:boolean):'fund'|'engine'|null {
 if(!next)return null;
 if(fund)return 'fund';
 return engine&&(next.n===1||next.n===3)?'engine':null;
}

/** Whether this wallet's setup is held at its free access key: no key yet, one can be issued here, and packages are still to
 *  install that need it (Orbit's own rule for when the key steers setup). A wallet whose packages are installed, or whose
 *  catalog needs no key, is not held. While held the spending plan is not offered here: nothing to approve on a wallet that
 *  can't go on. */
export function keyStepPending(status:OnboardingStatus|null|undefined):boolean {
 const b=status?.batch_prerequisites,c=b?.credential;
 if(!b||!c)return false;
 const noKey=(c.state==='missing'||c.state==='wrong_safe_only')&&!c.issuance_unavailable;
 return noKey&&Array.isArray(b.missing_packages)&&b.missing_packages.length>0&&b.catalog_access_available!==true;
}
/** How often the Overview asks again whether the key is there, while it waits for it. */
export const KEY_RECHECK_MS=45000;

/** The card renders nothing: the rail lists steps and every one is done. */
export function setupCardEmpty(steps:ChecklistStep[]|null):boolean {
 return !!steps&&steps.length>0&&!nextStep(steps);
}

export function HomeSetupView({steps,onContinue,fund=null,onCheck=()=>{},screen=null,dollars=null,dollarsWait=null,spending=null,dollarsNote=null}:{steps:ChecklistStep[];onContinue:()=>void;fund?:FundCard|null;onCheck?:()=>void;screen?:ReactNode;dollars?:DollarsCard|null;dollarsWait?:string|null;spending?:ReactNode;
 /** Under the dollars card: the approval keys that are not the connected wallet. */dollarsNote?:ReactNode}) {
 const next=nextStep(steps);
 // With no step list for this wallet, the card still offers the way back into setup.
 if(!next&&steps.length)return null;
 if(!next)return <section className="op-setup" aria-labelledby="op-setup-title" data-home-section="setup">
  <div className="op-home-section-head"><h2 id="op-setup-title">Set up your agent</h2></div>
  <button type="button" className="op-button op-button-primary" onClick={onContinue}>Continue setup</button>
 </section>;
 const inline=inlineScreen(next,fund,!!screen);
 return <section className="op-setup" aria-labelledby="op-setup-title" data-home-section="setup">
  <div className="op-home-section-head"><h2 id="op-setup-title">Set up your agent</h2></div>
  <ol className="op-setup-steps">{steps.map(s=><li key={s.n} data-step={s.n} data-state={s.state}>
   <span className="op-setup-n" aria-hidden="true" data-mark={s.state==='done'?'done':undefined}>{s.state==='done'?null:s.n}</span>
   <div><strong>{s.title}</strong><span className="op-setup-sub">{s.state==='attention'?'Something here needs a look.':s.state==='done'?'Done':s.sub}</span></div>
  </li>)}</ol>
  {inline==='fund'&&fund&&<HomeFund card={fund} onCheck={onCheck} dollars={dollars} waiting={dollarsWait} dollarsNote={dollarsNote}/>}
  {next.n===3&&spending}
  {inline==='engine'&&<div className="op-setup-screen" data-screen={next.n}>{screen}</div>}
  <button type="button" className={inline?'op-button':'op-button op-button-primary'} onClick={onContinue}>{inline?'See every setup detail':`${next.n===1&&steps.every(s=>s.state!=='done')?'Start':'Continue'}: ${next.title.replace(/\?$/,'')}`}</button>
 </section>;
}

/** The rail for a configured Safe is read with its setup scope (an
 * unscoped read is refused once a Safe is set up on the network); before
 * any Safe, by network. */
export async function readHomeRail(chain:string,scope:SafeScope|null,token:string,signal?:AbortSignal):Promise<Envelope> {
 if(!scope)return fetchRail(chain,token,signal);
 const values=new URLSearchParams({chain,setup_scope:JSON.stringify({expected_destination_chain_id:scope.chainId,destination_safe:scope.safe,expected_destination_safe:scope.address})});
 const res=await callOrbit(`/api/onboarding/rail?${values}`,{headers:{Authorization:`Bearer ${token}`},cache:'no-store',signal});
 if(!res.ok)throw new Error('rail unavailable');
 return scopedRail(parseScopedEnvelope(await res.json()));
}

/** Reads the setup rail for `chain` and shows the steps; nothing when there is no rail. */
export function HomeSetup({chain,scope=null,onContinue,screen=null,onEmpty}:{chain:string|null;scope?:SafeScope|null;onContinue:()=>void;screen?:ReactNode;
 /** Told whether the card shows nothing (every step on the rail is done), so the lead never says
  *  "The next step is below." over an empty space. */onEmpty?:(empty:boolean)=>void}) {
 const [env,setEnv]=useState<Envelope|null>(null);
 // Once a read has answered without steps, the card still offers Continue setup (never before, no flash).
 const [read,setRead]=useState(false);
 const [tick,setTick]=useState(0);
 useEffect(()=>{
  if(!chain)return;
  const ctrl=new AbortController();
  Promise.resolve().then(()=>readHomeRail(chain,scope,TOKEN,ctrl.signal)).then(e=>{setEnv(e);setRead(true);},()=>{setEnv(null);setRead(true);});
  return()=>ctrl.abort();
 },[chain,scope?.safe,scope?.address,tick]);
 const fund=fundCard(env);
 // While a transfer is awaited, the steps follow it without a reload.
 useEffect(()=>{
  if(!fund)return;
  const t=window.setTimeout(()=>setTick(n=>n+1),10000);
  return()=>window.clearTimeout(t);
 },[fund?.kind,fund?.address,tick]);
 // While the agent's gas is awaited, the dollars can go to the
 // Safe's address too (owned by the owner's wallets from creation).
 const [predicted,setPredicted]=useState<OnboardingStatus['predicted_safe']|null>(null);
 useEffect(()=>{
  if(!chain||fund?.kind!=='gas'){setPredicted(null);return;}
  let alive=true;
  consoleCall<OnboardingStatus>('get_onboarding_status',{chain},{fresh:true}).then(s=>{if(alive)setPredicted(s.predicted_safe??null);},()=>{if(alive)setPredicted(null);});
  return()=>{alive=false;};
 },[chain,fund?.kind,tick]);
 const steps=checklist(env);
 // Step 3 on a wallet that exists: the spending plan waits while setup is held at the access key. Read fresh, so a key Orbit
 // has just set up shows the plan at once. `null` = not read yet (nothing actionable flashes meanwhile); a read that fails
 // offers the plan as before.
 const approving=!!steps&&nextStep(steps)?.n===3&&!!scope;
 const [keyPending,setKeyPending]=useState<boolean|null>(null);
 useEffect(()=>{
  if(!approving||!scope){setKeyPending(null);return;}
  let alive=true;
  consoleCall<OnboardingStatus>('get_onboarding_status',{safe:scope.safe},{fresh:true}).then(s=>{if(alive)setKeyPending(keyStepPending(s));},()=>{if(alive)setKeyPending(false);});
  return()=>{alive=false;};
 },[approving,scope?.safe,tick]);
 useEffect(()=>{
  if(!approving||keyPending!==true)return;
  const t=setTimeout(()=>setTick(n=>n+1),KEY_RECHECK_MS);
  return()=>clearTimeout(t);
 },[approving,keyPending,tick]);
 const empty=setupCardEmpty(steps);
 useEffect(()=>{onEmpty?.(empty);},[empty,onEmpty]);
 // Step 3 shows the one spending plan to approve.
 if(!steps)return read?<HomeSetupView steps={[]} onContinue={onContinue}/>:null;
 const dollars=dollarsCard(predicted,chain);
 return steps?<HomeSetupView steps={steps} onContinue={onContinue} fund={fund} onCheck={()=>setTick(n=>n+1)} screen={screen} dollars={dollars} dollarsNote={dollars?.owners.length?<OtherKeysNote owners={dollars.owners} chain={dollars.chain}/>:null} dollarsWait={dollarsWaiting(predicted,chain)} spending={nextStep(steps)?.n===3&&(!scope||keyPending===false)?<FundingPlanCard/>:null}/>:null;
}
