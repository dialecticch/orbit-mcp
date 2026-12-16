// Rules page: the plain names, groups and value formats of the agent rules (the signed mandate) and the on-chain limits. Pure
// functions only; the pages in AgentRules.tsx and OnchainLimits.tsx read and stage through the existing paths
// (propose_global_mandate, module settings, checkout drafts).
import {fieldName} from '../components/MandateView';
import {chainName} from './ChainIcon';
import type {Field} from './MandatePanel';
import type {ControlKey} from './OnchainControlsPanel';
import type {RecipientRow,Recipients} from '../api';

export type RuleFormat='usd'|'pct'|'bps'|'dur'|'x'|'n'|'text'|'choice'|'list';
export interface RuleDef {key:string;label:string;fmt:RuleFormat;options?:readonly {value:string;label:string}[];
 /** Shown from the start; the others wait behind "Show more rules" until changed. */ main?:boolean;
 /** The approved draft's sentence for the open row; Orbit's own help otherwise. */ help?:string;
 /** The plain reading of the shown value, matching the limits review (display only; editing keeps fmt). */ show?:(shown:string,raw:string)=>string}
const YES_NO=[{value:'yes',label:'Yes'},{value:'no',label:'No'}] as const;
const ON_OFF=[{value:'yes',label:'On'},{value:'no',label:'Off'}] as const;
/** The agent-rule cards in page order, with the prototype's plain labels. Keys are the interview's field ids without `global.`. */
export const RULE_GROUPS:readonly {id:string;title:string;note?:string;rows:readonly RuleDef[]}[]=[
 {id:'spending',title:'Spending',note:'Exits and closing positions never count against these.',rows:[
  {key:'caps.per_tx',label:'Most it can put in one action',fmt:'usd',main:true,help:'Anything bigger is refused. Exits don’t count. Money above what you planned to start with counts after a day.'},
  {key:'caps.daily_deployment',label:'Most it can put in per day',fmt:'usd',main:true,help:'One amount for all your wallets together, over any 24 hours. Moves between your own wallets don’t count. Money above what you planned to start with counts after a day.'},
  {key:'caps.per_token',label:'Limits for specific tokens',fmt:'list',help:'A separate limit per action for tokens you pick.'},
 ]},
 {id:'losses',title:'Losses',rows:[
  {key:'circuit_breaker.enabled',label:'Stop new positions after losses',fmt:'choice',options:ON_OFF,main:true,help:'Your agent stops adding and swapping when a limit below is reached. Each wallet is checked on its own.'},
  {key:'circuit_breaker.max_window_loss_bps_of_nav',main:true,help:'Once losses reach this, your agent stops adding.',label:'Pause when losses in one window reach',fmt:'bps',show:v=>`${v} of everything in your Orbit wallets`},
  {key:'circuit_breaker.max_bleeding_actions',help:'This many losing actions also stop it, even if the losses are small.',label:'Pause after this many losing actions',fmt:'n',show:v=>`${v} in one loss window`},
  {key:'circuit_breaker.bleed_threshold',help:'Smaller losses still add up and can stop it too.',label:'An action counts as losing when it loses',fmt:'n',show:(v,raw)=>{const n=Number(raw);return Number.isFinite(n)?`${+(n*100).toFixed(2)}% or more of the most one action may lose`:v;}},
  {key:'circuit_breaker.window_cooldown_multiple',help:'How far back losses are added up. A network with a longer wait looks further back.',label:'Loss window',fmt:'n',show:v=>`${v} times the wait between actions`},
  {key:'circuit_breaker.retrip_escalation_window_s',label:'Waits for you if it stops again within',fmt:'dur',help:'After a stop, it goes on by itself once those losses are older than the loss window. If it stops again within this time, it waits until you let it go on.'},
 ]},
 {id:'asking',title:'Asking you first',rows:[
  {key:'review.mode',main:true,label:'How it asks',fmt:'choice',options:[{value:'explicit_approval',label:'Waits for your approval'},{value:'veto_window',label:'Goes ahead unless you object'},{value:'no_review',label:'Never asks'}]},
  {key:'review.above_per_tx',label:'Asks first above, per action',fmt:'usd',main:true,help:'Smaller actions go ahead without asking.'},
  {key:'review.above_daily',label:'Asks first above, per day',fmt:'usd',help:'Once this much has gone in over 24 hours, your agent asks first.'},
  {key:'review.window_s',label:'How long a request waits',fmt:'dur'},
  {key:'review.quiet_hours',label:'Quiet hours',fmt:'text',help:'Only when it goes ahead unless you object: your time to say no doesn’t run during these hours. Smaller actions that don’t ask still go ahead.'},
  {key:'review.expiry_multiplier',label:'Unanswered requests expire after',fmt:'x',help:'When it waits for your approval, an unanswered request expires after this many times the wait.'},
 ]},
 {id:'pace',title:'Pace',rows:[
  {key:'cadence.max_actions_per_hour',label:'Actions per hour',fmt:'n',help:'All your wallets together. Exits are never held back by this.'},
  {key:'cadence.max_actions_per_day',label:'Actions per day',fmt:'n',help:'Over any 24 hours, all your wallets together. Exits are never held back by this.'},
 ]},
 {id:'old-prices',title:'Old prices',rows:[
  {key:'staleness.l1_after_s',label:'Stop adding when prices are older than',fmt:'dur',help:'After this, your agent can’t put more in.'},
  {key:'staleness.l2_after_s',label:'Only exits when prices are older than',fmt:'dur',help:'After this, your agent can only exit, pay back or close.'},
  {key:'staleness.l2_policy',label:'Name for that state',fmt:'choice',options:[{value:'exit_only',label:'Exits only'},{value:'hold',label:'Hold'}]},
  {key:'staleness.require_market_data',label:'Needs a price before acting',fmt:'choice',options:YES_NO},
 ]},
 {id:'risk',title:'Risk',rows:[
  {key:'caps.max_position_concentration_pct',help:'What you owe on a position is taken off first.',label:'Most in a single position',fmt:'pct',show:v=>`${v} of everything in your Orbit wallets`},
  {key:'caps.max_protocol_concentration_pct',help:'All networks count together.',label:'Most in a single protocol',fmt:'pct',show:v=>`${v} of everything in your Orbit wallets`},
  {key:'scope.allow_debt_positions',label:'Can borrow',fmt:'choice',options:YES_NO,main:true,help:'Paying back is always allowed.'},
  {key:'caps.max_group_leverage',label:'Most borrowing in one protocol',fmt:'x',help:'1× means no borrowing. 2× means $2 put in for every $1 of your own.'},
  {key:'caps.max_perp_leverage',label:'Most leverage when trading',fmt:'x',main:true,help:'3× means positions of up to three times the money behind them.'},
  {key:'caps.exit_capacity_pct',label:'Largest position vs. how fast it can exit',fmt:'pct',help:'Compared with what could be taken out in 24 hours, where the package gives that figure. Lower is safer.'},
  {key:'scope.denied_position_ids',label:'Positions it may never touch',fmt:'list',help:'Your agent can’t touch these, not even to exit.'},
 ]},
];
/** The two rows the Sending tokens card shows per recipient. */
export const TRANSFER_KEYS=['caps.per_target','caps.per_target_daily'] as const;
export const ruleKey=(field:string)=>field.replace(/^global\./,'');
const DEFS=new Map(RULE_GROUPS.flatMap(g=>g.rows.map(r=>[r.key,r] as const)));
export function ruleDef(field:string):RuleDef|undefined {return DEFS.get(ruleKey(field));}
/** A row the cards do not place (per-network overrides, renewal): its plain name. */
export function otherRuleLabel(field:string):string {return fieldName(ruleKey(field));}
/** A per-network row whose answer is "inherit"/none only repeats the global setting, so it isn't a
 *  second row on the page (it still shows while editing, to set an override). */
export function inheritsGlobal(field:Pick<Field,'field'|'baseline'>,value:string|null|undefined):boolean {
 return field.field.startsWith('chains.')&&isNone(value??field.baseline);
}
/** Fields that no card places; they are shown in "Other rules" so nothing signed is hidden. */
export function unplacedFields(fields:readonly Field[]):Field[] {
 return fields.filter(f=>!DEFS.has(ruleKey(f.field))&&!(TRANSFER_KEYS as readonly string[]).includes(ruleKey(f.field)));
}

const isNone=(v:string|null|undefined)=>v==null||!v.trim()||/^(none|inherit|<none>)$/i.test(v.trim());
const money=(v:string)=>{const n=Number(v);return Number.isFinite(n)?`$${n.toLocaleString('en-US',{maximumFractionDigits:2})}`:v;};
/** 3600 → "1 hour", 90 → "90 seconds", 0 → "None". */
export function durationWords(seconds:number):string {
 if(!Number.isFinite(seconds)||seconds<0)return String(seconds);
 if(seconds===0)return 'None';
 for(const [unit,size] of [['day',86400],['hour',3600],['min',60]] as const)if(seconds%size===0){const k=seconds/size;return unit==='min'?`${k} min`:`${k} ${unit}${k===1?'':'s'}`;}
 return `${seconds} seconds`;
}
/**
 * Orbit's own minimum for a field (`minimum`), checked before Review so the owner isn't sent to a
 * refusal. The number is always Orbit's, never the page's; only a whole number below it is caught, and
 * anything else (words, "none") is left to Orbit's own answer.
 */
export function belowMinimum(field:Pick<Field,'field'|'minimum'>,value:string|null|undefined):string|null {
 const min=field.minimum,v=(value??'').trim();
 if(typeof min!=='number'||!Number.isSafeInteger(min)||min<=0||!/^(0|[1-9][0-9]*)$/.test(v)||Number(v)>=min)return null;
 const fmt=DEFS.get(ruleKey(field.field))?.fmt;
 const words=fmt==='dur'?(min<60||min%60!==0?`${min} seconds`:durationWords(min)):fmt==='bps'?`${+(min/100).toFixed(2)}%`:String(min);
 return `Enter at least ${words}.`;
}
/**
 * The line under one recipient (`/api/owner/recipients` row), in the owner's words. `token` is the
 * token's name as the page knows it (null when the row names none).
 */
export function recipientWords(r:Pick<RecipientRow,'source'|'per_transfer'|'per_day'|'refused'|'symbol'>,general:Recipients['general'],token:string|null):string {
 if(r.refused)return 'Your agent can’t send here. It has no limit set.';
 if(r.source==='gas_top_up')return `Network-fee top-ups · up to ${r.per_transfer.amount??'0'} ${r.symbol||'ETH'} each`;
 const usd=(v:string|null|undefined)=>v==null?null:money(v);
 if(r.per_transfer.kind==='general'){
  const parts=[usd(general.per_transfer)&&`${usd(general.per_transfer)} per transfer`,usd(general.per_day)&&`${usd(general.per_day)} per day`].filter(Boolean);
  return `No limit of its own, so your general limits apply${parts.length?`: ${parts.join(', ')}`:''}.`;
 }
 const limits=[r.per_transfer.amount!=null&&`${usd(r.per_transfer.amount)} per transfer`,r.per_day?.amount!=null&&`${usd(r.per_day.amount)} per day`].filter(Boolean).join(', ');
 return [token,limits].filter(Boolean).join(' · ');
}
/** The paired row, in the words the owner knows it by, for "Enter less than …". */
const BELOW_WORDS:Record<string,string>={'caps.per_tx':'your limit per transaction','caps.daily_deployment':'your limit per day','staleness.l2_after_s':'the age of the second price'};
/**
 * Orbit's own pairing (`must_be_below`): this value must stay strictly below the other row's, so an
 * equal or higher number is caught before Review. A row with no number on either side is left to Orbit.
 */
export function notBelowPair(field:Pick<Field,'field'|'must_be_below'>,values:Readonly<Record<string,string>>,fields:readonly Pick<Field,'field'|'baseline'>[]):string|null {
 const other=field.must_be_below;if(!other)return null;
 const num=(v:string|null|undefined)=>{const t=(v??'').trim();return /^(0|[1-9][0-9]*)(\.[0-9]+)?$/.test(t)?Number(t):null;};
 const mine=num(values[field.field]),otherRaw=other in values?values[other]:fields.find(f=>f.field===other)?.baseline,limit=num(otherRaw);
 if(mine===null||limit===null||mine<limit)return null;
 const key=ruleKey(other),shown=ruleValue(other,String(otherRaw).trim()),words=BELOW_WORDS[key]??fieldName(key).toLowerCase();
 return `Enter less than ${shown} (${words}).`;
}
/** What "none" means for a row, in plain words. */
function noneWords(key:string):string {
 if(key==='review.mode')return 'Never asks';
 if(key==='auto_renew')return 'Off';
 if(key==='caps.per_token')return 'Same as the general limit';
 if(key==='scope.denied_position_ids'||key==='review.quiet_hours')return 'None';
 return 'No limit';
}
/** An interview value as the page shows it. */
export function ruleValue(field:string,raw:string|null|undefined):string {
 const key=ruleKey(field),def=DEFS.get(key),v=(raw??'').trim();
 const shown=formattedValue(key,def,v);
 return def?.show&&!isNone(v)&&shown!==noneWords(key)?def.show(shown,v):shown;
}
/** The value for a row's right side, and the words after it for the line under the label ("3%" / "of everything in your Orbit wallets"). */
export function ruleValueParts(field:string,raw:string|null|undefined):{value:string;sub:string|null} {
 const full=ruleValue(field,raw),key=ruleKey(field),short=formattedValue(key,DEFS.get(key),(raw??'').trim());
 return full!==short&&full.startsWith(short)?{value:short,sub:full.slice(short.length).trim()}:{value:full,sub:null};
}
function formattedValue(key:string,def:RuleDef|undefined,v:string):string {
 if(key==='caps.max_perp_leverage'){if(/^no perps$/i.test(v))return 'No trading';if(/^no cap$/i.test(v))return 'No limit';}
 if(isNone(v))return noneWords(key);
 if(!def)return v;
 switch(def.fmt){
  case 'usd':return money(v);
  case 'pct':return `${v}%`;
  case 'bps':{const n=Number(v);return Number.isFinite(n)?`${+(n/100).toFixed(2)}%`:v;}
  case 'dur':{const n=Number(v);return Number.isFinite(n)?durationWords(n):v;}
  case 'x':return `${v}×`;
  case 'choice':return def.options?.find(o=>o.value===v.toLowerCase())?.label??v;
  case 'list':return v.split(',').filter(s=>s.trim()).length+' set';
  default:return v;
 }
}
/** The unit shown beside a plain inline editor. Basis points and seconds never reach one: they use UnitInput. */
export function editorUnit(fmt:RuleFormat):{pre:string;suf:string} {
 return {pre:fmt==='usd'?'$':'',suf:({pct:'%',x:'×'} as Partial<Record<RuleFormat,string>>)[fmt]??''};
}
/** Edited rows: an answer that differs from what is signed now. Blank and "none" are the same answer. */
export function changedFields(fields:readonly Field[],values:Readonly<Record<string,string>>):string[] {
 const norm=(v:string|null|undefined)=>isNone(v)?'none':String(v).trim();
 return fields.filter(f=>f.field in values&&norm(values[f.field])!==norm(f.baseline)).map(f=>f.field);
}
/** The save bar: every change, and how many signatures apply them (one for the agent rules, one per wallet). */
export function rulesSavebarMessage(changes:number,signatures:number):string {
 return `${changes} change${changes===1?'':'s'}. You’ll sign ${signatures<2?'once':`${signatures} times`} to apply ${changes===1?'it':'them'}.`;
}
export function agentSavebarMessage(n:number):string {
 return n===0?'No changes yet.':`${n} change${n===1?'':'s'}. You'll sign once to apply them.`;
}
/** "0xA=1000,0xB=250" → [{address,amount}] in the order written. */
export function parseRecipientCaps(raw:string|null|undefined):{address:string;amount:string}[] {
 if(isNone(raw))return [];
 return String(raw).split(',').map(s=>s.trim()).filter(Boolean).flatMap(entry=>{const i=entry.indexOf('=');return i>0?[{address:entry.slice(0,i).trim(),amount:entry.slice(i+1).trim()}]:[];});
}
export interface Recipient {address:string;perTransfer:string|null;perDay:string|null}
/** The wallets your agent may send to, with both caps (per transfer, per day). */
export function recipients(perTarget:string|null|undefined,perTargetDaily:string|null|undefined):Recipient[] {
 const daily=new Map(parseRecipientCaps(perTargetDaily).map(r=>[r.address.toLowerCase(),r.amount]));
 return parseRecipientCaps(perTarget).map(r=>({address:r.address,perTransfer:r.amount,perDay:daily.get(r.address.toLowerCase())??null}));
}
export function recipientLine(r:Recipient):string {
 const per=r.perTransfer?`Up to ${money(r.perTransfer)} per transfer`:'No amount set';
 return r.perDay?`${per}, ${money(r.perDay)} per day`:per;
}

// ---------- On-chain limits ----------
export interface OnchainRow {key:ControlKey;label:string;fmt:'bps'|'dur'}
export const ONCHAIN_GROUPS:readonly {id:string;title:string;note:string;rows:readonly OnchainRow[]}[]=[
 {id:'price',title:'Price protection',note:'The most value a single action may lose to price impact and fees.',rows:[
  {key:'swap_loss_bps',label:'On a swap',fmt:'bps'},
  {key:'position_increase_loss_bps',label:'When adding to a position',fmt:'bps'},
  {key:'position_decrease_loss_bps',label:'When taking out of a position',fmt:'bps'},
 ]},
 {id:'waits',title:'Waiting times',note:'The least time between two actions of the same kind.',rows:[
  {key:'swap_cooldown_seconds',label:'Between swaps',fmt:'dur'},
  {key:'instruction_cooldown_seconds',label:'Between repeats of the same action',fmt:'dur'},
  {key:'bridge_cooldown_seconds',label:'Between moves to another network',fmt:'dur'},
 ]},
];
export function onchainValue(fmt:'bps'|'dur',raw:string|null|undefined):string {
 if(raw==null||!/^[0-9]+$/.test(raw))return 'Unavailable';
 const n=Number(raw);
 return fmt==='bps'?`${+(n/100).toFixed(2)}%`:durationWords(n);
}
/** Draft cells are keyed `${control}@${safe}`. */
export const cellKey=(key:ControlKey,safe:string)=>`${key}@${safe}`;
export function changedCells(draft:Readonly<Record<string,string>>,current:(key:ControlKey,safe:string)=>string|null):{key:ControlKey;safe:string;value:string}[] {
 return Object.entries(draft).flatMap(([cell,value])=>{
  const at=cell.lastIndexOf('@'),key=cell.slice(0,at) as ControlKey,safe=cell.slice(at+1);
  return value.trim()!==''&&value.trim()!==(current(key,safe)??'')?[{key,safe,value:value.trim()}]:[];
 });
}
/** "2 changes on Base and Ethereum. That's 2 Safe transactions." — one transaction per network. */
export function onchainSavebarMessage(changes:readonly {safe:string}[],chainOf:(safe:string)=>string):string {
 if(!changes.length)return 'No changes yet.';
 const nets=[...new Set(changes.map(c=>chainName(chainOf(c.safe))))];
 const list=nets.length<3?nets.join(' and '):`${nets.slice(0,-1).join(', ')} and ${nets[nets.length-1]}`;
 return `${changes.length} change${changes.length===1?'':'s'} on ${list}. That's ${nets.length} wallet transaction${nets.length===1?'':'s'}.`;
}
