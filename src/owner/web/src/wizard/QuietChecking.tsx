// A quiet "Checking your setup…" never lasts minutes with nothing to do. After QUIET_CHECK_MS it says what is pending in
// plain words: the spending plan's gas still on its way to this network (in Orbit's own words for that line), or else that
// Orbit is slow to answer. It only reads the saved plan (existing_only): a check while setup is
// being prepared must never make a plan the owner then has to approve. Either way it keeps checking by itself and offers Check now.
import {useEffect,useState} from 'react';
import {consoleCall} from '../api';
import {fundingChainName} from './FundingDestination';

export const QUIET_CHECK_MS=15_000;
/** From here on a working line names what it is waiting for. */
export const NAMED_WAIT_MS=60_000;
type PlanRead={networks?:{chain?:string;lines?:{kind?:string;words?:string;state?:{state?:string}|null}[]}[]}|null;
/** Orbit's words for this network's gas line while it is still on its way; null when none is pending. */
export function pendingGasWords(plan:PlanRead,chain:string):string|null{
 const line=plan?.networks?.find(n=>n.chain===chain)?.lines?.find(l=>l.kind==='gas_route');
 const state=line?.state?.state;
 return line&&typeof line.words==='string'&&line.words.trim()&&(!state||state==='waiting'||state==='attempted')?line.words.trim():null;
}

export function QuietChecking({chain,onCheck}:{chain:string;/** `byItself`: the page's own check, not the owner's press. */onCheck?:(byItself?:boolean)=>void}){
 const [late,setLate]=useState(false),[gas,setGas]=useState<string|null>(null),[tick,setTick]=useState(0),[pressed,setPressed]=useState(false);
 useEffect(()=>{const t=setTimeout(()=>setLate(true),QUIET_CHECK_MS);return()=>clearTimeout(t);},[]);
 useEffect(()=>{
  if(!late)return;let alive=true;
  void consoleCall<PlanRead>('get_funding_plan',{existing_only:true}).then(p=>{if(alive)setGas(pendingGasWords(p,chain));},()=>{if(alive)setGas(null);});
  const t=setTimeout(()=>{onCheck?.(true);setPressed(false);setTick(n=>n+1);},QUIET_CHECK_MS);
  return()=>{alive=false;clearTimeout(t);};
 },[late,tick,chain]); // eslint-disable-line react-hooks/exhaustive-deps
 // The quiet line fades in only after a moment (CSS), so a read that lands at once (Finishing → Fund your Orbit wallet)
 // never flashes a lone "Checking your setup…" between two screens.
 if(!late)return <section className="wz-stop wz-working" data-stop="reading"><h2 className="wz-h wz-quiet-later" role="status">Checking your setup…</h2></section>;
 const network=fundingChainName(chain).replace(/ mainnet$/,'');
 const check=onCheck?<> <button type="button" className="wz-text-link" disabled={pressed} onClick={()=>{onCheck();setPressed(true);setTick(n=>n+1);}}>{pressed?'Checking…':'Check now'}</button></>:null;
 if(gas)return <section className="wz-stop wz-working" data-stop="reading" data-waiting="gas"><h2 className="wz-h">{`Waiting for network fees to arrive on ${network}.`}</h2>
  <p className="wz-lede" role="status">{`Your spending plan is sending them: ${gas}. This can take a few minutes; nothing else is needed from you.`}</p>
  <p className="wz-small wz-muted">This page continues by itself.{check}</p></section>;
 return <section className="wz-stop wz-working" data-stop="reading" data-waiting="orbit"><h2 className="wz-h">Still checking your setup.</h2>
  <p className="wz-lede" role="status">Orbit is taking longer than usual to answer. Nothing is lost; this page keeps checking by itself.</p>
  {check&&<p className="wz-small wz-muted">{check}</p>}</section>;
}

/** A working screen's line ("Nothing for you to do…") that turns into "Still checking your setup…" with Check now after
 *  QUIET_CHECK_MS, so a frozen read never leaves the screen silent for minutes. Check now starts the quiet moment again.
 *  After NAMED_WAIT_MS it says what it waits for (waitsFor); Check now doesn't take that back, the next step does. */
export function LateLine({normal,waitsFor,onCheck}:{normal:string;waitsFor?:string;onCheck?:()=>void}){
 const [late,setLate]=useState(false),[round,setRound]=useState(0);
 useEffect(()=>{setLate(false);const t=setTimeout(()=>setLate(true),QUIET_CHECK_MS);return()=>clearTimeout(t);},[round]);
 const [named,setNamed]=useState<string|null>(null);
 useEffect(()=>{setNamed(null);if(!waitsFor)return;const t=setTimeout(()=>setNamed(waitsFor),NAMED_WAIT_MS);return()=>clearTimeout(t);},[waitsFor]);
 if(named&&named===waitsFor)return <p className="wz-lede" role="status" data-late="" data-waits-for="">{named}{onCheck&&<> <button type="button" className="wz-text-link" onClick={()=>{onCheck();setRound(n=>n+1);}}>Check now</button></>}</p>;
 if(!late)return <p className="wz-lede" role="status">{normal}</p>;
 return <p className="wz-lede" role="status" data-late="">Still checking your setup… Orbit is taking longer than usual to answer; this page keeps checking by itself.{onCheck&&<> <button type="button" className="wz-text-link" onClick={()=>{onCheck();setRound(n=>n+1);}}>Check now</button></>}</p>;
}
