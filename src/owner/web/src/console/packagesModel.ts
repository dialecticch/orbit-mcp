// Packages page: pure shaping of the catalog (`list_packages`), one package's signed manifest (`get_package`), the plans read
// (`get_plans`) and the portfolio snapshot. No reads, no writes.
//
// Rules:
// - `access_min_tier: null` means the manifest didn't say: no plan tag, never "Free".
// - A package above the current plan says "Needs <plan>"; an unknown plan never does.
// - Token rows come from the signed manifest's `tokens[]` only; nothing is guessed.
// - Value in a position joins the portfolio on (Safe, position id).
import type {BillingRead} from '../api';
import type {PackageToken,Plans,TierId} from '../contracts/v015';
import {packageTokens} from '../contracts/v015Client';
import type {SafeScope} from './ownerNavigation';
import type {PackageRow} from './PackagesPanel';
import {OWNER_PACKAGE_NAMES} from './packageGroups';
import {packageActionLabel} from './PackageDetails';

const record=(v:unknown):Record<string,unknown>=>v!==null&&typeof v==='object'&&!Array.isArray(v)?v as Record<string,unknown>:{};
const text=(v:unknown):string|null=>typeof v==='string'&&v.trim()?v.trim():null;

export const TIER_RANK:Record<TierId,number>={free:0,basic:1,pro:2};
export const TIER_NAME:Record<TierId,string>={free:'Free',basic:'Basic',pro:'Pro'};
export const tierOf=(v:unknown):TierId|null=>v==='free'||v==='basic'||v==='pro'?v:null;

/** The owner's name for a package. */
export const packageName=(p:Pick<PackageRow,'package_id'|'name'>)=>OWNER_PACKAGE_NAMES[p.package_id]??p.name;

export interface PackageView {
 row:PackageRow;
 name:string;
 description:string|null;
 /** The plan the manifest asks for; null when it didn't say (no tag shown). */
 tier:TierId|null;
 /** Networks the package runs on (chain ids). */
 chains:number[];
 /** The owner's Safes that have it. */
 installedOn:SafeScope[];
 /** The owner's Safes on a network the package runs on, that don't have it yet. */
 canAdd:SafeScope[];
 update:boolean;
}

/** A package's description is the owner-facing summary signed in the
 * catalog. The manifest's own `description` is technical ("USDC.approve(receiver, price)") and is never shown;
 * without a signed summary the page shows the name only. */
export function ownerSummary(row:PackageRow):string|null {
 const s=(row as PackageRow&{owner_summary?:unknown}).owner_summary;
 return typeof s==='string'&&s.trim()?s.trim():null;
}

/** One catalog row for the Safes shown (one chosen Safe, or all of them). */
export function packageView(row:PackageRow,scopes:readonly SafeScope[]):PackageView {
 const chains=row.chains??[];
 const installedOn=scopes.filter(s=>row.installed_on.includes(s.safe));
 const canAdd=scopes.filter(s=>chains.includes(s.chainId)&&!row.installed_on.includes(s.safe));
 return {row,name:packageName(row),description:ownerSummary(row),tier:tierOf(row.access_min_tier),chains,installedOn,canAdd,update:row.update_available&&installedOn.length>0};
}

/** The rank of the plan this Safe is on now, or null when it can't be told.
 * `get_plans` first; without it, today's billing read. An ended plan is Free. */
export function currentPlanRank(plans:Plans|null,billing:BillingRead|null):number|null {
 const c=plans?.current;
 if(c){
  if(['ended','free'].includes(c.state))return 0;
  if(['not_this_safe','not_read'].includes(c.state))return null;
  const t=tierOf(c.tier);return t?TIER_RANK[t]:null;
 }
 if(!billing)return null;
 if(['ended','free'].includes(billing.state))return 0;
 const t=tierOf(billing.plan.trim().toLowerCase());
 return t&&['current','due','activating','unconfirmed','granted','active'].includes(billing.state)?TIER_RANK[t]:null;
}

/** "Needs Pro" when the package asks for more than the current plan; null otherwise (and when unknown). */
export function needsPlan(view:Pick<PackageView,'tier'>,rank:number|null):TierId|null {
 return view.tier&&rank!==null&&TIER_RANK[view.tier]>rank?view.tier:null;
}

/** What a Browse card's button says. */
export type BrowseAction={kind:'needs';tier:TierId}|{kind:'add';label:string;targets:SafeScope[]}|{kind:'installed'}|{kind:'waiting'}|{kind:'none'};
export function browseAction(view:PackageView,rank:number|null,networkName:(chainId:number)=>string,
 /** Safes whose change for this package was just staged and still waits for the owner's approval. */ waiting:readonly SafeScope[]=[]):BrowseAction {
 if(!view.canAdd.length){
  if(!view.installedOn.length)return {kind:'none'};
  // "Installed" on Orbit's side is not approved on the wallet; never say Installed before the owner approves.
  return view.installedOn.some(s=>waiting.some(w=>w.safe===s.safe))?{kind:'waiting'}:{kind:'installed'};
 }
 const needs=needsPlan(view,rank);
 if(needs)return {kind:'needs',tier:needs};
 return {kind:'add',targets:view.canAdd,label:view.installedOn.length?`Add to ${view.canAdd.map(s=>networkName(s.chainId)).join(', ')}`:'Add'};
}

// ------------------------------------------------------------ details ----

export interface PositionLine {
 chainId:number;
 positionId:string;
 name:string;
 venue:string|null;
 /** The position's instruction key: `hyperliquid-signer` is Orbit's signer on a Hyperliquid account. */
 instructionKey?:string|null;
 /** Plain action names, or null when the package didn't declare them. */
 actions:string[]|null;
}
/** Every position in a package's signed manifest, per network. */
export function packagePositions(detail:unknown):PositionLine[] {
 const d=record(detail),chains=record(record(d.manifest).chains),declared=record(d.declared_actions);
 const out:PositionLine[]=[];
 for(const [chain,raw] of Object.entries(chains)){
  const chainId=Number(chain);if(!Number.isSafeInteger(chainId))continue;
  const positions=Array.isArray(record(raw).positions)?record(raw).positions as unknown[]:[];
  const decl=record(declared[chain]),rows=Array.isArray(decl.positions)?(decl.positions as unknown[]).map(record):[];
  positions.forEach((pos,i)=>{
   const p=record(pos),vars=record(p.vars),id=text(p.positionId)??text(p.position_id)??`position-${i}`;
   const found=decl.status==='complete'?rows.find(r=>r.position_id===id):undefined;
   const actions=found&&Array.isArray(found.actions)?[...new Set((found.actions as unknown[]).map(a=>text(record(a).label)??text(record(a).name)).filter((a):a is string=>!!a).map(packageActionLabel))]:null;
   out.push({chainId,positionId:id,name:text(vars.label)??text(p.label)??id,venue:text(p.protocol)??text(vars.protocol)??null,actions,instructionKey:text(p.instructionKey)??text(p.instruction_key)??null});
  });
 }
 return out;
}

/** How many positions a package has, all networks or one. Null while unknown. */
export function positionCount(detail:unknown,chainIds?:readonly number[]):number|null {
 const d=record(detail);
 if(!Object.keys(d).length)return null;
 return packagePositions(detail).filter(p=>!chainIds||chainIds.includes(p.chainId)).length;
}

/** The installed version on each Safe, from `get_package`. */
export function installedVersions(detail:unknown):{safe:string;version:string|null;update_available:boolean}[] {
 const rows=record(detail).installed_on;
 return Array.isArray(rows)?rows.map(record).flatMap(r=>text(r.safe)?[{safe:text(r.safe)!,version:text(r.version),update_available:r.update_available===true}]:[]):[];
}

/** Settings a package sets on each network beside its positions (price feeds, swap routes). */
export function packageExtras(detail:unknown):{chainId:number;label:string;count:number}[] {
 const chains=record(record(record(detail).manifest).chains),out:{chainId:number;label:string;count:number}[]=[];
 const LABELS:Record<string,string>={feed_route:'Price feeds',swapper:'Swap routes'};
 for(const [chain,raw] of Object.entries(chains)){
  const chainId=Number(chain),reqs=record(raw).runtime_requirements;
  if(!Number.isSafeInteger(chainId)||!Array.isArray(reqs))continue;
  const counts=new Map<string,number>();
  for(const r of reqs){const label=LABELS[text(record(r).type)??'']??'Other settings';counts.set(label,(counts.get(label)??0)+1);}
  for(const [label,count] of counts)out.push({chainId,label,count});
 }
 return out;
}

/** A network's own coin is listed with the zero or 0xeee… address. */
export const isNativeToken=(address:string)=>/^0x(0{40}|e{40})$/i.test(address);

export interface TokenLine {chainId:number;address:string;symbol:string|null;native:boolean;packages:string[]}
/** The Tokens tab: one row per token and network, with the packages that enable it.
 * Unavailable when no package's answer carries `tokens[]` yet. */
export function tokenLines(items:{name:string;detail:unknown;chains:readonly number[]}[]):{available:boolean;rows:TokenLine[]} {
 const rows:TokenLine[]=[];let available=false;
 for(const {name,detail,chains} of items){
  const tokens=packageTokens(record(detail));
  if(!tokens.available)continue;
  available=true;
  for(const t of tokens.data as PackageToken[]){
   if(!chains.includes(t.chain_id)||typeof t.address!=='string')continue;
   const address=t.address.toLowerCase();
   let row=rows.find(r=>r.chainId===t.chain_id&&r.address===address);
   if(!row)rows.push(row={chainId:t.chain_id,address,symbol:text(t.symbol),native:isNativeToken(address),packages:[]});
   if(!row.symbol&&text(t.symbol))row.symbol=text(t.symbol);
   if(!row.packages.includes(name))row.packages.push(name);
  }
 }
 rows.sort((a,b)=>(a.symbol??'~').localeCompare(b.symbol??'~')||a.chainId-b.chainId);
 return {available,rows};
}
/** One package's tokens on one network, or null when it doesn't list them yet. */
export function tokensOn(detail:unknown,chainId:number):TokenLine[]|null {
 const t=tokenLines([{name:'',detail,chains:[chainId]}]);
 return t.available?t.rows:null;
}

// ---------------------------------------------------------- portfolio ----

interface SnapshotPosition {position_id?:unknown;value?:unknown;package_ids?:unknown}
/** The value in one position now, from the portfolio snapshot, joined on
 * (Safe, position id). Null when the snapshot doesn't have that Safe or row. */
export function positionValue(portfolio:unknown,safe:string,positionId:string):number|null {
 const safes=Array.isArray(record(portfolio).safes)?record(portfolio).safes as unknown[]:[];
 const snap=safes.map(record).find(s=>s.safe===safe||s.machine===safe);
 if(!snap||!Array.isArray(snap.positions))return null;
 const rows=(snap.positions as SnapshotPosition[]).filter(p=>p.position_id===positionId);
 if(!rows.length)return 0;
 let sum=0;
 for(const r of rows){const v=Number(r.value);if(!Number.isFinite(v))return null;sum+=v;}
 return sum;
}

/** Installed positions that still hold any value (no minimum, any non-zero counts). */
export function positionsWithValue(detail:unknown,installedOn:readonly SafeScope[],portfolio:unknown):{name:string;chainId:number;value:number}[] {
 return packagePositions(detail).flatMap(p=>installedOn.filter(s=>s.chainId===p.chainId).flatMap(s=>{
  const v=positionValue(portfolio,s.safe,p.positionId);
  return v!==null&&v!==0?[{name:p.name,chainId:p.chainId,value:v}]:[];
 }));
}

/** "$4,025.55". */
export const usd=(n:number)=>n.toLocaleString('en-US',{style:'currency',currency:'USD',minimumFractionDigits:2,maximumFractionDigits:2});
/** A curator id as a name: "dialectic" -> "Dialectic". */
export const publisherName=(id:string)=>id.replace(/[-_]/g,' ').replace(/^./,c=>c.toUpperCase());

/** A token without a symbol is named by its full address, never "?" and never shortened. */
export function tokenAddressName(address:string):string {
 return address;
}
