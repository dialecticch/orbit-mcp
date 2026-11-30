// Rules page: the plain names, groups and value formats of the agent rules (the signed mandate) and the on-chain limits. Pure
// functions only; the pages in AgentRules.tsx and OnchainLimits.tsx read and stage through the existing paths
// (propose_global_mandate, module settings, checkout drafts).
import {fieldName} from '../components/MandateView';
import {chainName} from './ChainIcon';
import type {Field} from './MandatePanel';
import type {ControlKey} from './OnchainControlsPanel';

export type RuleFormat='usd'|'pct'|'bps'|'dur'|'x'|'n'|'text'|'choice'|'list';
export interface RuleDef {key:string;label:string;fmt:RuleFormat;options?:readonly {value:string;label:string}[];
 /** The plain reading of the shown value, matching the limits review (display only; editing keeps fmt). */ show?:(shown:string,raw:string)=>string}
const YES_NO=[{value:'yes',label:'Yes'},{value:'no',label:'No'}] as const;
const ON_OFF=[{value:'yes',label:'On'},{value:'no',label:'Off'}] as const;
/** The agent-rule cards in page order, with the prototype's plain labels. Keys are the interview's field ids without `global.`. */
export const RULE_GROUPS:readonly {id:string;title:string;note?:string;rows:readonly RuleDef[]}[]=[
 {id:'spending',title:'Spending',note:'Exits and closing positions never count against these.',rows:[
  {key:'caps.per_tx',label:'Most it can put in one action',fmt:'usd'},
  {key:'caps.daily_deployment',label:'Most it can put in per day',fmt:'usd'},
  {key:'caps.per_token',label:'Limits for specific tokens',fmt:'list'},
 ]},
 {id:'losses',title:'Losses',rows:[
  {key:'circuit_breaker.enabled',label:'Stop new positions after losses',fmt:'choice',options:ON_OFF},
  {key:'circuit_breaker.max_window_loss_bps_of_nav',label:'Pause when losses in one window reach',fmt:'bps',show:v=>`${v} of everything in your Orbit wallets`},
  {key:'circuit_breaker.max_bleeding_actions',label:'Pause after this many losing actions',fmt:'n',show:v=>`${v} in one loss window`},
  {key:'circuit_breaker.bleed_threshold',label:'An action counts as losing when it loses',fmt:'n',show:(v,raw)=>{const n=Number(raw);return Number.isFinite(n)?`${+(n*100).toFixed(2)}% or more of the most one action may lose`:v;}},
  {key:'circuit_breaker.window_cooldown_multiple',label:'Loss window',fmt:'n',show:v=>`${v} times the wait between actions`},
  {key:'circuit_breaker.retrip_escalation_window_s',label:'Waits for you if it stops again within',fmt:'dur'},
 ]},
 {id:'asking',title:'Asking you first',rows:[
  {key:'review.mode',label:'How it asks',fmt:'choice',options:[{value:'explicit_approval',label:'Waits for your approval'},{value:'veto_window',label:'Goes ahead unless you object'},{value:'no_review',label:'Never asks'}]},
  {key:'review.above_per_tx',label:'Asks first above, per action',fmt:'usd'},
  {key:'review.above_daily',label:'Asks first above, per day',fmt:'usd'},
  {key:'review.window_s',label:'How long a request waits',fmt:'dur'},
  {key:'review.quiet_hours',label:'Quiet hours',fmt:'text'},
  {key:'review.expiry_multiplier',label:'Unanswered requests expire after',fmt:'x'},
 ]},
 {id:'pace',title:'Pace',rows:[
  {key:'cadence.max_actions_per_hour',label:'Actions per hour',fmt:'n'},
  {key:'cadence.max_actions_per_day',label:'Actions per day',fmt:'n'},
 ]},
 {id:'old-prices',title:'Old prices',rows:[
  {key:'staleness.l1_after_s',label:'Stop adding when prices are older than',fmt:'dur'},
  {key:'staleness.l2_after_s',label:'Only exits when prices are older than',fmt:'dur'},
  {key:'staleness.l2_policy',label:'Name for that state',fmt:'choice',options:[{value:'exit_only',label:'Exits only'},{value:'hold',label:'Hold'}]},
  {key:'staleness.require_market_data',label:'Needs a price before acting',fmt:'choice',options:YES_NO},
 ]},
 {id:'risk',title:'Risk',rows:[
  {key:'caps.max_position_concentration_pct',label:'Most in a single position',fmt:'pct',show:v=>`${v} of everything in your Orbit wallets`},
  {key:'caps.max_protocol_concentration_pct',label:'Most in a single protocol',fmt:'pct',show:v=>`${v} of everything in your Orbit wallets`},
  {key:'scope.allow_debt_positions',label:'Can borrow',fmt:'choice',options:YES_NO},
  {key:'caps.max_group_leverage',label:'Most borrowing in one protocol',fmt:'x'},
  {key:'caps.max_perp_leverage',label:'Most leverage when trading',fmt:'x'},
  {key:'caps.exit_capacity_pct',label:'Largest position vs. how fast it can exit',fmt:'pct'},
  {key:'scope.denied_position_ids',label:'Positions it may never touch',fmt:'list'},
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
