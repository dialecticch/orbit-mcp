// When something shown was read, in plain words ("09:12 today"). Pure.
import type {ProtectionNetwork} from '../api';
import {chainName} from './ChainIcon';
import {clock,dayLabel} from './timelineModel';
import type {GlobalPortfolioSnapshot,PortfolioSnapshot} from './portfolioModel';

/** "09:12 today", "yesterday, 18:05", or "Mon 14 Dec, 18:05". */
export function atText(unix:number,now=Date.now()):string {
 const day=dayLabel(unix,now);
 return day==='Today'?`${clock(unix)} today`:`${day==='Yesterday'?'yesterday':day}, ${clock(unix)}`;
}

/** When a portfolio document was read: its oldest wallet reading. null when it says nothing. */
export function readAt(doc:GlobalPortfolioSnapshot|null|undefined):number|null {
 const ts=(doc?.safes??[]).flatMap(s=>'error' in s?[]:[s.read?.status==='stale'&&s.read.observed_at?s.read.observed_at:Date.parse(s.as_of)/1000]).filter(Number.isFinite);
 return ts.length?Math.min(...ts):null;
}

/** Wallets whose read failed but whose last good value is in the total. */
export function staleWallets(doc:GlobalPortfolioSnapshot|null|undefined):{network:string;at:number}[] {
 return (doc?.safes??[]).filter((s):s is PortfolioSnapshot=>!('error' in s)&&s.read?.status==='stale'&&typeof s.read.observed_at==='number')
  .map(s=>({network:chainName(s.chain),at:s.read!.observed_at!}));
}

/** The protection line: on everywhere, something to look at, or not checked. Orbit's own status first (1.2); else the
 *  setup status the page already reads. null = nothing to say yet. */
export type ProtectionLine={state:'on';count:number}|{state:'off'}|{state:'unread'}|null;
/** One wallet's protection: `needs_restart` with a reason (or turned off) isn't checking it; without one it works and only
 *  waits for new settings. A failed check keeps the last reading as `stale`: still off is worth saying, still on isn't known. */
export function protectionWordOf(n:Pick<ProtectionNetwork,'state'|'reason'|'turned_off'|'read'>):'on'|'off'|'unread'|null {
 if(n.state==='off'||n.state==='needs_restart'&&(!!n.reason||n.turned_off===true))return 'off';
 if(n.state==='unknown'||n.read?.status==='unread'||n.read?.status==='stale')return 'unread';
 return n.state==='on'||n.state==='needs_restart'?'on':null;
}
export function protectionLine(networks:readonly ProtectionNetwork[]|null|undefined,fallback:'on'|'off'|'unread'|null,count:number):ProtectionLine {
 if(networks?.length){
  const words=networks.map(protectionWordOf);
  // Off anywhere is said first: a wallet that can't be read never hides one without protection.
  if(words.includes('off'))return {state:'off'};
  // So does a wallet Orbit sent no reading for (`count` wallets are in view).
  if(words.includes('unread')||networks.length<count)return {state:'unread'};
  // The setup status is read apart and can be the first to say protection is off: "on" never stands beside it.
  // Turning on is neither on nor off yet: nothing to say.
  return words.every(w=>w==='on')?fallback==='off'?{state:'off'}:{state:'on',count:networks.length}:null;
 }
 return fallback==='on'?{state:'on',count}:fallback?{state:fallback}:null;
}
