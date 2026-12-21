import {decimal,humanQuantity,money,type PortfolioRow,type Allocation} from './portfolioModel';

export interface Provenance {observed_at_ms:number;source_time_ms:number|null;freshness:string}
export interface SpotValue {amount_quote:string;quote_coin:string;quote_token:number;quote_token_id:string;base_token_id:string;market_index:number|null;mark_quote_per_unit:string;observed_at_ms:number;source:string;status:string}
export interface EvmLink {core_token:number;core_token_id:string;chain_id:number;asset_kind:string;contract:string|null;system_address:string;core_decimals:number;evm_decimals:number;block:number;block_hash:string;code_hash:string|null;status:string}
export interface QuoteUsd {quote_token:number;quote_token_id:string;quote_contract:string;module:string;usd_per_quote_unit:string;block:number;block_hash:string;observed_at_ms:number;source:string}
/** `source`: fresh (read now), cached (the last complete read, served because this read failed) or unavailable. */
export interface Surface<T> {rows:T[];complete:boolean;issues:string[];provenance:Provenance|null;source?:string}
export interface CoreSpotRow {evm_link?:EvmLink|null;value_usd?:string|null;usd_value_issue?:string|null;token:number;coin:string;total_units:string;held_units:string;valuation?:SpotValue|null;valuation_issue?:string|null;counts_toward_nav?:boolean;overlap_reason?:string|null}
/** Leverage is the exchange's margin schedule, a different thing from the mandate's perp cap. */
export interface CorePerpPosition {coin:string;signed_size:string;notional_usd:string|null;entry_price_usd?:string|null;unrealized_pnl_usd?:string|null;liquidation_price_usd?:string|null;mark_price_usd?:string|null;leverage?:{type:string;value:number}|null;margin_used_usd?:string|null;funding_paid_usd?:string|null;return_on_equity_pct?:string|null;max_leverage?:number|null;perp_index?:number|null}
export interface CorePerpAccount {positions:Surface<CorePerpPosition>;reported_equity_usd:string|null;withdrawable_usd?:string|null;margin_used_usd?:string|null;counts_toward_nav?:boolean;overlap_reason?:string|null;equity_check?:{status:string;precompile_usd?:string|null;block?:number|null}|null;gross_notional_usd?:string|null;account_leverage?:string|null;funding_paid_usd?:string|null;positions_source?:string;positions_observed_at_ms?:number|null;rate_limited_until_ms?:number|null}
/** One HIP-3 venue the installed packages declare: Hyperliquid's own name for it (empty when its venue list could not be read), its dex index, and the same fields as `native_perps`. Each venue keeps its own margin. */
export interface CoreVenueAccount extends CorePerpAccount {venue:string;dex:number}
/** One open Hyperliquid order as Orbit sends it: `words` is Orbit's own sentence for it (shown as it is, never rewritten
 *  here); `order` its facts when the row could be read, with any attached take-profit or stop-loss in `children`. */
export interface CoreOpenOrder {words:string;order?:{coin:string;market?:{kind:string;dex?:string|null;name?:string}|null;side?:string;size?:string;children?:CoreOpenOrder[]}|null;issue?:string|null}
export interface CoreAccount {account:{address:string;kind:string};mode:string;mode_issues:string[];spot:Surface<CoreSpotRow>;native_perps:CorePerpAccount;/** Open orders on this account (absent from older Orbits). */open_orders?:Surface<CoreOpenOrder>;/** Absent when no venue is declared. */venues?:CoreVenueAccount[];spot_subtotal_usd?:string|null;quote_usd?:QuoteUsd|null;combined_nav_usd:string|null;aggregation_status:string}
export interface ForwarderEscrow {forwarder:string;attributed_units:string;harvest_count:number;forwarder_core_hype_units:string|null;forwarder_balance_source?:string|null;observed_at_ms:number|null;status:string;note:string}
export interface ManagedCore {
 safe:string;safe_address:string;chain_id:number;source:string;issues:string[];
 forwarder_escrow?:ForwarderEscrow|null;
 transfer_observations?:{account:string;observed_at_ms:number|null;start_time_ms:number;end_time_ms:number;coverage:string;issues:string[];rows:{core_hash:string;source_time_ms:number;asset_label:string;amount_units:string|null;source_account:string;destination_account:string;evm_settlement:string}[]}[];
 accounts:CoreAccount[];
}

/** One Core account's presence in the position list: its rows, what they add to value, and what is missing. */
export interface CoreAccountModel {id:string;label:string;rows:PortfolioRow[];counted:bigint;countedAssets:bigint;countedDebt:bigint;spot:bigint;/** Counted perp equity (the Perps sleeve); never notional. */perps:bigint;/** Kept at zero for Core: equity is the Perps sleeve, not DeFi. */defi:bigint;holdings:Allocation[];warnings:string[];reason:string|null;observedAge:string|null;stale:boolean;/** Some surface was served from the last complete read. */cached:boolean;/** When it was read, for the headline caption ("3m ago"). */cachedAge:string|null;/** Same rule as the chat total (counted_core_usd): a stale surface, an unpriced counted row, or missing equity with perps open. */partial:boolean}

/** One plain sentence per backend issue code; identifiers never reach the page. */
/** An order's lines: Orbit's own words, then each attached order's words. */
const orderLines=(o:CoreOpenOrder):string[]=>[o.words,...(o.order?.children??[]).flatMap(orderLines)];
/** A native perp order's coin (a HIP-3 venue's orders and spot orders have none here). */
const nativePerpCoin=(o:CoreOpenOrder)=>o.order&&o.order.market?.kind==='perp'&&!o.order.market.dex?o.order.coin:null;
/** "Cross 3×" / "Isolated 10×", the way the Hyperliquid settings page writes it. */
export const leverageWords=(l:CorePerpPosition['leverage'])=>l&&Number.isFinite(l.value)&&l.value>0?`${l.type?l.type[0].toUpperCase()+l.type.slice(1):''} ${l.value}×`.trim():null;

export function issueSentence(code:string):string {
 switch(code){
  case 'source_unavailable':return 'Hyperliquid could not be reached.';
  case 'spot_from_last_good_read':return 'Hyperliquid is busy; showing the last known spot balances.';
  case 'perps_from_last_good_read':return 'Hyperliquid is busy; showing the last known positions.';
  case 'account_mode_from_last_good_read':return 'Hyperliquid is busy; showing the last known account mode.';
  case 'spot_not_fresh':return 'Spot balances are from an earlier read.';
  case 'perps_not_fresh':return 'Perp figures are from an earlier read.';
  case 'account_mode_not_fresh':return 'The account mode is from an earlier read.';
  case 'account_mode_unknown':return 'The account mode could not be read.';
  case 'spot_balances_unavailable':return 'Spot balances could not be read.';
  case 'perp_positions_unavailable':return 'Positions could not be read; equity is current.';
  case 'perp_equity_unavailable':return 'Perp equity could not be read.';
  case 'perp_source_time_unavailable':return 'Hyperliquid did not say when the perp figures were taken.';
  case 'account_mismatch':return 'Hyperliquid answered for a different account.';
  case 'core_evm_rpc_unavailable':return 'Orbit couldn’t reach HyperEVM, so Core values are not priced.';
  case 'subaccounts_unavailable':return 'Subaccounts could not be listed.';
  case 'subaccount_relationship_invalid':return 'A listed subaccount does not belong to this wallet and was ignored.';
  case 'subaccount_limit_reached':return 'Only the first eight subaccounts are shown.';
  case 'invalid_safe_identity':return 'The wallet address could not be used as a Core account.';
  case 'venues_unreadable':return 'Orbit couldn’t check which Hyperliquid venues your packages use, so money on those venues may be missing from the total.';
  default:return 'Some Core data could not be read.';
 }
}

export const CORE_VENUE='Hyperliquid';
/** Addresses in full. */
export const short=(s:string)=>s;
const usdValue=(value:string|null|undefined)=>{if(!value||value.length>156||!/^-?\d+(\.\d+)?$/.test(value))return null;const negative=value.startsWith('-');const [whole,fraction='']=(negative?value.slice(1):value).split('.');const parsed=decimal(`${whole}.${fraction.slice(0,18)||'0'}`);return parsed===null?null:negative?-parsed:parsed;};
export const ago=(ms:number|null|undefined,now=Date.now())=>{if(!ms||!Number.isFinite(ms))return null;const s=Math.max(0,Math.floor((now-ms)/1000));return s<3600?`${Math.floor(s/60)}m ago`:s<172800?`${Math.floor(s/3600)}h ago`:`${Math.floor(s/86400)}d ago`;};
/** A quote-unit mark times the module oracle's USD rate, display only ("≈"); null without a verified USD basis or a mark. */
export function spotEstimateUsd(row:CoreSpotRow,account:CoreAccount):bigint|null {
 if(account.quote_usd?.source!=='configured_module_oracle_reference_usd'||!row.valuation)return null;
 const amount=decimal(row.valuation.amount_quote),rate=decimal(account.quote_usd.usd_per_quote_unit);
 if(amount===null||rate===null||amount<0n||rate<=0n)return null;
 return amount*rate/10n**18n;
}
/** The chat answer's wording for when a read was taken ("moments ago", "5 minutes ago"). */
export function agoText(ms:number|null|undefined,now=Date.now()):string{
 if(!ms||!Number.isFinite(ms)||ms<=0||ms>now)return 'an earlier read';
 const s=Math.floor((now-ms)/1000);
 return s<60?'moments ago':s<120?'1 minute ago':s<3600?`${Math.floor(s/60)} minutes ago`:s<7200?'1 hour ago':`${Math.floor(s/3600)} hours ago`;
}
/** A venue in plain words, as the chat answer names it. */
export const venueWords=(v:CoreVenueAccount)=>v.venue?`the ${v.venue} venue`:`venue ${v.dex}`;
const signedQuantity=(size:string,coin:string)=>{const shown=humanQuantity(size.replace(/^-/,''));return shown===null?null:`${size.startsWith('-')?'-':''}${shown} ${coin}`;};

/** Core holdings as portfolio rows. Backend flags decide what counts; nothing is re-derived here. */
export function coreAccountModels(scope:ManagedCore,now=Date.now()):CoreAccountModel[] {
 return scope.accounts.map(account=>{
  const prefix=`core:${scope.chain_id}:${scope.safe_address.toLowerCase()}:${account.account.address.toLowerCase()}`;
  const label=account.account.kind==='subaccount'?`${CORE_VENUE} · ${short(account.account.address)}`:`${CORE_VENUE} · ${scope.safe}`;
  const group=`${prefix}:perp`;
  const hasUsd=account.quote_usd?.source==='configured_module_oracle_reference_usd';
  const spotStale=account.spot.provenance?.freshness!=='fresh',perpsStale=account.native_perps.positions.provenance?.freshness!=='fresh';
  const spotAge=ago(account.spot.provenance?.observed_at_ms,now),perpsAge=ago(account.native_perps.positions.provenance?.observed_at_ms,now);
  const rows:PortfolioRow[]=[],warnings:string[]=[],holdings:Allocation[]=[];
  let counted=0n,countedAssets=0n,countedDebt=0n,spot=0n,perpsEquity=0n,reason:string|null=null,partialInputs=scope.issues.length>0;
  const source=`${scope.safe} · ${CORE_VENUE}`;
  const cached=account.spot.source==='cached'||account.native_perps.positions.source==='cached'||account.native_perps.positions_source==='cached';
  for(const issue of [...scope.issues,...account.mode_issues,...account.spot.issues,...account.native_perps.positions.issues]){const sentence=`${source}: ${issueSentence(issue)}`;if(!warnings.includes(sentence))warnings.push(sentence);}
  if(scope.issues.includes('source_unavailable')||account.spot.issues.includes('spot_balances_unavailable'))reason=`${source}: Core balances are unavailable.`;
  for(const row of account.spot.rows){
   const units=decimal(row.total_units);
   if(units===null||units===0n)continue;
   const value=hasUsd?usdValue(row.value_usd):null;
   // A quote-unit mark becomes an estimate ("≈"), shown and never verified; the chat sleeves name it the same way.
   const estimate=value===null?spotEstimateUsd(row,account):null;
   const countsRow=row.counts_toward_nav!==false;
   const stale=spotStale&&value!==null;
   const detail=`Spot · ${CORE_VENUE}${stale?` · Stale · Last observed ${spotAge??'time unknown'}`:''}${estimate!==null?' · Estimate':''}${!countsRow?` · ${row.overlap_reason??'Counted in perp equity'}`:''}${!hasUsd&&row.valuation?' · Core mark in quote units, not USD':''}`;
   rows.push({id:`${prefix}:spot:${row.token}`,name:row.coin,detail,quantity:`${humanQuantity(row.total_units)??row.total_units} ${row.coin}`,value:value??estimate,category:'spot',debt:false,holdingId:`${prefix}:spot:${row.token}`,holdingLabel:`${row.coin} · ${CORE_VENUE}`,chain:'hyperevm',currency:'USD',venue:'core',kind:'value',counted:countsRow,countedNote:countsRow?undefined:(row.overlap_reason??'Counted in perp equity'),indicative:stale||estimate!==null,displayEligible:hasUsd});
   if(value!==null&&countsRow){counted+=value;countedAssets+=value>0n?value:0n;spot+=value;holdings.push({id:`${prefix}:spot:${row.token}`,name:`${row.coin} · ${CORE_VENUE}`,value,category:'spot'});}
   else if(countsRow)partialInputs=true;
  }
  const perps=account.native_perps;
  const check=perps.equity_check?.status;
  const disagree=check==='disagrees';
  const equity=disagree?null:usdValue(perps.reported_equity_usd);
  const countsEquity=perps.counts_toward_nav!==false;
  const hasPerps=perps.positions.rows.length>0||equity!==null&&equity!==0n||perps.reported_equity_usd!==null;
  // A perp surface that answered nothing still gets its row, valued null; otherwise the sleeve is absent from the chart
  // and headline, and "Hyperliquid did not answer" renders like "you hold no perps". A cached surface with no rows is
  // not this case: it was read, and it was flat.
  const perpsUnread=!hasPerps&&perps.positions.source!=='cached'
   &&(perps.positions.source==='unavailable'||perps.positions.complete===false);
  const orders=account.open_orders?.rows??[],placed=new Set<CoreOpenOrder>();
  const mine=(coin:string)=>{const own=orders.filter(o=>nativePerpCoin(o)===coin);own.forEach(o=>placed.add(o));return own.flatMap(orderLines);};
  if(hasPerps||perpsUnread){
   const bits=[CORE_VENUE,perps.withdrawable_usd!=null?`Withdrawable ${money(usdValue(perps.withdrawable_usd),'USD')}`:null,perps.margin_used_usd!=null?`Margin used ${money(usdValue(perps.margin_used_usd),'USD')}`:null].filter(Boolean);
   const detail=perpsUnread?`${CORE_VENUE} · Perp account could not be read`
    :disagree?`Equity reads disagree · ${CORE_VENUE}`:`${bits.join(' · ')}${perpsStale?` · Stale · Last observed ${perpsAge??'time unknown'}`:''}${!countsEquity?` · ${perps.overlap_reason??'Not counted'}`:''}`;
   rows.push({id:`${prefix}:equity`,name:'Perp account',detail,quantity:null,value:equity,category:'perps',debt:equity!==null&&equity<0n,holdingId:group,holdingLabel:label,chain:'hyperevm',currency:'USD',venue:'core',kind:'value',counted:countsEquity,countedNote:countsEquity?undefined:(perps.overlap_reason??'Not counted'),indicative:perpsStale&&equity!==null,displayEligible:true});
   if(equity!==null&&countsEquity){counted+=equity;if(equity>0n)countedAssets+=equity;else countedDebt+=-equity;perpsEquity+=equity;holdings.push({id:group,name:label,value:equity,category:'perps'});}
   if(equity===null&&perps.reported_equity_usd!==null&&!disagree)reason??=`${source}: perp equity is unreadable.`;
   if(equity===null&&countsEquity)partialInputs=true;
   if(disagree)warnings.push(`${source}: equity reads disagree (Info ${perps.reported_equity_usd??'unavailable'} vs precompile ${perps.equity_check?.precompile_usd??'unavailable'}).`);
   for(const position of perps.positions.rows){
    const size=decimal(position.signed_size);
    if(size===null||size===0n)continue;
    const notional=usdValue(position.notional_usd),pnl=usdValue(position.unrealized_pnl_usd);
    const side=size<0n?'Short':'Long';
    const detail=`${position.entry_price_usd?`Entry ${money(usdValue(position.entry_price_usd),'USD')} · `:''}Notional ${notional===null?'unavailable':money(notional,'USD')} · ${CORE_VENUE} · Included in perp equity${perpsStale?` · Stale · Last observed ${perpsAge??'time unknown'}`:''}`;
    rows.push({id:`${prefix}:position:${position.coin}`,name:`${position.coin}-PERP · ${side}`,detail,quantity:signedQuantity(position.signed_size,position.coin),value:pnl,category:'perps',debt:false,holdingId:group,holdingLabel:label,chain:'hyperevm',currency:'USD',venue:'core',kind:'exposure',perp:{leverage:leverageWords(position.leverage),margin:usdValue(position.margin_used_usd),liquidation:usdValue(position.liquidation_price_usd)},orders:mine(position.coin),counted:false,countedNote:'Included in perp equity',exposureUsd:notional===null?null:(notional<0n?-notional:notional),indicative:perpsStale&&pnl!==null,displayEligible:true});
   }
   // Orders with no open position of their own (another coin, a spot order, one Orbit can't read): under the account.
   const rest=orders.filter(o=>!placed.has(o)),eq=rows.find(r=>r.id===`${prefix}:equity`);
   if(eq&&rest.length)eq.orders=rest.flatMap(orderLines);
  }
  // Each declared HIP-3 venue: its own account row and positions, counted exactly as the server counts it
  // (`counts_toward_nav`), and the same plain sentence whenever it makes the total partial.
  let venueCached=false,venueCachedAt:number|null|undefined=null;
  const note=(text:string)=>{const sentence=`${source}: ${text}`;if(!warnings.includes(sentence))warnings.push(sentence);};
  for(const venue of account.venues??[]){
   const words=venueWords(venue),title=venue.venue?`${venue.venue} venue`:`Venue ${venue.dex}`;
   const vgroup=`${prefix}:venue:${venue.dex}`,vlabel=`${CORE_VENUE} ${title} · ${scope.safe}`;
   const src=venue.positions.source,vStale=venue.positions.provenance?.freshness!=='fresh';
   const observed=venue.positions_observed_at_ms??venue.positions.provenance?.observed_at_ms;
   const unread=src!=='fresh'&&src!=='cached';
   const vEquity=usdValue(venue.reported_equity_usd);
   const counts=venue.counts_toward_nav!==false;
   const holds=venue.positions.rows.length>0||(venue.reported_equity_usd!=null&&vEquity!==0n);
   if(src==='cached'){venueCached=true;venueCachedAt??=observed;partialInputs=true;note(`Hyperliquid was busy; figures for ${words} are from ${agoText(observed,now)}.`);}
   else if(src==='fresh'&&vStale){partialInputs=true;note(`Figures for ${words} are from an earlier read.`);}
   else if(unread){partialInputs=true;note(`Orbit couldn’t read ${words} on Hyperliquid just now, so the total leaves out its money and positions.`);}
   if(!counts&&holds){partialInputs=true;note(`Your Hyperliquid account mode may already count ${words} in your main account, so the total leaves it out rather than count it twice.`);}
   if(counts&&vEquity===null&&(venue.reported_equity_usd!=null||venue.positions.rows.length>0)){partialInputs=true;note(`Money on ${words} is unavailable while positions are open.`);}
   if(!holds&&!unread)continue;
   const age=ago(observed,now),shownStale=vStale&&!unread;
   const bits=[`${CORE_VENUE} ${title}`,venue.withdrawable_usd!=null?`Withdrawable ${money(usdValue(venue.withdrawable_usd),'USD')}`:null,venue.margin_used_usd!=null?`Margin used ${money(usdValue(venue.margin_used_usd),'USD')}`:null].filter(Boolean);
   const detail=unread?`${CORE_VENUE} ${title} · Could not be read just now`:`${bits.join(' · ')}${shownStale?` · Stale · Last observed ${age??'time unknown'}`:''}${!counts?` · ${venue.overlap_reason??'Not counted'}`:''}`;
   rows.push({id:`${vgroup}:account`,name:`${title} account`,detail,quantity:null,value:unread?null:vEquity,category:'perps',debt:vEquity!==null&&vEquity<0n,holdingId:vgroup,holdingLabel:vlabel,chain:'hyperevm',currency:'USD',venue:'core',kind:'value',counted:counts,countedNote:counts?undefined:(venue.overlap_reason??'Not counted'),indicative:shownStale&&vEquity!==null,displayEligible:true});
   if(!unread&&vEquity!==null&&counts){counted+=vEquity;if(vEquity>0n)countedAssets+=vEquity;else countedDebt+=-vEquity;perpsEquity+=vEquity;holdings.push({id:vgroup,name:vlabel,value:vEquity,category:'perps'});}
   for(const position of venue.positions.rows){
    const size=decimal(position.signed_size);
    if(size===null||size===0n)continue;
    const notional=usdValue(position.notional_usd),pnl=usdValue(position.unrealized_pnl_usd);
    const side=size<0n?'Short':'Long';
    const pdetail=`${position.entry_price_usd?`Entry ${money(usdValue(position.entry_price_usd),'USD')} · `:''}Notional ${notional===null?'unavailable':money(notional,'USD')} · ${CORE_VENUE} ${title} · Included in the venue’s account${shownStale?` · Stale · Last observed ${age??'time unknown'}`:''}`;
    rows.push({id:`${vgroup}:position:${position.coin}`,name:`${position.coin}-PERP · ${side}`,detail:pdetail,quantity:signedQuantity(position.signed_size,position.coin),value:pnl,category:'perps',debt:false,holdingId:vgroup,holdingLabel:vlabel,chain:'hyperevm',currency:'USD',venue:'core',kind:'exposure',counted:false,countedNote:'Included in the venue’s account',exposureUsd:notional===null?null:(notional<0n?-notional:notional),indicative:shownStale&&pnl!==null,displayEligible:true});
   }
  }
  const stale=(account.spot.rows.length>0&&spotStale)||(hasPerps&&perpsStale);
  const surfacesStale=(account.spot.provenance?.freshness!=='fresh')||(perps.positions.provenance?.freshness!=='fresh');
  const cachedAt=perps.positions.source==='cached'||perps.positions_source==='cached'?(perps.positions_observed_at_ms??perps.positions.provenance?.observed_at_ms):account.spot.source==='cached'?account.spot.provenance?.observed_at_ms:venueCachedAt;
  const anyCached=cached||venueCached;
  return {id:prefix,label,rows,counted,countedAssets,countedDebt,spot,perps:perpsEquity,defi:0n,holdings,warnings,reason,observedAge:ago(account.spot.provenance?.observed_at_ms??perps.positions.provenance?.observed_at_ms,now),stale,cached:anyCached,cachedAge:anyCached?ago(cachedAt,now):null,partial:stale||surfacesStale||partialInputs||anyCached};
 });
}
