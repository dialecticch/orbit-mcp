// What Overview and Portfolio show, derived from the portfolio model. Pure.
// Holdings group as Tokens (by symbol, one row per network, nothing merged across networks), Earning (lent out, a vault or
// a pool) and Trading (the Hyperliquid account).
import {chainName} from './ChainIcon';
import {globalPortfolioModel,leftOutWallets,holdingGroups,partialEligible,realWallets,partialPortfolio,visibleHoldingGroups,decimal,type GlobalPortfolioSnapshot,type LeftOutWallet,type TransferCheck,type HoldingGroup,type PortfolioRow,type PortfolioSnapshot} from './portfolioModel';
import {unpricedCount} from './purposeModel';
import type {SafeScope} from './ownerNavigation';
import type {TimelineEntry} from '../api';

export type HoldingKind='tokens'|'earning'|'trading';
/** Fixed colour per type (never per rank), from the validated chart set. */
export const HOLDING_KINDS:readonly {id:HoldingKind;label:string;color:string;caption:string}[]=[
 {id:'tokens',label:'Tokens',color:'var(--c1)',caption:'Held as they are, one row per network'},
 {id:'earning',label:'Earning',color:'var(--c4)',caption:'Lent out, in a vault or a pool'},
 {id:'trading',label:'Trading',color:'var(--c5)',caption:'Hyperliquid account'},
];
const NETWORK_SLOTS=['var(--g1)','var(--g2)','var(--g3)'];

/** One line under a holding: a loan's collateral or debt, or an open perp position. */
export interface HoldingLine {id:string;label:string;amount:string|null;value:bigint|null;/** A position's profit or loss, not a value. */pnl?:boolean}
export interface HoldingRow {
 id:string;kind:HoldingKind;
 /** The symbol for a token; the holding's own label otherwise. */
 name:string;network:string;amount:string|null;
 /** null: couldn't be priced. */
 value:bigint|null;
 /** Some of it uses a last-known price. */
 estimate:boolean;
 /** The protocol of its first row, as Orbit names it. */
 protocol?:string|null;
 lines:HoldingLine[];
 /** Shown, not added: where its money is counted instead, in Orbit's words. */
 elsewhere?:string;
}
export interface ChartPart {key:string;label:string;color:string;value:bigint}
export interface PortfolioSummary {
 /** The headline; null when nothing could be valued. Same rule as Home's. */
 total:bigint|null;
 /** Some holdings couldn't be priced, so the total is what could be. */
 approximate:boolean;
 unpriced:number;
 /** The holdings without a price, by name; the total leaves them out. */
 unpricedNames:string[];
 /** Assets and debt; `owe` is null or zero when there is no debt. */
 own:bigint|null;owe:bigint|null;
 byType:ChartPart[];
 byNetwork:ChartPart[];
 /** Holdings grouped by type, in the fixed type order; empty types left out. */
 groups:{kind:HoldingKind;label:string;color:string;caption:string;total:bigint;rows:HoldingRow[]}[];
 /** Value on its way between networks: shown, never counted. */
 moving:{count:number;value:bigint|null};
 /** Some Safe or account couldn't be read, so its holdings are missing. */
 unreadable:boolean;
 /** Every wallet here is left out: there is no total, not even zero. */
 noTotal:boolean;
 /** Wallets the total leaves out because they aren't set up. */
 leftOut:string[];
 /** Transfers whose outcome Orbit doesn't know. */
 transfers:string[];
 /** Each Safe or account that couldn't be read, named; it is left out of every total. */
 missing:MissingPart[];
}
/** Something that couldn't be read. `short` goes after the total ("without Ethereum"); `label` in the sentence. */
export interface MissingPart {short:string;label:string}
/** Said instead of a total, never $0: every connected wallet is left out. Orbit's agent says the same. */
export const NO_TOTAL='None of your connected wallets is set up with Orbit, so there is no total.';
const NO_TOTAL_ONE='This wallet isn’t set up with Orbit, so there is no total.';
const HOLDS={something:'Orbit found funds in it.',unknown:'Orbit doesn’t know yet whether it holds anything.'};
export const TRANSFER_LINES:Record<TransferCheck,string>={
 checking:'A transfer is still being checked, so your total may be too low. Don’t send it again.',
 not_found:'Orbit couldn’t confirm a transfer, so your total may be wrong. Don’t send it again.',
 unknown:'Orbit couldn’t check whether a transfer is still on its way, so your total may be wrong.'};
/** What may be missing from the total, and whether there is one at all. */
function totalGaps(doc:GlobalPortfolioSnapshot):Pick<PortfolioSummary,'noTotal'|'leftOut'|'transfers'> {
 const out=leftOutWallets(doc),noTotal=out.length>0&&!doc.safes.length&&!(doc.core_accounts??[]).length;
 // Anything else than Orbit's "nothing found" may be a gap.
 const holds=(w:LeftOutWallet)=>w.holds==='nothing_found'?null:HOLDS[w.holds==='something'?'something':'unknown'];
 const alone=noTotal&&doc.chosen&&out.length===1;
 const leftOut=alone?[NO_TOTAL_ONE,holds(out[0])].filter((x):x is string=>!!x)
  :[...(noTotal?[NO_TOTAL]:[]),...out.flatMap(w=>{const h=holds(w);return h?[`${w.display_name?.trim()||w.safe} isn’t set up with Orbit, so the total leaves it out. ${h}`]:[];})];
 // Only a missing field means there is nothing to say; a word this page doesn't know may be anything.
 const checks=doc.safes.map(s=>s.transfer_check&&(s.transfer_check==='checking'||s.transfer_check==='not_found'?s.transfer_check:'unknown'));
 return {noTotal,leftOut,transfers:(['checking','not_found','unknown'] as const).filter(k=>checks.includes(k)).map(k=>TRANSFER_LINES[k])};
}
/** The Safe rows as list_safes gives them, for naming a Safe that couldn't be read. */
export interface SafeRow {name:string;display_name?:string|null;chain:string}

/** "≈ $X · without Ethereum": the headline says what it leaves out. */
export function withoutText(missing:readonly MissingPart[]):string {
 return missing.length?` · without ${missing.map(m=>m.short).join(', ')}`:'';
}
/** "Your Ethereum Safe couldn’t be read just now, so it’s left out of the total." */
export function missingSentence(m:MissingPart):string {
 return `Your ${m.label} couldn’t be read just now, so it’s left out of the total.`;
}
/** What the total leaves out for want of a price, by name. */
export function unpricedSentences(s:Pick<PortfolioSummary,'unpricedNames'>):string[] {
 const n=s.unpricedNames;
 return n.length>1?[`${n.join(' and ')} have no price just now, so they aren’t in the total.`]:n.length?[`${n[0]} has no price just now, so it isn’t in the total.`]:[];
}
function missingParts(doc:GlobalPortfolioSnapshot,rows:readonly SafeRow[]):MissingPart[] {
 const out:MissingPart[]=[];
 for(const s of doc.safes){
  if(!('error' in s))continue;
  const row=rows.find(r=>r.name===s.safe);
  const own=row?.display_name?.trim();
  if(own)out.push({short:own,label:`${own} wallet`.replace(/ wallet wallet$/i,' wallet')});
  else if(row){
   const shared=rows.filter(r=>r.chain===row.chain).length>1,network=chainName(row.chain);
   out.push(shared?{short:`${network} (${row.name})`,label:`${network} wallet ${row.name}`}:{short:network,label:`${network} wallet`});
  } else out.push({short:'one wallet',label:'wallet'});
 }
 if((doc.core_accounts??[]).some(c=>c.issues?.length&&!c.accounts?.length))out.push({short:'Hyperliquid',label:'Hyperliquid account'});
 return out;
}

/** The document narrowed to one Safe (and its Hyperliquid account). No scope: unchanged. */
export function scopeDoc(given:GlobalPortfolioSnapshot,scope?:SafeScope|null):GlobalPortfolioSnapshot {
 const doc=realWallets(given);
 if(!scope)return doc;
 const address=scope.address.toLowerCase();
 const mine=(s:GlobalPortfolioSnapshot['safes'][number])=>'error' in s?s.safe===scope.safe
  :(s.safe??s.machine)===scope.safe||(!!s.safe_address&&s.safe_address.toLowerCase()===address&&s.chain_id===scope.chainId);
 const {chain_allocation:_drop,...global}=doc.global;
 if(global.left_out)global.left_out=leftOutWallets(doc).filter(w=>w.safe===scope.safe||(w.address?.toLowerCase()===address&&w.chain===scope.chain));
 return {...doc,chosen:true,safes:doc.safes.filter(mine),core_accounts:(doc.core_accounts??[]).filter(c=>c.safe===scope.safe||c.safe_address?.toLowerCase()===address),global,
  ...(doc.gas_wallets?{gas_wallets:doc.gas_wallets.filter(g=>g.chain===scope.chain)}:{})};
}

function kindOf(g:HoldingGroup):HoldingKind|null {
 if(g.core)return 'trading';
 const c=(g.rows.find(r=>r.counted!==false)??g.rows[0])?.category;
 return c==='defi'?'earning':c==='perps'?'trading':c==='spot'?'tokens':null;
}
function symbolOf(r:PortfolioRow):string {
 const unit=r.quantity?.split(' ').slice(1).join(' ').trim();
 return unit||r.name;
}
/** Where a row sits, as the owner names it: the network, plus the Safe's name when two Safes share one. */
function sourceLabels(doc:GlobalPortfolioSnapshot):Map<string,string> {
 const snaps=doc.safes.filter((s):s is PortfolioSnapshot=>!('error' in s));
 const perChain=new Map<string,number>();
 for(const s of snaps){const k=String(s.chain_id??s.chain);perChain.set(k,(perChain.get(k)??0)+1);}
 const out=new Map<string,string>();
 for(const s of snaps){
  const prefix=s.chain_id&&s.safe_address?`${s.chain_id}:${s.safe_address.toLowerCase()}`:`${s.chain}:${s.safe??s.machine}`;
  const shared=(perChain.get(String(s.chain_id??s.chain))??0)>1;
  out.set(prefix,shared?`${chainName(s.chain)} · ${s.display_name||s.safe||s.machine||'Wallet'}`:chainName(s.chain));
 }
 return out;
}
function networkOf(r:PortfolioRow,sources:Map<string,string>):string {
 if(r.venue==='core')return 'Hyperliquid';
 for(const [prefix,label] of sources)if(r.id.startsWith(`${prefix}:`))return label;
 return r.chain?chainName(r.chain):'';
}
/** The all-Safes model appends " · <network>" to a holding's name; the Network column says it instead. */
function plainName(name:string,network:string):string {
 const at=network?name.indexOf(` · ${network}`):-1;
 if(at>0)return name.slice(0,at);
 return name.replace(/ · (Base|Ethereum|HyperEVM|Hyperliquid|Arbitrum|Optimism)( · .*)?$/,'');
}

/** A trading account whose value Orbit doesn't add, because another balance holds it: the reason, else null. */
function notAdded(g:HoldingGroup):string|null {
 const values=g.rows.filter(r=>r.kind==='value');
 return values.length>0&&values.every(r=>r.counted===false)?values[0].countedNote??'Not counted':null;
}
function holdingRow(g:HoldingGroup,kind:HoldingKind,sources:Map<string,string>):HoldingRow {
 const first=g.rows[0],network=first?networkOf(first,sources):'';
 const estimate=g.rows.some(r=>r.indicative);
 const protocol=g.rows.find(r=>r.protocol)?.protocol??null;
 if(kind==='trading'&&g.core){
  const open=g.rows.filter(r=>r.kind==='exposure');
  return {id:g.id,kind,name:'Hyperliquid account',network:'Hyperliquid',amount:null,value:g.value,estimate,protocol,...(notAdded(g)?{elsewhere:notAdded(g)!}:{}),
   lines:open.map(r=>({id:r.id,label:r.name,amount:r.quantity,value:r.value,pnl:true}))};
 }
 if(g.linked){
  return {id:g.id,kind,name:plainName(g.name,network),network,amount:null,value:g.value,estimate,protocol,
   lines:g.rows.map(r=>({id:r.id,label:`${r.debt?'Borrowed':'Collateral'} · ${symbolOf(r)}`,amount:r.quantity,value:r.value}))};
 }
 if(g.rows.length===1&&first){
  return {id:g.id,kind,name:kind==='tokens'?symbolOf(first):plainName(first.holdingLabel??first.name,network),network,amount:first.quantity,value:g.value,estimate,protocol,lines:[]};
 }
 return {id:g.id,kind,name:plainName(g.name,network),network,amount:null,value:g.value,estimate,protocol,
  lines:g.rows.map(r=>({id:r.id,label:plainName(r.name,network),amount:r.quantity,value:r.value}))};
}

export function portfolioSummary(doc:GlobalPortfolioSnapshot,safes:readonly SafeRow[]=[]):PortfolioSummary {
 const model=globalPortfolioModel(doc);
 const sources=sourceLabels(doc);
 const unpriced=unpricedCount(model.rows);
 const partial=partialPortfolio(model.rows,'USD');
 const total=model.nav??partial.net;
 const approximate=model.nav===null&&partial.net!==null;
 const own=model.nav!==null?model.assets:partial.assets,owe=model.nav!==null?model.debt:partial.debt;
 // Totals count every holding; only the small lines (under $0.50) are hidden from the table.
 const counted=holdingGroups(model.rows),visible=visibleHoldingGroups(model.rows,'USD');
 const groups:PortfolioSummary['groups']=[];
 for(const k of HOLDING_KINDS){
  const all=counted.filter(g=>kindOf(g)===k.id);
  // An account counted elsewhere has no value of its own, but its open positions still show.
  if(!all.length||all.every(g=>(g.value===null||g.value===0n)&&!(notAdded(g)&&g.rows.some(r=>r.kind==='exposure'))))continue;
  const sum=all.reduce((s,g)=>s+(g.value??0n),0n);
  const rows=visible.filter(g=>kindOf(g)===k.id).map(g=>holdingRow(g,k.id,sources));
  const dust=sum-rows.reduce((s,r)=>s+(r.value??0n),0n);
  if(dust!==0n)rows.push({id:`${k.id}:small`,kind:k.id,name:'Small balances',network:'',amount:'Under $0.50 each',value:dust,estimate:false,lines:[]});
  groups.push({kind:k.id,label:k.label,color:k.color,caption:k.caption,total:sum,rows});
 }
 // An estimated total counts only the priced rows it can check (partialEligible); both charts sum exactly
 // those rows, so they add up to it even when a holding is only partly priced.
 const inEstimate=(r:PortfolioRow)=>r.value!==null&&partialEligible(r,'USD');
 const typeValue=(k:HoldingKind,total:bigint)=>approximate?counted.filter(g=>kindOf(g)===k).flatMap(g=>g.rows).filter(inEstimate).reduce((s,r)=>s+r.value!,0n):total;
 const byType=HOLDING_KINDS.map(k=>({key:k.id,label:k.label,color:k.color,value:typeValue(k.id,groups.find(g=>g.kind===k.id)?.total??0n)})).filter(p=>p.value>0n);
 // Networks keep the order the Safes are configured in, so a network keeps its grey.
 const order:string[]=[];
 for(const s of doc.safes)if(!('error' in s)){const key=String(s.chain_id??'');if(key&&!order.includes(key))order.push(key);}
 const estimateChains=()=>{const m=new Map<string,bigint>();for(const r of model.rows)if(inEstimate(r)&&r.chain)m.set(r.chain,(m.get(r.chain)??0n)+r.value!);return [...m].map(([id,value])=>({id,name:chainName(id),value}));};
 const chains=approximate?estimateChains():model.chainModel.reason?partial.chains.map(c=>({id:c.id,name:c.name,value:c.value})):model.chainModel.data.map(c=>({id:c.id,name:chainName(c.name),value:c.value}));
 const keyOf=(id:string)=>{const s=doc.safes.find(x=>!('error' in x)&&(String(x.chain_id)===id||x.chain===id)) as PortfolioSnapshot|undefined;return s?.chain_id?String(s.chain_id):id;};
 const byNetwork=chains.filter(c=>c.value>0n).map(c=>{const key=keyOf(c.id);const i=order.indexOf(key);return {key,label:c.name,value:c.value,color:NETWORK_SLOTS[(i<0?order.length:i)%NETWORK_SLOTS.length]};})
  .sort((a,b)=>(order.indexOf(a.key)+1||99)-(order.indexOf(b.key)+1||99));
 const transit=model.rows.filter(r=>r.category==='transit');
 const movingValues=transit.map(r=>r.value).filter((v):v is bigint=>v!==null);
 const unpricedNames=[...new Set(model.rows.filter(r=>r.counted!==false&&r.value===null&&r.category!=='transit'&&!/^0(\.0*)?( |$)/.test(r.quantity??'')).map(r=>r.category==='spot'?symbolOf(r):r.holdingLabel??r.name))];
 return {...totalGaps(doc),total,approximate,unpriced,unpricedNames,own,owe,byType,byNetwork,groups,
  moving:{count:transit.length,value:transit.length&&movingValues.length===transit.length?movingValues.reduce((s,v)=>s+v,0n):null},
  unreadable:doc.safes.some(x=>'error' in x)||(doc.core_accounts??[]).some(c=>c.issues?.length&&!c.accounts?.length),missing:missingParts(doc,safes)};
}

/** The largest holdings, every type together. */
export function topHoldingRows(summary:PortfolioSummary,limit=5):HoldingRow[] {
 return summary.groups.flatMap(g=>g.rows).filter(r=>r.value!==null&&r.value>0n&&!r.id.endsWith(':small'))
  .sort((a,b)=>a.value!>b.value!?-1:a.value!<b.value!?1:a.name.localeCompare(b.name)).slice(0,limit);
}

/** A bigint money value as a number of dollars, for charts and shares only. */
export function dollars(value:bigint):number {return Number(value/10n**12n)/1e6;}
/** Whole-dollar money ("$9,659"), for the donut legends and the holdings list. */
export function wholeMoney(value:bigint):string {
 const n=Math.round(dollars(value));
 return `${n<0?'-':''}$${Math.abs(n).toLocaleString('en-US')}`;
}
/** "+$612.40" / "-$18.00". */
export function signedMoney(value:bigint):string {
 const unit=10n**18n,abs=value<0n?-value:value,cents=(abs*100n+unit/2n)/unit;
 const whole=(cents/100n).toString().replace(/\B(?=(\d{3})+(?!\d))/g,',');
 return `${value>0n?'+':value<0n?'-':''}$${whole}.${(cents%100n).toString().padStart(2,'0')}`;
}
/** A share of the total, one decimal ("12.3%"); "<0.1%" for a sliver. */
export function shareOf(value:bigint|null,total:bigint|null,digits=1):string {
 if(value===null||total===null||total<=0n||value<=0n)return '';
 const pct=dollars(value)/dollars(total)*100;
 const min=1/10**digits;
 return pct<min?`<${min}%`:`${pct.toFixed(digits)}%`;
}

// ------------------------------------------------- since yesterday ----

/** One Safe's `get_history` answer, as much of it as this needs. */
export interface HistoryRead {series?:{ts:string;nav:string|null;partial?:boolean}[]}
const DAY=86_400,SLACK=6*3_600;
/**
 * The change in total value since this time yesterday, summed across Safes.
 * Deposits, withdrawals and moves between networks count, so it is not profit.
 * null (hidden) unless every Safe has a complete reading now and one from
 * about a day ago.
 */
export function sinceYesterday(reads:(HistoryRead|null)[],nowUnix=Date.now()/1000):bigint|null {
 if(!reads.length)return null;
 let delta=0n;
 for(const read of reads){
  const points=(read?.series??[]).map(p=>({t:Date.parse(p.ts)/1000,nav:decimal(p.nav),partial:p.partial===true})).filter(p=>Number.isFinite(p.t)).sort((a,b)=>a.t-b.t);
  const latest=points[points.length-1];
  const before=[...points].reverse().find(p=>p.t<=nowUnix-DAY);
  if(!latest||!before||latest.t<nowUnix-SLACK||before.t<nowUnix-DAY-SLACK)return null;
  if(latest.nav===null||before.nav===null||latest.partial||before.partial)return null;
  delta+=latest.nav-before.nav;
 }
 return delta;
}

// ------------------------------------------------------------ activity ----

/** The Activity filters. "Needs a look" is the on-chain change no Orbit action made: never hidden. */
export type ActivityFilter='all'|'check'|'done'|'stopped'|'payments'|'safe';
/** A chain change no Orbit action made (`unmatched` in the record). */
export function needsALook(e:TimelineEntry):boolean {
 return (e.technical as {unmatched?:unknown}|null|undefined)?.unmatched===true;
}
/** A change to the Safe itself (limits, agent wallets, a pause), from the Safe's own events. */
export function safeChange(e:TimelineEntry):boolean {
 return e.category==='info'&&e.id.startsWith('event:')&&!needsALook(e);
}
export function activityMatches(e:TimelineEntry,f:ActivityFilter):boolean {
 switch(f){
  case 'all':return true;
  case 'check':return needsALook(e);
  case 'done':return e.category==='done';
  case 'stopped':return e.category==='stopped'||e.category==='failed';
  case 'payments':return e.category==='payment';
  case 'safe':return safeChange(e);
 }
}
export function activityFilters(entries:readonly TimelineEntry[]):{id:ActivityFilter;label:string}[] {
 const look=entries.filter(needsALook).length;
 return [{id:'all',label:'All'},{id:'check',label:look?`Needs a look (${look})`:'Needs a look'},{id:'done',label:'Done'},{id:'stopped',label:'Stopped or failed'},{id:'payments',label:'Payments'},{id:'safe',label:'Wallet changes'}];
}
/** The entries for one Safe. An entry with no Safe or network shows only under All Safes. */
export function entriesFor(entries:readonly TimelineEntry[],scope?:SafeScope|null):TimelineEntry[] {
 if(!scope)return [...entries];
 return entries.filter(e=>{
  const safe=(e.technical as {safe?:unknown}|null|undefined)?.safe;
  if(typeof safe==='string'&&safe)return safe===scope.safe;
  return !!e.network&&e.network===scope.chain;
 });
}

export type StatusKind='done'|'waiting'|'stopped'|'failed'|'progress'|'check'|'safe'|'neutral';
/** The status pill for an Activity line: the words always carry the meaning, not the colour. */
export function activityStatus(e:TimelineEntry):{status:StatusKind;label:string} {
 if(needsALook(e))return {status:'check',label:'Needs a look'};
 switch(e.category){
  case 'done':return {status:'done',label:'Done'};
  case 'waiting':return {status:'waiting',label:'Waiting for you'};
  case 'stopped':return {status:'stopped',label:'Stopped by your limits'};
  case 'failed':return {status:'failed',label:'Didn’t go through'};
  case 'progress':return {status:'progress',label:'In progress'};
  case 'payment':return /in progress/i.test(e.line)?{status:'progress',label:'In progress'}:/not taken/i.test(e.title)?{status:'neutral',label:'Not taken yet'}:{status:'done',label:'Paid'};
  case 'info':return safeChange(e)?{status:'safe',label:'Wallet change'}:{status:'neutral',label:'Update'};
 }
 return {status:'neutral',label:'Update'};
}
/** Who did it, when the record says. */
export function doneBy(e:TimelineEntry):string|null {
 const by=(e.technical as {requested_by?:unknown}|null|undefined)?.requested_by;
 if(by==='agent')return 'Your agent';
 if(by==='owner'||by==='you')return 'You';
 if(e.id.startsWith('event:'))return needsALook(e)?null:'Your wallet';
 if(e.id.startsWith('execution:')||e.id.startsWith('operation:'))return 'Your agent';
 return null;
}
