// The on-chain pause, where the owner sees it and lifts it. The Pause dialog
// can also pause on-chain ("Only you can lift an on-chain pause"), so
// Overview shows this card whenever a network reads paused on-chain, and
// its one action prepares the lift. The lift itself is a Safe-app change,
// which then shows in Needs you like every other one.
import {useEffect,useState} from 'react';
import {getOnchain,setOnchain,type OnchainLine} from '../api';
import {lostAnswer} from '../transport';
import {Card,CardHead,Notice} from './ui';

export const NETWORK_FAILED='Nothing was sent. Orbit couldn’t reach your networks just now; try again.';
/** No answer: it may have gone out. Pausing and stopping stay pressable: a second network fee is better than no pause. */
export const PAUSE_UNCONFIRMED='Orbit couldn’t confirm this, so it may have gone out. You can press again now.';
export const LIFT_UNCONFIRMED='Orbit couldn’t confirm this. Check again before you prepare the lift once more.';
export const LIFT_CHECKED='Orbit couldn’t confirm the last try. If a change waits for you in your Safe app, approve that one; otherwise prepare the lift again.';
export const PAGE_EXPIRED='This page has expired. Ask your agent to open the owner page again, or do this from chat.';
/**
 * What a failed on-chain pause or lift says. The endpoint's errors are already plain sentences (it has no
 * refusal codes), so they are shown as they are; an expired page (401 / "unauthorized") says so; anything
 * without a sentence (the network, a bare status) gets the plain fallback.
 */
export function onchainFailure(e:unknown):string {
 const err=e as {status?:number;message?:unknown;body?:{error?:unknown}}|null;
 const m=typeof err?.message==='string'?err.message.trim():'';
 if(err?.status===401||m==='unauthorized')return PAGE_EXPIRED;
 // Shown only when Orbit sent a string that reads as a sentence (words and an ending stop), never a code or a number.
 const said=err?.body&&typeof err.body.error!=='string'&&err.body.error!==undefined?'':m;
 if(typeof err?.status==='number'&&/^[A-Z][^\n]{2,300}[.!?]$/.test(said)&&/\s/.test(said))return said;
 return typeof err?.status!=='number'||lostAnswer(e)?PAUSE_UNCONFIRMED:NETWORK_FAILED;
}

/** A failed read of the on-chain state: an expired page says so; anything else is the plain line. */
export const ONCHAIN_UNREAD='We couldn’t check for on-chain pauses just now.';
export function onchainReadFailure(e:unknown):string {return onchainFailure(e)===PAGE_EXPIRED?PAGE_EXPIRED:ONCHAIN_UNREAD;}

/**
 * Each network's on-chain state in plain words, and the owner's way to lift a pause. Nothing when all run.
 * Every network shows whatever Safe the switcher has chosen: the lift prepares it for every paused network.
 */
export function OnchainSection({lines,onLift,lifting,liftResult,failed=false,unsure=null,onCheck,readFailed=false,onRetry,pageFailed=false}:{lines:OnchainLine[]|null;onLift:()=>void;lifting:boolean;liftResult:OnchainLine[]|null;failed?:string|false|null;/** A lift with no answer: it isn't offered again before the networks were read. */unsure?:'reading'|'failed'|null;onCheck?:()=>void;readFailed?:string|false;onRetry?:()=>void;
 /** Every Overview read failed: the lead sentence already says so with Try again, so no second red card. */
 pageFailed?:boolean}) {
 if(readFailed&&!lines&&!pageFailed)return <Card as="section" className="v-span-3 v-onchain" aria-labelledby="onchain-title" data-onchain-card="unread">
  <CardHead id="onchain-title" title="On-chain pause"/>
  <div className="v-card-body"><Notice tone="error" action={onRetry&&readFailed!==PAGE_EXPIRED&&<button type="button" className="v-btn" onClick={onRetry}>Try again</button>}>{readFailed}</Notice></div>
 </Card>;
 if(!lines||!lines.some(l=>l.state!=='running'))return null;
 const pausedCount=lines.filter(l=>l.state==='paused').length,offer=pausedCount>0&&!liftResult&&!unsure;
 // Only what isn't running; a lift result that is all running says so line by line.
 const after=liftResult??lines,shown=after.some(l=>l.state!=='running')?after.filter(l=>l.state!=='running'):after;
 const sub=offer?(pausedCount>1?`Orbit prepares the lift for all ${pausedCount} paused networks; you approve each in its Safe app.`:'Orbit prepares the change; you approve it in your Safe app.'):undefined;
 return <Card as="section" className="v-span-3 v-onchain" aria-labelledby="onchain-title" data-onchain-card="">
  <CardHead id="onchain-title" title="On-chain pause" sub={sub}
   actions={offer?<button type="button" className="v-btn" disabled={lifting} onClick={onLift}>{lifting?'Preparing…':'Prepare the lift'}</button>:undefined}/>
  <div className="v-card-body">
   <ul className="op-onchain-lines">{shown.map(l=><li key={l.safe} data-onchain={l.state}>{l.sentence}</li>)}</ul>
   {failed&&<Notice tone="error" action={unsure&&<button type="button" className="v-btn" disabled={unsure==='reading'} onClick={onCheck}>{unsure==='reading'?'Checking…':'Check again'}</button>}>{failed}</Notice>}
  </div>
 </Card>;
}

/** Reads the on-chain state of every network (again whenever the agent's state changes) and prepares the lift. */
export function useOnchainPause(agentState:string|null,onLifted:()=>void,read=getOnchain,lift=()=>setOnchain('resume')) {
 const [lines,setLines]=useState<OnchainLine[]|null>(null),[lifting,setLifting]=useState(false),[lifted,setLifted]=useState<OnchainLine[]|null>(null),[failed,setFailed]=useState<string|null>(null);
 const [readFailed,setReadFailed]=useState<string|false>(false),[tick,setTick]=useState(0);
 useEffect(()=>{let alive=true;setReadFailed(false);Promise.resolve().then(read).then(r=>{if(alive){setLines(r.networks);setLifted(null);}},e=>{if(alive)setReadFailed(onchainReadFailure(e));});return()=>{alive=false;};},[agentState,read,tick]);
 const [unsure,setUnsure]=useState<'reading'|'failed'|null>(null);
 const check=()=>{setUnsure('reading');setFailed(LIFT_UNCONFIRMED);Promise.resolve().then(read).then(r=>{setLines(r.networks);setLifted(null);setUnsure(null);setFailed(r.networks.some(l=>l.state==='paused')?LIFT_CHECKED:null);onLifted();},()=>setUnsure('failed'));};
 const go=()=>{setLifting(true);setFailed(null);Promise.resolve().then(lift).then(r=>{setLifted(r.networks);onLifted();},e=>{const f=onchainFailure(e);if(f===PAUSE_UNCONFIRMED)check();else setFailed(f);}).finally(()=>setLifting(false));};
 return {lines,lifting,liftResult:lifted,failed,unsure,onCheck:check,onLift:go,readFailed,onRetry:()=>setTick(t=>t+1)};
}
