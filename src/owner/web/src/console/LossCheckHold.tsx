import {useEffect,useState} from 'react';
import {liftLossCheckHold,type Pending} from '../api';

export interface Hold {machine:string;text:string}
const name=(m:string)=>m||'your wallet';
/** What is held, in plain words, from the pending read. Nothing held gives an empty list. */
export function holdsFrom(p:Pick<Pending,'breaker_trips'|'breaker_holds'>|null):Hold[] {
 if(!p)return [];
 const out=new Map<string,Hold>();
 for(const t of p.breaker_trips??[]){
  const m=(t as {machine?:unknown})?.machine;
  if(typeof m==='string')out.set(m,{machine:m,text:`The loss check has put ${name(m)} on hold. Your agent can still close positions, but it can’t add to them.`});
 }
 for(const h of p.breaker_holds??[]){
  if(out.has(h.machine)||!(h.positions>0))continue;
  const own=h.owner_only??0,n=h.positions,one=n===1;
  const text=own>=n
   ?`Adding to ${one?'a position':`${n} positions`} on ${name(h.machine)} is on hold, waiting for you to lift it. Closing is still allowed.`
   :own>0
    ?`Adding to ${n} positions on ${name(h.machine)} is on hold. Some are paused until a check succeeds; ${own===1?'one is':`${own} are`} waiting for you to lift it. Closing is still allowed.`
    :`Adding to ${one?'a position':`${n} positions`} on ${name(h.machine)} is paused until a check succeeds. Closing is still allowed.`;
  out.set(h.machine,{machine:h.machine,text});
 }
 return [...out.values()];
}
/** Shown only while something is held. One button: the owner's own reset, which lifts every kind of hold. */
export function LossCheckHold({pending,lift=liftLossCheckHold}:{pending:Pending|null;lift?:(machine:string)=>Promise<unknown>}) {
 const [lifted,setLifted]=useState<string[]>([]);
 const [busy,setBusy]=useState<string|null>(null);
 const [failed,setFailed]=useState(false);
 // The page's own poll hands over a fresh read; it is the truth again.
 useEffect(()=>setLifted([]),[pending]);
 const holds=holdsFrom(pending).filter(h=>!lifted.includes(h.machine));
 if(!holds.length)return null;
 const act=async(machine:string)=>{
  setBusy(machine);setFailed(false);
  try{await lift(machine);setLifted(l=>[...l,machine]);}catch{setFailed(true);}
  finally{setBusy(null);}
 };
 return <section className="loss-hold" aria-label="On hold">{holds.map(h=><div className="loss-hold-row" key={h.machine}><p>{h.text}</p><button type="button" className="primary" disabled={busy===h.machine} onClick={()=>void act(h.machine)}>Lift the hold</button></div>)}{failed&&<p role="status" className="muted">Couldn’t lift the hold just now. Nothing was changed; try again in a moment.</p>}</section>;
}
