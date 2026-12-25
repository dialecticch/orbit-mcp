import {openSetupStep} from './setupDone';
// What Home says, derived from reads the page already makes. Pure, so every sentence is tested without a server.
import type {AgentRunState,BillingStatus,NeedItem,OnboardingStatus} from '../api';
import {chainName} from './ChainIcon';
import {globalPortfolioModel,money,partialPortfolio,visibleHoldingGroups,type GlobalPortfolioSnapshot} from './portfolioModel';
import {waitingRootUpdate} from './PendingRootUpdate';
import {unpricedCount} from './purposeModel';
import type {SafeScope} from './ownerNavigation';

/** The Portfolio card. `approximate` when some holdings could not be priced. */
export interface PortfolioHeadline {value:string|null;approximate:boolean;unpriced:number}
export function portfolioHeadline(doc:GlobalPortfolioSnapshot|null):PortfolioHeadline {
 if(!doc)return {value:null,approximate:false,unpriced:0};
 const model=globalPortfolioModel(doc);
 const unpriced=unpricedCount(model.rows);
 if(model.nav!==null)return {value:money(model.nav,'USD'),approximate:false,unpriced};
 const partial=partialPortfolio(model.rows,'USD');
 return {value:partial.net===null?null:money(partial.net,'USD'),approximate:partial.net!==null,unpriced};
}

/** One Holdings line: what it is, its value, and a small network tag. */
export interface HoldingLine {id:string;name:string;value:string;network:string|null}
export function topHoldings(doc:GlobalPortfolioSnapshot|null,limit=4):HoldingLine[] {
 if(!doc)return [];
 const model=globalPortfolioModel(doc);
 return visibleHoldingGroups(model.rows,'USD').filter(g=>g.value!==null).slice(0,limit).map(g=>{
  const chain=g.rows[0]?.chain??null,network=chain?chainName(chain):null;
  // The all-Safes model appends " · <network>" to a holding's name; the tag says it instead.
  const name=network&&g.name.endsWith(` · ${network}`)?g.name.slice(0,-(network.length+3)):g.name;
  return {id:g.id,name,value:money(g.value,'USD'),network};
 });
}

/** The plan line: "Pro until 28 Oct" (the end of the period paid for), "Free plan", or nothing when it could not be checked. */
export function planLine(status:BillingStatus|null):string|null {
 if(!status||!Array.isArray(status.curators))return null;
 const verified=status.curators.filter(c=>c.read==='reported'&&c.safe_binding?.matches===true&&c.package_access?.status==='verified'&&Array.isArray(c.billing?.layers));
 if(!verified.length)return status.curators.length?null:'Free plan';
 const paid=verified.flatMap(c=>(c.billing?.layers??[]).filter(l=>(l.state==='current'||l.state==='due')&&l.tier&&l.tier!=='free'));
 if(!paid.length){
  // A tier granted by an access code has no paid layer; it is still that plan, never "Free".
  const granted=verified.map(c=>c.billing?.effective_tier).find(t=>(t?.granted_rank??0)>0&&t?.id&&t.id!=='free');
  return granted?`${granted.id!.charAt(0).toUpperCase()+granted.id!.slice(1)} plan`:'Free plan';
 }
 const best=paid.reduce((a,b)=>(b.rank??0)>(a.rank??0)?b:a);
 const tier=best.tier!.charAt(0).toUpperCase()+best.tier!.slice(1);
 const until=typeof best.next_payment_due==='string'&&Number.isFinite(Date.parse(best.next_payment_due))?new Date(best.next_payment_due).toLocaleDateString([], {day:'numeric',month:'short'}):null;
 return until?`${tier} until ${until}`:`${tier} plan`;
}

/** Protection across every Safe: on only when each one says so. */
export type ProtectionWord='on'|'off'|null;
export function protectionWord(statuses:(OnboardingStatus|null)[]):ProtectionWord {
 if(!statuses.length||statuses.some(s=>!s||!s.protection))return null;
 // Orbit couldn't check (e.g. the network refused a read): neither on nor off. Never "Protection off" for that.
 if(statuses.some(s=>s!.protection!.status==='unknown'))return null;
 return statuses.every(s=>s!.protection!.ready===true)?'on':'off';
}

export function agentWord(state:AgentRunState|null):string|null {
 return state==='running'?'Running':state==='paused'?'Paused':null;
}

/** One Needs-you entry. `action` is what the button does; the page maps it to a route. */
export type NeedsYouAction={kind:'proposal';id:string}|{kind:'root-update';scope:SafeScope}|{kind:'setup';scope?:SafeScope}
 /** Renew a due plan (Change plan, with that plan picked). */
 |{kind:'renew';tier:'basic'|'pro'}
 |{kind:'open';to:'billing'|'wallets'|'connections'|'protection'|'layout'|'changes'|'recovery'|'hyperliquid'|'activity';safe?:string|null;scope?:SafeScope};
export interface NeedsYouItem {id:string;title:string;detail?:string;action?:{label:string;to:NeedsYouAction}}

/** A due plan, in Billing's words: "Your Pro plan needs renewing. Payment was due on 22 November 2026." The date is
 * the end of the period paid for; no later date is ever shown. */
export function dueWords(plan:string,nextDue:string|null|undefined):string {
 const d=nextDue?new Date(nextDue):null;
 const due=d&&!Number.isNaN(d.getTime())?d.toLocaleDateString('en-GB',{day:'numeric',month:'long',year:'numeric',timeZone:'UTC'}):null;
 return due?`Your ${plan} plan needs renewing. Payment was due on ${due}.`:`Your ${plan} plan needs renewing.`;
}
/**
 * A paid plan whose payment is due (its payment date has passed and it is still on) is one Needs-you item, with the same action as
 * Billing: Renew. Read from the plan's own state in the billing read (`plan.status`, the word rules_read's
 * `billing()` turns into "A payment is due"), from the first curator that reports a plan, as Billing does. None
 * when Orbit's own renewal notice is already listed (it opens Billing, where the same Renew is), so it is never
 * listed twice.
 */
export function planDueNeeds(status:BillingStatus|null,server:readonly {id:string}[]|null=null):NeedsYouItem[] {
 if(!status||!Array.isArray(status.curators))return [];
 if(server?.some(n=>n.id.startsWith('renewal:')))return [];
 const entry=status.curators.find(c=>typeof c.plan?.tier==='string')??status.curators[0];
 const plan=entry?.plan,tier=plan?.tier;
 if(plan?.status!=='due'||(tier!=='basic'&&tier!=='pro'))return [];
 const name=tier==='pro'?'Pro':'Basic';
 const [title,detail]=dueWords(name,plan.next_payment_due).split('. ');
 return [{id:'plan-due',title:title.replace(/\.$/,''),...(detail?{detail}:{}),action:{label:`Renew ${name}`,to:{kind:'renew',tier}}}];
}
/** The buttons of the items Orbit lists for a wallet's setup, by id, as `pageNeeds` gives them. */
function actionById(id:string,scopes:SafeScope[]):NeedsYouItem['action'] {
 if(id==='setup')return {label:'Continue setup',to:{kind:'setup'}};
 const at=id.indexOf(':'),scope=at>0?scopes.find(s=>s.safe===id.slice(at+1)):undefined;
 if(!scope)return undefined;
 switch(id.slice(0,at)){
  case 'setup':return {label:'Continue setup',to:{kind:'setup',scope}};
  case 'root':return {label:'Review',to:{kind:'root-update',scope}};
  case 'backup':return {label:'Save your backup',to:{kind:'open',to:'recovery',scope}};
  case 'protection':return {label:'Open protection',to:{kind:'open',to:'protection',scope}};
  default:return undefined;
 }
}
/**
 * One list for this page and the paired page: when Orbit sends the whole list (`overview` is there), the page adds nothing
 * of its own and only puts its buttons on Orbit's items, by id. An Orbit that doesn't, or a list that couldn't be read
 * (`server` null), keeps the page's own items beside whatever came.
 */
export function wholeList(server:NeedItem[]|null,whole:boolean,page:NeedsYouItem[],scopes:SafeScope[]):{server:NeedItem[]|null;page:NeedsYouItem[]} {
 if(!server||!whole)return {server:server&&withoutCoveredReadiness(server,page),page};
 return {server:server.map(item=>{
  const action=page.find(p=>p.id===item.id)?.action??actionById(item.id,scopes);
  return action?{...item,page_action:action}:item;
 }),page:[]};
}
/** The setup items, which Overview's own setup card replaces. */
export const isSetupItem=(i:{id:string}):boolean=>i.id==='setup'||i.id.startsWith('setup:');
/** Orbit says it couldn't check everything that may need the owner. */
export const needsUnread=(s:{needs_you?:unknown;overview?:{needs_read?:boolean;not_read?:unknown[]}|null}|null):boolean=>
 !!s&&(s.needs_you===null||!!s.overview&&(s.overview.needs_read!==true||!Array.isArray(s.overview.not_read)||s.overview.not_read.length>0));

export interface NeedsYouInput {
 scopes:SafeScope[];
 /** get_onboarding_status per scope, same order; null = not read. */
 statuses:(OnboardingStatus|null)[];
 /** Per scope, same order: is setup finished there? */
 setupDone:boolean[];
 /** No Safe is set up at all. */
 noSafes:boolean;
}
/** A wallet that isn’t set up with Orbit asks for nothing while another one is: its setup isn't what the owner is waiting for.
 *  On its own it keeps the way into setup. Read from the list: a scope from the address bar carries no such mark. */
export const setAside=(scope:SafeScope,scopes:readonly SafeScope[]):boolean=>!!(scopes.find(s=>s.safe===scope.safe)??scope).notSetUp&&scopes.some(s=>!s.notSetUp&&!s.notConfirmed);
/** The Needs-you items only the page can see: each Safe's setup status. Reviews,
 * signatures and notices come from the server's list. */
export function pageNeeds({scopes,statuses,setupDone,noSafes}:NeedsYouInput):NeedsYouItem[] {
 const items:NeedsYouItem[]=[];
 if(noSafes)items.push({id:'setup',title:'Finish setting up your agent',detail:'A few steps, then your agent can start.',action:{label:'Continue setup',to:{kind:'setup'}}});
 scopes.forEach((scope,i)=>{
  if(setAside(scope,scopes))return;
  const network=chainName(scope.chain);
  if(waitingRootUpdate(statuses[i]??null,scope.safe))items.push({id:`root:${scope.safe}`,title:`Approve a permissions update on ${network}`,detail:'Your agent prepared it. Nothing changes until you approve it.',action:{label:'Review',to:{kind:'root-update',scope}}});
  else if(protectionNeeds([scope],[statuses[i]??null]).length)items.push(...protectionNeeds([scope],[statuses[i]??null]));
  // Setup can't be finished on a wallet Orbit can't confirm; the page's note says so.
  else if(statuses[i]&&!setupDone[i]&&!scope.notConfirmed){
   // A finished setup with only the backup unsaved asks for the backup, never to finish setting up.
   if(openSetupStep(statuses[i]??null,scope)==='backup')items.push({id:`backup:${scope.safe}`,title:'Save your backup',detail:'It’s the only way to recover your agent’s wallet and the funds on it.',action:{label:'Save your backup',to:{kind:'open',to:'recovery',scope}}});
   else items.push({id:`setup:${scope.safe}`,title:`Finish setting up ${network}`,action:{label:'Continue setup',to:{kind:'setup',scope}}});
  }
 });
 return items;
}

/** Protection that isn't running or can't pay, from the setup status the
 * page already reads. Only for a Safe that is otherwise set up. */
export function protectionNeeds(scopes:SafeScope[],statuses:(OnboardingStatus|null)[]):NeedsYouItem[] {
 const out:NeedsYouItem[]=[];
 scopes.forEach((scope,i)=>{
  const p=statuses[i]?.protection;if(!p||p.ready||p.chain!==scope.chain)return;
  const network=chainName(scope.chain);
  const to={kind:'open' as const,to:'protection' as const,scope};
  if(p.status==='needs_funding')out.push({id:`protection:${scope.safe}`,title:`Protection on ${network} needs network fees`,detail:'Its key can’t pay for an emergency pause right now. Your agent can top it up.',action:{label:'Open protection',to}});
  // It runs but completes no check of this wallet; the reason, in Orbit's words, names the wallet and network.
  else if(p.status==='watchdog_stuck')out.push({id:`protection:${scope.safe}`,title:`Protection on ${network} isn’t checking your wallet`,detail:p.reason,action:{label:'Open protection',to}});
  // `watchdog_unverified` is a check that hasn't reported yet, not a stopped one; no card for it.
  else if(p.status==='needs_watchdog'&&p.turned_off)out.push({id:`protection:${scope.safe}`,title:`Protection is turned off on ${network}`,detail:p.reason,action:{label:'Open protection',to}});
  else if(p.status==='needs_watchdog')out.push({id:`protection:${scope.safe}`,title:`Protection isn’t running on ${network}`,detail:'The check that watches your wallet isn’t running on this computer.',action:{label:'Open protection',to}});
 });
 return out;
}

/**
 * The server's one readiness line (`id: 'readiness'`) can name the same fact as a page item for the same wallet; seen on
 * Overview 19 Dec (0.1.18): a backup not saved, protection that needs network fees, protection that isn't running. Then
 * only the page item, with its button, is listed. The line's fact is the readiness entry whose words are its title, for
 * the wallet in `open_safe`. Server readiness keys per page item, from protection_status::entry: needs_funding and
 * needs_watchdog give `protection_off`, a stopped watchdog `protection_needs_restart`; the page lists `protection:` for
 * exactly those statuses, and for a stuck watchdog (`watchdog_stuck`, also `protection_needs_restart`). Anything else, another wallet or another fact, shows as before.
 */
export const READINESS_COVERED_BY:Record<string,string>={backup_unsaved:'backup:',protection_off:'protection:',protection_needs_restart:'protection:'};
/** The readiness entry the line shows: the one whose words are its title. */
function readinessEntry(item:{title?:string|null;technical?:unknown}):{key:string;chain:unknown}|null {
 if(!Array.isArray(item.technical))return null;
 const hit=(item.technical as {key?:unknown;words?:unknown;chain?:unknown}[]).find(e=>e&&typeof e.words==='string'&&e.words===item.title);
 return typeof hit?.key==='string'?{key:hit.key,chain:hit.chain}:null;
}
export function readinessKey(item:{title?:string|null;technical?:unknown}):string|null {return readinessEntry(item)?.key??null;}
/** Facts that hold per network. The page's `protection:<safe>` id carries no network, and one Safe address can be on
 *  several networks: the line is dropped only when the page item is for the line's own network (its scope's chain). A
 *  backup is per agent wallet, so its item covers the line on any network. */
const PER_NETWORK=new Set(['protection_off','protection_needs_restart']);
const itemChain=(p:{action?:unknown}):unknown=>(p.action as {to?:{scope?:{chain?:unknown}}}|undefined)?.to?.scope?.chain;
export function withoutCoveredReadiness<T extends {id:string;title?:string|null;open_safe?:string|null;technical?:unknown}>(server:T[],page:readonly {id:string;action?:unknown}[]):T[] {
 return server.filter(item=>{
  if(item.id!=='readiness'||!item.open_safe)return true;
  const entry=readinessEntry(item),prefix=entry?READINESS_COVERED_BY[entry.key]:undefined;
  if(!entry||!prefix)return true;
  const perNetwork=PER_NETWORK.has(entry.key);
  if(perNetwork&&typeof entry.chain!=='string')return true;
  return !page.some(p=>p.id===`${prefix}${item.open_safe}`&&(!perNetwork||itemChain(p)===entry.chain));
 });
}
