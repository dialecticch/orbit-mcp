// Adding a network reads Orbit's spending plan for it on the picker and says, before the click, what will happen. The one Add
// click approves the plan shown (a page click is the owner's approval of a plan) and is the go-ahead to start: the new wallet is
// then created without a second click (see LiveWizard). A short agent wallet falls back to the funding screen for the new
// network, which asks for the gas. Nothing here ever dead-ends.
import {callOrbit} from '../transport';
import {useEffect,useRef,useState} from 'react';
import {formatEther} from 'viem';
import {BASE_GAS_TOP_UP_CONFIRM,TOKEN,consoleCall,refusalData,type AddNetworkGasCheck,type BaseGasTopUpStatus,type SetupApprovalQuestion} from '../api';
import {chainName} from '../console/ChainIcon';

/** The network whose agent wallet pays add-network fees: every gas route and the gas check start on Base. */
const FEE_NETWORK=chainName('base');
import {hasSpends,noRetryStep,postApproval,type FundingPlan} from './FundingPlanCard';
import {SetupApprovalOne,askSetupApprovalQuestion,usableQuestion} from './SetupApprovalOne';
import {SWAP_FEE_LINE,markSwapFeeSaid} from './Signing';

/** Where the Add click's go-ahead is kept, for this network and source wallet. */
export const addNetworkStartKey=(chain:string,sourceAddress:string)=>`orbit:add-network-start:${chain}:${sourceAddress.toLowerCase()}`;
const SHORT_CODES=['source_reserve_short','source_gas_short'];
/** A plan Orbit can't work out for a moment (a refusal with `retry: true`) is read again by the page itself, this often and
 *  this far apart, before the page says so and offers Check again. A page wait, not a protocol limit. */
export const PLAN_READ_RETRY_MS=5000,PLAN_READ_TRIES=4;

type Read={kind:'reading'}|{kind:'plan';plan:FundingPlan}|{kind:'short';orbitWallet:boolean;why?:string}|{kind:'refused';code?:string;retry:boolean;message:string};

export function AddNetworkPlan({chain,sourceAddress,onContinue}:{chain:string;sourceAddress:string;onContinue:()=>void}) {
 const [read,setRead]=useState<Read>({kind:'reading'});
 const [round,setRound]=useState(0),[busy,setBusy]=useState(false),[line,setLine]=useState<string|null>(null);
 const readTries=useRef(0);
 useEffect(()=>{readTries.current=0;},[chain]);
 useEffect(()=>{
  let again:ReturnType<typeof setTimeout>|undefined;
  // A new network clears the last line; re-reading after a refused approval keeps it, so the owner sees why.
  let alive=true;setRead({kind:'reading'});
  consoleCall<FundingPlan>('get_funding_plan',{chains:[chain],refresh:true}).then(plan=>{if(alive){readTries.current=0;setRead({kind:'plan',plan});}},(e:unknown)=>{
   if(!alive)return;
   const data=refusalData(e);
   if(data?.code&&SHORT_CODES.includes(data.code)){
    // Orbit offers paying from the Orbit wallet only once it can; until then the choice stays hidden.
    const options=(data as {options?:unknown}).options;
    // When the plan can't have the Safe pay, Orbit says why in plain words, naming the Safe's fix first.
    const safeFix=Array.isArray(options)&&(options.includes('install_gas_top_up')||options.includes('fund_safe'));
    setRead({kind:'short',orbitWallet:Array.isArray(options)&&options.includes('orbit_wallet'),why:safeFix&&e instanceof Error&&e.message?e.message:undefined});return;
   }
   // Temporary by Orbit's own word: the page reads again by itself and keeps "Checking…" up meanwhile.
   if(data?.retry===true&&readTries.current<PLAN_READ_TRIES){readTries.current+=1;again=setTimeout(()=>setRound(n=>n+1),PLAN_READ_RETRY_MS);return;}
   setRead({kind:'refused',code:data?.code,retry:data?.retry!==false,message:e instanceof Error?e.message:''});
  });
  return()=>{alive=false;clearTimeout(again);};
 },[chain,round]);
 useEffect(()=>{setLine(null);},[chain]);
 const name=chainName(chain);
 const goAhead=()=>{try{localStorage.setItem(addNetworkStartKey(chain,sourceAddress),'yes');}catch{/* the next step then asks for its click */}};
 const plan=read.kind==='plan'?read.plan:null;
 // Add approves the whole plan (its digest covers every network), so only a well-formed plan
 // that pays this network is approved, and every spend in it is shown before the click.
 const lines=plan?.networks?.find(n=>n.chain===chain)?.lines??[];
 const pays=hasSpends(plan)&&lines.length>0&&(plan.status==='awaiting_approval'||(plan.status==='active'&&plan.approved));
 const shown=pays?plan!.networks.filter(n=>n.lines.length>0):[];
 const [combined,setCombined]=useState<SetupApprovalQuestion|null>(null);
 useEffect(()=>{setCombined(null);},[chain]);
 const add=async(twoSteps=false)=>{
  setBusy(true);setLine(null);
  // Orbit is asked first whether the plan and the limits go in one signature. Yes: the one screen replaces approving the plan here
  // and the limits step later. Any refusal or no answer: the plain Add.
  if(!twoSteps&&pays&&plan!.status==='awaiting_approval'){
   try{const r=await askSetupApprovalQuestion();if(r.ok&&usableQuestion(r.body)){setCombined(r.body);setBusy(false);return;}}catch{/* the plain Add */}
  }
  try{
   if(pays&&plan!.status==='awaiting_approval')await postApproval(plan!.digest);
   goAhead();onContinue();
  // A refused approval (the plan changed or ran out) never goes ahead and never re-sends the old plan.
  // The page reads the plan again and waits for a new click.
  }catch(e){
   // A request that never reached Orbit approved nothing and changed nothing; only a refusal means the plan changed.
   if(e instanceof TypeError){setLine('Orbit couldn’t be reached. Nothing was approved; try again.');return;}
   setLine('Your fees changed. Check them, then add again.');setRound(n=>n+1);}
  finally{setBusy(false);}
 };
 if(combined)return <SetupApprovalOne question={combined}
  onApproved={()=>{goAhead();onContinue();}}
  // Limits active, the plan not: read the plan again; the next Add approves it on its own.
  onPartial={r=>{setCombined(null);setLine(r.owner_sentence);setRound(n=>n+1);}}
  fallback={<div className="wz-actions"><button className="wz-primary" disabled={busy} onClick={()=>{setCombined(null);void add(true);}}>{`Add ${name}`}</button></div>}/>;
 const checkAgain=<button type="button" className="wz-text-link" onClick={()=>{readTries.current=0;setRound(n=>n+1);}}>Check again</button>;
 if(read.kind==='reading')return <div className="setup-add-plan" data-add-plan="reading">
  <p className="wz-small wz-muted" role="status">Checking what this costs…</p>
  <div className="wz-actions"><button className="wz-primary" disabled>{`Add ${name}`}</button></div>
 </div>;
 if(read.kind==='short')return <div className="setup-add-plan" data-add-plan="short">
  <p className="wz-small">{read.why??`Adding ${name} needs more network fees than your agent’s wallet has. Choose where they come from.`}</p>
  {/* This click is the owner's go-ahead, so it says what follows. */}
  <p className="wz-small wz-muted">{`Orbit starts adding ${name} as soon as they arrive.`}</p>
  {read.orbitWallet
   ?<GasFromOrbitWallet chain={chain} name={name} onGo={()=>{goAhead();onContinue();}} onGoAhead={goAhead}/>
   :<div className="wz-actions"><button className="wz-primary" onClick={()=>{goAhead();onContinue();}}>Send them from another wallet</button></div>}
 </div>;
 if(read.kind==='refused')return <div className="setup-add-plan" data-add-plan="refused">
  <p className="wz-small" role="status">{read.retry?(read.message||'Orbit couldn’t work out the setup fees just now.'):noRetryStep(read.code)} {checkAgain}</p>
  <div className="wz-actions"><button className="wz-primary" onClick={onContinue}>Continue</button></div>
 </div>;
 return <div className="setup-add-plan" data-add-plan={pays?'pays':'none'}>
  <ul className="wz-list setup-add-summary">
   {pays&&<li>{`Your agent’s wallet on ${FEE_NETWORK} pays the setup fees.`}</li>}
   {shown.flatMap(n=>[...n.lines.map(l=><li key={`${n.chain}:${l.id}`}>{l.words}</li>),...(n.reserve?[<li key={`${n.chain}:reserve`}>{n.reserve}</li>]:[])])}
   {pays&&plan!.note&&<li>{plan!.note}</li>}
   <li>{pays&&plan!.status==='awaiting_approval'?'Add approves these fees now. You approve the setup with your wallet at the end.':'You approve it once with your wallet at the end.'}</li>
   <li data-swap-fee="">{SWAP_FEE_LINE}</li>
  </ul>
  {line&&<p className="wz-small" role="status">{line}</p>}
  <div className="wz-actions"><button className="wz-primary" disabled={busy} onClick={()=>{markSwapFeeSaid(chain);void add();}}>{busy?'Adding…':`Add ${name}`}</button></div>
 </div>;
}

/** "0.0008 ETH": Base gas in ETH, at most six decimals, trailing zeros dropped. */
export function baseGasAmount(wei:string):string {
 const [whole,frac='']=formatEther(BigInt(wei)).split('.');
 const cut=frac.slice(0,6).replace(/0+$/,'');
 return `${whole}${cut?'.'+cut:''} ETH`;
}

/** How long the page follows a gas top-up before saying it's taking long and offering a way on (a page
 *  wait, the same as the setup's own long-wait line; not a protocol limit). */
export const FOLLOW_LONG_MS=10*60*1000;
type Gas={kind:'reading'}|{kind:'ready';check:AddNetworkGasCheck}|{kind:'enough';words?:string}|{kind:'cannot';words?:string}|{kind:'sending';status:BaseGasTopUpStatus|null}|{kind:'stopped';words:string};

/** The Orbit wallet pays the agent's Base gas. The amount is on the button; that click is the
 *  owner's one confirm and the go-ahead. Progress follows quietly; setup opens by itself when the gas is there. */
function GasFromOrbitWallet({chain,name,onGo,onGoAhead}:{chain:string;name:string;onGo:()=>void;onGoAhead:()=>void}) {
 const [gas,setGas]=useState<Gas>({kind:'reading'}),[round,setRound]=useState(0),[line,setLine]=useState<string|null>(null),[busy,setBusy]=useState(false);
 // Live again on every mount: React may mount, unmount and mount again (development checks), and a page that
 // stopped following the job would never open setup.
 const alive=useRef(true);useEffect(()=>{alive.current=true;return()=>{alive.current=false;};},[]);
 useEffect(()=>{
  let live=true;setGas({kind:'reading'});
  consoleCall<AddNetworkGasCheck>('get_add_network_gas_check',{chain},{fresh:true}).then(c=>{
   if(!live)return;
   // The read carries Orbit's own sentence, the amount still needed or that nothing is short.
   if(c.shortfall_wei==='0')return setGas({kind:'enough',words:c.message});
   const t=c.gas_top_up;
   setGas(t?.can_orbit_wallet_pay&&c.revision&&t.total_wei&&/^\d+$/.test(t.total_wei)?{kind:'ready',check:c}:{kind:'cannot',words:c.message});
  },()=>{if(live)setGas({kind:'cannot'});});
  return()=>{live=false;};
 },[chain,round]);
 // Follows the job every 2 s until it is done (setup opens) or stopped (Orbit's words, both ways stay open).
 const follow=async()=>{
  const started=Date.now();
  for(;;){
   if(Date.now()-started>FOLLOW_LONG_MS){setGas({kind:'stopped',words:'This is taking longer than usual. Orbit keeps going in the background; check again, or send the network fees from another wallet.'});return;}
   let st:BaseGasTopUpStatus|null=null;
   try{st=await consoleCall<BaseGasTopUpStatus>('get_base_gas_top_up_status',{},{fresh:true});}catch{/* read again */}
   if(!alive.current)return;
   if(st?.state==='done'){onGo();return;}
   if(st?.state==='stopped'){setGas({kind:'stopped',words:st.stopped||'Orbit couldn’t finish topping up your agent’s wallet, so it stopped. Try again in a moment.'});return;}
   setGas({kind:'sending',status:st});
   await new Promise(r=>setTimeout(r,2000));
   if(!alive.current)return;
  }
 };
 const send=async(c:AddNetworkGasCheck)=>{
  setBusy(true);setLine(null);
  try{
   const r=await callOrbit(BASE_GAS_TOP_UP_CONFIRM,{method:'POST',cache:'no-store',headers:{Authorization:`Bearer ${TOKEN}`,'Content-Type':'application/json'},body:JSON.stringify({revision:c.revision,amount_wei:c.gas_top_up!.total_wei})});
   const body=await r.json().catch(()=>({})) as {error?:string;data?:{code?:string}};
   if(!r.ok){
    const code=body.data?.code;
    if(code==='running'){onGoAhead();setGas({kind:'sending',status:null});void follow();return;}
    setLine(body.error||'Orbit couldn’t start this. Try again in a moment.');
    if(code==='unavailable')setGas({kind:'cannot'});else setRound(n=>n+1);
    return;
   }
   onGoAhead();setGas({kind:'sending',status:null});void follow();
  }catch{setLine('Orbit couldn’t be reached. Nothing was sent; try again.');}
  finally{setBusy(false);}
 };
 const other=<button className={gas.kind==='ready'?'wz-ghost':'wz-primary'} onClick={onGo}>Send them from another wallet</button>;
 const said=line&&<p className="wz-small" role="status">{line}</p>;
 if(gas.kind==='reading')return <div className="wz-actions">{other}</div>;
 if(gas.kind==='enough')return <><p className="wz-small" role="status">{gas.words||`Your agent’s wallet on ${FEE_NETWORK} has enough now.`}</p><div className="wz-actions"><button className="wz-primary" onClick={onGo}>{`Add ${name}`}</button></div></>;
 if(gas.kind==='cannot')return <>{said??(gas.words&&<p className="wz-small" role="status">{gas.words}</p>)}<div className="wz-actions">{other}</div></>;
 if(gas.kind==='sending'){
  const st=gas.status;
  const words=st?.state==='swapping'?'Swapping for network fees…':st?.calls_total?`Sending network fees to your agent… ${st.calls_done??0} of ${st.calls_total}`:'Sending network fees to your agent…';
  return <p className="wz-small" role="status" data-gas-top-up="sending">{words}</p>;
 }
 if(gas.kind==='stopped')return <><p className="wz-small" role="status">{gas.words}</p><div className="wz-actions"><button className="wz-primary" onClick={()=>setRound(n=>n+1)}>Try again</button>{other}</div></>;
 const t=gas.check.gas_top_up!,amount=baseGasAmount(t.total_wei!);
 const swaps=t.swappable_from.length>0&&BigInt(t.safe_wrapped_native_wei??'0')<BigInt(t.total_wei!);
 return <>
  {/* "The amount changed…" reads before the new amount it asks the owner to check. */}
  {said}
  <p className="wz-small">{`Your Orbit wallet can send ${amount} for it${swaps?`, swapping a little ${t.swappable_from[0]} first`:''}.`}</p>
  {/* A top-up that waits between sends and doesn't cover it all: Orbit's own sentence for what is left. */}
  {t.limit_note&&<p className="wz-small" role="status">{t.limit_note}</p>}
  <div className="wz-actions"><button className="wz-primary" disabled={busy} onClick={()=>void send(gas.check)}>{busy?'Starting…':`Send ${amount} from Orbit wallet`}</button>{other}</div>
 </>;
}
