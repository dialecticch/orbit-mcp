import {chainName} from './ChainIcon';
import {coreAccountModels,type ManagedCore,type CoreAccountModel} from './coreRows';
export interface PricingIssue {code:string;reason:string}
export interface IndicativeValue {amount:string;age_seconds:number;source:string;price:{observed_unix:number;identity:{chain:string;token:string}}}
export interface PortfolioPosition {
  indicative_value?:IndicativeValue|null; pricing_issue?:PricingIssue|null;
  position_id: string; label: string; description: string; value: string;
  unit?: string | null; valuation_source?: string; is_debt: boolean;
  group_id: string; protocol?: string | null; exposure_raw?: string | null;
  quantity?: string | null; quantity_unit?: string | null;
  holding_evidence?: {state: 'nonzero' | 'zero' | 'unknown'; source: string; block: number};
  holding_id?: string | null; holding_label?: string | null; display_label?: string | null;
  /** A request-then-collect exit; the server words it (`status_for_the_user`). */
  collect?: {state:'none'|'pending'|'ready'|'unknown'; status_for_the_user?: string|null; next?: string|null} | null;
}
export interface PortfolioSnapshot {
  display_name?: string|null;
  safe_address?: string; chain_id?: number; aliases?: string[]; accounting_basis?: 'oracle_reference_usd' | null;
  safe?: string; machine?: string; chain: string; as_of: string; block: number; data_age_seconds: number;
  /** `evm_amount` is the EVM-only figure; `amount` may include Hyperliquid. */
  nav: {amount: string; evm_amount?: string; currency: string; decimals?: number | null};
  idle_balances: {pricing_issue?:PricingIssue|null;indicative_value?:IndicativeValue|null;token: string; amount: string; registered_in?: string; address?: string; value?: string | null; quantity_unit?: string | null}[];
  positions: PortfolioPosition[];
  bridges_in_flight?: {op_id: string; dest_chain: string; dest_chain_id?: number; state: string; value_raw?: string | null; /** Whether `value_raw` is a real value; a 0 without it means no price. */valuation_complete?: boolean | null; bridge?: string; token?: string; amount_raw?: string; sent_unix?: number}[];
  warnings: string[];
  /** How this wallet's read went; `stale` = the fields are the last good value. */
  read?: {status:'fresh'|'stale'|'unread';observed_at:number|null;reason?:string|null} | null;
}
export interface PortfolioRow {
  indicative?: boolean;displayEligible?:boolean;pricingIssue?:PricingIssue|null;
  /** 'exposure' rows are shown by notional and never valued into NAV. */
  kind?: 'value' | 'exposure';
  /** false = shown, not added (overlap or exposure); the backend decides. */
  counted?: boolean; countedNote?: string;
  venue?: 'evm' | 'core';
  exposureUsd?: bigint | null;
  transit?: {opId:string;destinationChainId?:number;/** The token on its way, as Orbit names it. */token?:string;/** Orbit's value is a real one, also when it is 0. */valued?:boolean};
  /** The protocol a position is at, as Orbit names it ("morpho"). */
  protocol?: string | null;
  transitCreditEligible?:boolean;
  chain?: string;
  currency?: string;
  id: string; name: string; detail: string; quantity: string | null; value: bigint | null;
  category: 'spot' | 'defi' | 'transit' | 'perps'; debt: boolean; holdingId: string | null; holdingLabel: string | null;
}
export interface Allocation {id: string; name: string; value: bigint; category: PortfolioRow['category']; /** Small note after the name, for example "incl. Hyperliquid Core". */ caption?: string}
export const SLEEVE_NAMES: Record<PortfolioRow['category'], string> = {spot: 'Spot', defi: 'DeFi', perps: 'Perps', transit: 'In transit'};
const SCALE = 18;
const UNIT = 10n ** BigInt(SCALE);
export function decimal(value: unknown): bigint | null {
  if (typeof value !== 'string' || value.length > 120 || !/^-?\d+(\.\d+)?$/.test(value)) return null;
  const negative = value.startsWith('-');
  const [whole, fraction = ''] = (negative ? value.slice(1) : value).split('.');
  if (fraction.slice(SCALE).replace(/0/g, '') || whole.length > 78) return null;
  const parsed = BigInt(whole) * UNIT + BigInt(fraction.slice(0, SCALE).padEnd(SCALE, '0'));
  return negative ? -parsed : parsed;
}
function rawValue(value: unknown, decimals: unknown): bigint | null {
  if (typeof value !== 'string' || !/^-?\d{1,78}$/.test(value) || typeof decimals !== 'number' || !Number.isInteger(decimals) || decimals < 0 || decimals > SCALE) return null;
  return BigInt(value) * 10n ** BigInt(SCALE - decimals);
}
export function moneyParts(value: bigint, currency: string) {
  const abs = value < 0n ? -value : value;
  const cents = (abs * 100n + UNIT / 2n) / UNIT;
  return {sign: value < 0n ? '-' : '', prefix: currency === 'USD' ? '$' : '', whole: (cents / 100n).toString().replace(/\B(?=(\d{3})+(?!\d))/g, ','), cents: '.' + (cents % 100n).toString().padStart(2, '0'), suffix: currency === 'USD' ? '' : ` ${currency}`};
}
export function money(value: bigint | null, currency: string): string {
  if (value === null) return 'Unavailable';
  const p = moneyParts(value, currency);
  return p.sign + p.prefix + p.whole + p.cents + p.suffix;
}
export function percent(value: bigint, total: bigint): string {
  return total > 0n ? `${Number((value * 1000n + total / 2n) / total) / 10}%` : 'Unavailable';
}
/** Display only: exact source amounts remain untouched. */
export function humanQuantity(value: unknown): string | null {
  const parsed=decimal(value);
  if(parsed===null)return null;
  const abs=parsed<0n?-parsed:parsed,sign=parsed<0n?'-':'';
  const precision=10n**12n;
  if(abs>0n&&abs<precision)return `${sign}<0.000001`;
  const rounded=(abs+precision/2n)/precision;
  const whole=(rounded/1_000_000n).toString().replace(/\B(?=(\d{3})+(?!\d))/g,',');
  const fraction=(rounded%1_000_000n).toString().padStart(6,'0').replace(/0+$/,'');
  return `${sign}${whole}${fraction?'.'+fraction:''}`;
}
const quantity = (value: unknown, unit: unknown) => {
  const shown=humanQuantity(value);
  return shown!==null&&typeof unit==='string'&&unit.trim()?`${shown} ${unit}`:null;
};
export function portfolioModel(doc: PortfolioSnapshot) {
  // The EVM rows reconcile against the EVM figure; Core is added by
  // the caller from core_accounts, never twice.
  const nav = decimal(doc.nav.evm_amount ?? doc.nav.amount);
  const currency = doc.nav.currency === 'USD (oracle reference)' ? 'USD' : doc.nav.currency || 'accounting units';
  const issues: string[] = [];
  const ids = new Set<string>();
  const rows: PortfolioRow[] = doc.positions.filter(p => !provenEmpty(p)).map((p, index) => {
    const id = `position:${p.position_id}`;
    if (ids.has(id)) issues.push('Some position identifiers are duplicated.');
    ids.add(id);
    let value: bigint | null = null;
    if (!p.unit && p.valuation_source !== 'unpriced') {
      if (p.exposure_raw != null) value = rawValue(p.exposure_raw, doc.nav.decimals);
      else if (p.valuation_source === 'accounting_instruction' || p.valuation_source === 'receipt_token_balance') {
        const magnitude = decimal(p.value);
        if (magnitude !== null && magnitude >= 0n) value = p.is_debt ? -magnitude : magnitude;
      }
    }
    if (value !== null && value !== 0n && (value < 0n) !== p.is_debt) {
      issues.push('A reported debt sign is inconsistent.'); value = null;
    }
    const fallback=p.indicative_value;
    const indicative=value===null&&fallback?.source==='last_good_module_oracle_display_only'&&fallback.price.identity.chain===doc.chain&&Number.isFinite(fallback.age_seconds)&&fallback.age_seconds>=0;
    if(indicative){const amount=decimal(fallback!.amount);if(amount!==null&&amount>=0n)value=p.is_debt?-amount:amount;}
    return {indicative,pricingIssue:p.pricing_issue,id: `${id}:${index}`, name: p.display_label || p.label || p.position_id, detail: p.collect?.status_for_the_user || (indicative?`${p.is_debt?'Debt · ':''}${p.pricing_issue?.code==='stale_oracle'?'Stale price':'Current price unavailable'} · Last known ${Math.floor(fallback!.age_seconds/60)}m ago`:value===null&&p.pricing_issue?(p.pricing_issue.code==='stale_oracle'?'Stale price':'Current price unavailable'):p.is_debt ? 'Debt' : 'Position'), quantity: quantity(p.quantity, p.quantity_unit), value, category: 'defi', debt: p.is_debt, holdingId: p.holding_id || null, holdingLabel: p.holding_label || null, protocol: p.protocol || null};
  });
  for (const [index, b] of doc.idle_balances.entries()) {
    const id = `spot:${b.address || index}`;
    if (ids.has(id)) issues.push('Some token balances are duplicated.');
    ids.add(id);
    const fallback=b.indicative_value;
    const usable=fallback?.source==='last_good_module_oracle_display_only'&&fallback.price.identity.chain===doc.chain&&fallback.price.identity.token.toLowerCase()===b.address?.toLowerCase()&&Number.isFinite(fallback.age_seconds)&&fallback.age_seconds>=0;
    const measured=decimal(b.value),indicative=measured===null&&usable;
    const value = measured??(indicative?decimal(fallback!.amount):null);
    rows.push({id: `${id}:${index}`, name: b.token, indicative, pricingIssue:b.pricing_issue, detail: indicative?`${b.pricing_issue?.code==='stale_oracle'?'Stale price':'Current price unavailable'} · Last known ${Math.floor(fallback!.age_seconds/60)}m ago`:value===null&&b.pricing_issue?(b.pricing_issue.code==='stale_oracle'?'Stale price':'Current price unavailable'):'Spot', quantity: quantity(b.amount, b.quantity_unit), value: value !== null && value >= 0n ? value : null, category: 'spot', debt: false, holdingId: null, holdingLabel: null});
  }
  for (const bridge of doc.bridges_in_flight ?? []) {
    // Two transfers to one chain must stay tellable apart and matchable to Activity.
    const ref = bridge.op_id.length > 14 ? `${bridge.op_id.slice(0, 8)}…${bridge.op_id.slice(-4)}` : bridge.op_id;
    const sent = typeof bridge.sent_unix === 'number' && Number.isFinite(bridge.sent_unix) && bridge.sent_unix > 0 ? ` · Sent ${new Date(bridge.sent_unix * 1000).toLocaleDateString()}` : '';
    rows.push({id: `bridge:${bridge.op_id}`, name: `Bridge to ${chainName(bridge.dest_chain)}`, detail: `In transit · Excluded from subtotal · ${String(bridge.state || 'sent').replace(/_/g, ' ')}${sent} · Ref ${ref}`, transit:{opId:bridge.op_id,destinationChainId:bridge.dest_chain_id,token:bridge.token,valued:bridge.valuation_complete===true}, quantity: null, value: rawValue(bridge.value_raw, doc.nav.decimals), category: 'transit', debt: false, holdingId: null, holdingLabel: null});
  }
  const nonzeroRows = rows.filter(r => r.category !== 'spot' || r.value !== 0n || r.quantity === null || decimal(r.quantity.split(' ')[0]) !== 0n).sort(compareRows);
  const unpriced = rows.some(r => r.value === null);
  const assets = unpriced ? null : rows.reduce((sum, r) => sum + (r.value! > 0n ? r.value! : 0n), 0n);
  const debt = unpriced ? null : rows.reduce((sum, r) => sum + (r.value! < 0n ? -r.value! : 0n), 0n);
  const net = assets === null || debt === null ? null : assets - debt;
  const groups = new Map<string, {rows: PortfolioRow[]; label: string}>();
  for (const row of rows) {
    // Only explicit economic membership can combine collateral and debt.
    const key = row.holdingId ? `holding:${row.holdingId}` : row.id;
    const group = groups.get(key) ?? {rows: [], label: row.holdingLabel || row.name};
    if (row.holdingId && row.holdingLabel && group.label !== row.holdingLabel) issues.push('A holding has inconsistent reported labels.');
    group.rows.push(row); groups.set(key, group);
  }
  const holdings: Allocation[] = [];
  for (const [id, group] of groups) {
    const valued = group.rows.every(r => r.value !== null);
    const value = valued ? group.rows.reduce((sum, r) => sum + r.value!, 0n) : null;
    if (value !== null) holdings.push({id, name: group.label, value, category: group.rows[0].category});
    if (group.rows.length > 1 && group.rows.some(r => r.debt)) {
      const estimated=group.rows.some(row=>row.indicative);
      for (const row of group.rows) {
        const role=row.debt?'Debt':'Collateral';
        if(row.indicative||(row.pricingIssue&&row.value===null)) {
          row.detail=`${role} · ${row.detail.replace(/^Debt · /,'')}`;
        } else {
          row.detail=row.debt?`Debt · ${estimated?'Estimated net holding':'Net holding'} ${money(value,currency)}`:role;
        }
      }
    }
  }
  const types: Allocation[] = [
    {id: 'spot', name: 'Spot', category: 'spot', value: rows.filter(r => r.category === 'spot').reduce((s, r) => s + (r.value ?? 0n), 0n)},
    {id: 'defi', name: 'DeFi', category: 'defi', value: rows.filter(r => r.category === 'defi').reduce((s, r) => s + (r.value ?? 0n), 0n)},
    {id: 'transit', name: 'In transit', category: 'transit', value: rows.filter(r => r.category === 'transit').reduce((s, r) => s + (r.value ?? 0n), 0n)},
  ];
  const commonReason = rows.some(r=>r.indicative)?'Some values use last-good prices for display only.' : nav === null ? 'Portfolio value is unavailable.'
    : unpriced ? 'Some positions do not have an accounting value yet.'
    : (doc.bridges_in_flight?.length ?? 0) > 0 ? 'Transfers in progress prevent a complete allocation view.'
    : issues[0] ?? (net !== nav ? 'Position values do not reconcile with the reported portfolio value.'
    : nav <= 0n ? (nav === 0n ? 'No positive portfolio value to allocate.' : 'Net portfolio value is negative.') : null);
  const positionReason = commonReason ?? (rows.some(r => r.debt && r.holdingId === null && r.value !== 0n)
    ? 'Some debts are not linked to a reported holding.' : holdings.some(h => h.value < 0n) ? 'A holding has negative net value. See all positions below.' : null);
  const typeReason = commonReason ?? (types.some(t => t.value < 0n) ? 'DeFi has negative net value. See all positions below.' : null);
  return {currency, nav, assets, debt, rows: nonzeroRows.map(r=>({...r,displayEligible:issues.length===0})), holdings: holdings.filter(h => h.value > 0n).sort((a,b) => a.value > b.value ? -1 : a.value < b.value ? 1 : a.id.localeCompare(b.id)), types: types.filter(t => t.value > 0n), positionReason, typeReason, warnings: [...new Set([...(doc.warnings ?? []), ...issues]) ]};
}
/**
 * The sleeves of "Position Type": all of them, always; a zero one is drawn as zero with the reason it is zero.
 * `notes` applies only to a sleeve that came out at zero. `negative` names sleeves whose value is below zero (both models
 * filter to `value > 0n`, so they arrive indistinguishable from absent ones). `include` is which sleeves are drawn even at
 * zero; a Safe with no Hyperliquid leaves Perps out.
 */
export function positionTypes(
  drawn: Allocation[],
  notes: Partial<Record<PortfolioRow['category'], string>> = {},
  include: PortfolioRow['category'][] = ['defi', 'spot', 'perps'],
  negative: PortfolioRow['category'][] = [],
): Allocation[] {
  const order: PortfolioRow['category'][] = ['defi', 'spot', 'perps', 'transit'];
  return order
    .filter(category => include.includes(category) || drawn.some(t => t.id === category || t.category === category))
    .map(category => drawn.find(t => t.id === category || t.category === category)
      ?? {id: category, name: SLEEVE_NAMES[category], value: 0n, category})
    // In transit is a state, not a sleeve someone holds: it earns a slice only
    // when there is something in it.
    .filter(t => t.category !== 'transit' || t.value > 0n)
    .map(t =>
      t.value === 0n && negative.includes(t.category)
        ? {...t, caption: 'net value is below zero'}
        : t.value === 0n && notes[t.category]
          ? {...t, caption: notes[t.category]}
          : t);
}

/** Is Hyperliquid Core's value inside the figure on screen? A Core account existing is not proof: when Hyperliquid is
 * rate-limited the counted rows come back unpriced. */
export function coreInHeadline(accounts: {rows: PortfolioRow[]; counted: bigint}[]): {
  present: boolean; included: boolean; note: string | null;
} {
  if (!accounts.length) return {present: false, included: false, note: null};
  const counted = accounts.flatMap(a => a.rows).filter(r => r.counted !== false);
  const unreadable = counted.filter(r => r.value === null);
  if (!unreadable.length) return {present: true, included: true, note: null};
  const some = accounts.some(a => a.counted !== 0n);
  return {
    present: true,
    included: false,
    note: some
      ? 'Part of your Hyperliquid Core value could not be read, so it is not in this figure.'
      : 'Your Hyperliquid Core value could not be read, so it is not in this figure.',
  };
}

export function annularSector(start: number, fraction: number): string {
  if (!Number.isFinite(start) || !Number.isFinite(fraction) || fraction <= 0 || fraction > 1) return '';
  const end = start + fraction * Math.PI * 2, mid = (start + end) / 2;
  const point = (r: number, a: number) => `${80 + r * Math.cos(a)},${80 + r * Math.sin(a)}`;
  return `M ${point(74,start)} A 74,74 0 0 1 ${point(74,mid)} A 74,74 0 0 1 ${point(74,end)} L ${point(49,end)} A 49,49 0 0 0 ${point(49,mid)} A 49,49 0 0 0 ${point(49,start)} Z`;
}

// Price, catalog membership and local execution history cannot prove a holding empty.
const numericNonzero = (v: unknown) => typeof v === 'string' && /^-?\d+(\.\d+)?$/.test(v) && /[1-9]/.test(v);
export function provenEmpty(p: PortfolioPosition): boolean {
  if (p.holding_evidence?.state !== 'zero') return false;
  return !numericNonzero(p.quantity) && !numericNonzero(p.exposure_raw)
    && !numericNonzero(p.value);
}
function compareRows(a: PortfolioRow,b: PortfolioRow): number {
  if(a.value === null && b.value !== null) return 1;
  if(b.value === null && a.value !== null) return -1;
  if(a.value !== b.value) return a.value! > b.value! ? -1 : 1;
  return a.name.localeCompare(b.name) || a.id.localeCompare(b.id);
}
export interface ChainAllocation {
  status: 'available' | 'unavailable'; reason: string | null;
  scope: 'all_configured_safes'; currency: 'USD';
  /** `core_usd` on the HyperEVM row says the backend already folded the counted Core value in. */
  chains: {chain: string;chain_id: number;value: string;core_usd?: string | null}[];
}
/** Orbit's sleeves: the numbers chat relays, so the page shows the same ones. */
export interface Sleeves {defi_usd: string; spot_usd: string; perps_equity_usd: string; bridges_usd: string; total_usd: string | null; partial: boolean; cached?: boolean; unverified: string[]; rule?: string}
export function chainAllocationModel(allocation?: ChainAllocation | null) {
  const unavailable = (reason: string) => ({data: [] as Allocation[],total: null as bigint | null,reason});
  if(!allocation || allocation.status !== 'available') return unavailable(allocation?.reason || 'A complete chain allocation is unavailable.');
  if(allocation.scope !== 'all_configured_safes' || allocation.currency !== 'USD' || !Array.isArray(allocation.chains)) return unavailable('Chain allocation has an unsupported scope or currency.');
  const ids=new Set<number>(), data: Allocation[]=[];
  for(const row of allocation.chains) {
    const value=decimal(row.value);
    if(!Number.isSafeInteger(row.chain_id) || row.chain_id<=0 || ids.has(row.chain_id) || !row.chain?.trim() || value===null || value<0n) return unavailable('Chain allocation is incomplete or inconsistent.');
    ids.add(row.chain_id);
    const core=typeof row.core_usd==='string'?decimal(row.core_usd):null;
    if(value>0n) data.push({id:String(row.chain_id),name:chainName(row.chain),value,category:'spot',...(core!==null&&core>0n?{caption:'incl. Hyperliquid Core'}:{})});
  }
  data.sort((a,b)=>a.value>b.value?-1:a.value<b.value?1:a.id.localeCompare(b.id));
  const total=data.reduce((sum,row)=>sum+row.value,0n);
  return total>0n ? {data,total,reason:null} : unavailable('No positive portfolio value to allocate.');
}

/** A small wallet that pays network fees. `role` says whose it is; without it the page can't place it. */
export interface GasWallet {chain:string;address?:string;native:{symbol:string;amount:string};value?:string|null;role?:'agent'|'protection'}
/** What Orbit doesn't know about a transfer from or to this wallet; missing when there is nothing to say. */
export type TransferCheck='checking'|'not_found'|'unknown';
/** A connected wallet the total leaves out. `safe` is its name, `chain` the network's name. */
export interface LeftOutWallet {safe:string;display_name?:string|null;address?:string;chain?:string;reason?:string;/** `nothing_found` is no promise that it's empty. */holds?:'something'|'nothing_found'|'unknown'}
export interface GlobalPortfolioSnapshot {
 /** Set by this page: narrowed to the wallet chosen in the switcher. */
 chosen?:true;
 core_accounts?:ManagedCore[];
 /** Not part of the total; absent on an Orbit without it. */
 gas_wallets?:GasWallet[];
 safes: ((PortfolioSnapshot | {safe:string;error:string})&{transfer_check?:TransferCheck})[];
 global: {left_out?:LeftOutWallet[];chain_allocation?:ChainAllocation;nav?:{amount?:string;conservative?:string;evm_amount?:string;partial?:boolean;in_flight_double_count_risk?:{amount:string;ops:{op_id:string;from_safe:string;to_safe:string}[]}};sleeves?:Sleeves;summary?:string[];warnings?:string[]};
}
// A virtual credit is usable only when the complete scope proves its destination
// is outside the reported holdings and operation-level risk evidence agrees.
function externalTransitCredit(doc:GlobalPortfolioSnapshot,safe:PortfolioSnapshot,row:PortfolioRow):boolean {
 const transit=row.transit, risk=doc.global.nav?.in_flight_double_count_risk;
 const sourceName=safe.safe??safe.machine;
 if(safe.safe&&safe.machine&&safe.safe!==safe.machine)return false;
 if(!transit || !Number.isSafeInteger(transit.destinationChainId) || transit.destinationChainId!<=0 || !sourceName || !risk || !Array.isArray(risk.ops))return false;
 if(!risk.ops.every(op=>typeof op.op_id==='string'&&typeof op.from_safe==='string'&&typeof op.to_safe==='string'))return false;
 if(risk.ops.some(op=>op.op_id===transit.opId&&op.from_safe===sourceName))return false;
 if((safe.bridges_in_flight??[]).filter(b=>b.op_id===transit.opId).length!==1)return false;
 // A wallet the total leaves out may be where it arrives, just like one that couldn't be read.
 return !leftOutWallets(doc).length&&doc.safes.every(entry=>!('error' in entry)&&Number.isSafeInteger(entry.chain_id)&&entry.chain_id!>0&&!!entry.safe_address&&entry.chain_id!==transit.destinationChainId);
}
/** The wallets the total leaves out; none on an Orbit that doesn't say. */
export const leftOutWallets=(doc:GlobalPortfolioSnapshot):LeftOutWallet[]=>Array.isArray(doc.global.left_out)?doc.global.left_out.filter(w=>typeof w?.safe==='string'):[];
/** Only wallets: Orbit also lists the empty place a first setup fills later, with no address and no value. A wallet whose
 *  value is missing counts as not read. */
export function realWallets(doc:GlobalPortfolioSnapshot):GlobalPortfolioSnapshot {
 if(doc.safes.every(s=>'error' in s||!!s.nav))return doc;
 return {...doc,safes:doc.safes.flatMap(s=>'error' in s||s.nav?[s]:s.safe_address?[{safe:s.safe??s.machine??'',error:'no value',...(s.transfer_check?{transfer_check:s.transfer_check}:{})}]:[])};
}
export function globalPortfolioModel(given: GlobalPortfolioSnapshot, now=Date.now()) {
 const doc=realWallets(given);
 const coreAccounts:CoreAccountModel[]=(doc.core_accounts??[]).flatMap(scope=>coreAccountModels(scope,now));
 const coreCounted=coreAccounts.reduce((s,a)=>s+a.counted,0n);
 const chain=withCoreBucket(chainAllocationModel(doc.global.chain_allocation),coreCounted,doc.global.chain_allocation), rows:PortfolioRow[]=[], holdings:Allocation[]=[], warnings:string[]=[...(doc.global.warnings??[]).filter(w=>!/Core balances and native-perp equity are shown separately|Core holdings are counted in the owner page/.test(w))], identities=new Set<string>();
 let assets=0n,debt=0n,nav=0n,spot=0n,defi=0n,perps=0n,transit=0n,reason:string|null=null,positionReason:string|null=null,typeReason:string|null=null;
 const snapshots:PortfolioSnapshot[]=[];
 const chainSafes=new Map<string,Set<string>>();
 for(const entry of doc.safes){if('error' in entry)continue;const chain=String(entry.chain_id??entry.chain),set=chainSafes.get(chain)??new Set<string>();set.add(entry.safe_address?.toLowerCase()??entry.safe??entry.machine??'unknown');chainSafes.set(chain,set);}
 for(const safe of doc.safes) {
  if('error' in safe) {warnings.push(`${safe.safe}: This wallet couldn’t be read just now. Refresh to try again.`);reason??='Some wallet snapshots are unavailable.';continue;}
  const identity=safe.chain_id&&safe.safe_address?`${safe.chain_id}:${safe.safe_address.toLowerCase()}`:null;
  if(identity&&identities.has(identity)){warnings.push('A duplicate wallet snapshot was omitted.');reason??='Duplicate wallet identities were returned.';continue;}
  if(identity)identities.add(identity);else reason??='Some wallet identities are unverified.';
  snapshots.push(safe);
  if(safe.accounting_basis!=='oracle_reference_usd')reason??='A common accounting currency could not be verified.';
  // Value on its way between networks can't be totalled exactly yet.
  if((safe.bridges_in_flight??[]).length)reason??='A transfer between networks is still on its way.';
  const m=portfolioModel(safe), prefix=identity??`${safe.chain}:${safe.safe??safe.machine}`;
  const source=(chainSafes.get(String(safe.chain_id??safe.chain))?.size??0)>1?`${chainName(safe.chain)} · ${safe.display_name||safe.safe||safe.machine||'Wallet unavailable'}`:chainName(safe.chain);
  rows.push(...m.rows.map(r=>({...r,transitCreditEligible:r.transit?externalTransitCredit(doc,safe,r):undefined,id:`${prefix}:${r.id}`,detail:`${r.transit&&externalTransitCredit(doc,safe,r)?'In transit':r.detail} · ${source}`,displayEligible:r.displayEligible!==false&&!!identity&&safe.accounting_basis==='oracle_reference_usd'&&m.currency==='USD',chain:safe.chain,currency:m.currency,holdingLabel:r.holdingLabel?`${r.holdingLabel} · ${source}`:null,holdingId:r.holdingId?`${prefix}:${r.holdingId}`:null})));
  holdings.push(...m.holdings.map(h=>({...h,id:`${prefix}:${h.id}`,name:`${h.name} · ${source}`})));
  warnings.push(...m.warnings.filter(w=>!w.startsWith('technical: ')).map(w=>`${source}: ${w}`));
  if(m.nav===null||m.assets===null||m.debt===null)reason??='Some holdings have unavailable accounting values.';
  nav+=m.nav??0n;assets+=m.assets??0n;debt+=m.debt??0n;
  spot+=m.types.find(t=>t.id==='spot')?.value??0n;defi+=m.types.find(t=>t.id==='defi')?.value??0n;transit+=m.types.find(t=>t.id==='transit')?.value??0n;
  if(m.nav!==0n||m.assets!==0n||m.debt!==0n){positionReason??=m.positionReason;typeReason??=m.typeReason;}
 }
 // The chain chart's own reasons (not refreshed yet, still settling, not reconciling) stay on the chart. Only a real
 // accounting gap below nulls the headline.
 const chainModel=chain.reason?chain:nav!==chain.evmTotal?{...chain,data:[] as Allocation[],total:null as bigint|null,reason:'Chain breakdown updating.'}:chain;
 if(!snapshots.length)reason??='No wallet snapshots are available.';
 // Core rows after the Safe rows; counted values enter the same total.
 for(const account of coreAccounts){
  rows.push(...account.rows);holdings.push(...account.holdings);warnings.push(...account.warnings);
  if(account.reason)reason??=account.reason;
  nav+=account.counted;assets+=account.countedAssets;debt+=account.countedDebt;spot+=account.spot;defi+=account.defi;perps+=account.perps;
 }
 const types:Allocation[]=[{id:'defi',name:'DeFi',category:'defi',value:defi},{id:'spot',name:'Spot',category:'spot',value:spot},{id:'perps',name:'Perps',category:'perps',value:perps},{id:'transit',name:'In transit',category:'transit',value:transit}];
 rows.sort(compareRows);holdings.sort((a,b)=>a.value>b.value?-1:a.value<b.value?1:a.id.localeCompare(b.id));
 // A partial Core surface nulls the headline like an unpriced Safe row does; the view shows the priced subtotal.
 const partial=coreAccounts.some(a=>a.partial);
 const cached=coreAccounts.some(a=>a.cached);
 const scopes:ManagedCore[]=doc.core_accounts??[];
 return {currency:'USD',nav:reason||partial?null:nav,assets:reason||partial?null:assets,debt:reason||partial?null:debt,rows,holdings,types:types.filter(t=>t.value>0n),sleeves:{defi,spot,perps,transit},positionReason:reason??positionReason,typeReason:reason??typeReason,warnings:[...new Set(warnings)],snapshots,reason,coreAccounts,scopes,chainModel,partial,cached,kitSleeves:doc.global.sleeves??null,now};
}

/** Counted Core value folds into the HyperEVM row (funds sit on Core; the user thinks of the chain). When the backend already folded it (`core_usd` on the row) nothing is added twice. */
export function withCoreBucket(chain:ReturnType<typeof chainAllocationModel>,coreCounted:bigint,allocation?:ChainAllocation|null){
 const backendCore=allocation?.status==='available'?allocation.chains.filter(row=>row.chain_id===999&&typeof row.core_usd==='string').map(row=>decimal(row.core_usd as string)??0n).reduce((s,v)=>s+v,0n):0n;
 if(chain.reason)return {...chain,evmTotal:chain.total};
 if(backendCore>0n)return {...chain,evmTotal:(chain.total??0n)-backendCore};
 const evmTotal=chain.total;
 if(coreCounted<=0n)return {...chain,evmTotal};
 const existing=chain.data.find(row=>row.id==='999');
 const data=existing?chain.data.map(row=>row.id==='999'?{...row,value:row.value+coreCounted,caption:'incl. Hyperliquid Core'}:row):[...chain.data,{id:'999',name:'hyperevm',value:coreCounted,category:'spot' as const,caption:'incl. Hyperliquid Core'}];
 data.sort((a,b)=>a.value>b.value?-1:a.value<b.value?1:a.id.localeCompare(b.id));
 return {data,total:(chain.total??0n)+coreCounted,reason:null,evmTotal};
}

export interface HoldingGroup {id:string;name:string;value:bigint|null;rows:PortfolioRow[];linked:boolean;core?:boolean;currency?:string}
/** A group's value is the sum of its counted rows; exposure and overlap rows are shown beneath, never added. */
export function holdingGroups(rows:PortfolioRow[]):HoldingGroup[]{
 const groups=new Map<string,PortfolioRow[]>();
 for(const row of rows){const id=row.holdingId??row.id;const members=groups.get(id)??[];members.push(row);groups.set(id,members);}
 return [...groups].map(([id,members])=>{const counted=members.filter(r=>r.counted!==false);return {id,name:members[0].holdingLabel??members[0].name,value:counted.length===0||counted.some(r=>r.value===null)?null:counted.reduce((sum,r)=>sum+r.value!,0n),rows:members,linked:members.length>1&&members.some(r=>r.debt),core:members.some(r=>r.venue==='core'&&r.category==='perps'&&r.holdingId!==null),currency:members[0].currency};}).sort((a,b)=>a.value===null&&b.value!==null?1:b.value===null&&a.value!==null?-1:a.value!==b.value?a.value!>b.value!?-1:1:a.name.localeCompare(b.name)||a.id.localeCompare(b.id));
}

/** Display threshold for priced USD holdings. Accounting, risk and operation data are never filtered. */
export const DUST_THRESHOLD_USD=UNIT/2n;
export function hiddenHoldingsCaption(currency:string):string{
 return currency==='USD'?'Holdings under $0.50 and unpriced holdings are hidden.':'Unpriced holdings are hidden.';
}
/** Pending transfers always earn display; priced rows earn it by magnitude, last-known rows included. */
export function visibleRow(row:PortfolioRow,currency:string):boolean{
 if(row.category==='transit')return true;
 if(row.kind==='exposure')return row.exposureUsd!==null&&row.exposureUsd!==undefined&&row.exposureUsd>=DUST_THRESHOLD_USD;
 if(row.value===null||row.value===0n)return false;
 const magnitude=row.value<0n?-row.value:row.value;
 if((row.currency??currency)==='USD')return magnitude>=DUST_THRESHOLD_USD;
 return !(row.category==='spot'&&row.quantity!==null&&/^0(?:\.0+)? /.test(row.quantity));
}
/** Filter presentation after accounting. A linked group shows every component once any of them is material. */
export function visibleHoldingGroups(rows:PortfolioRow[],currency:string):HoldingGroup[]{
 return holdingGroups(rows).map(group=>group.linked
  ?(group.rows.some(row=>visibleRow(row,currency))?group:{...group,rows:[]})
  :{...group,rows:group.rows.filter(row=>visibleRow(row,currency))}).filter(group=>group.rows.length>0);
}

/** A row an estimated total counts: counted, checked, in the currency, and not money still on its way. */
export function partialEligible(r:PortfolioRow,currency:string):boolean {
 return r.counted!==false&&r.displayEligible!==false&&(r.category!=='transit'||r.transitCreditEligible===true)&&(!r.currency||r.currency===currency);
}
/** Display subtotal only; unpriced rows stay absent and never become zero-valued holdings. */
export function partialPortfolio(rows:PortfolioRow[],currency:string) {
 const eligible=rows.filter(r=>partialEligible(r,currency));
 const priced=eligible.filter(r=>r.value!==null),assets=priced.reduce((s,r)=>s+(r.value!>0n?r.value!:0n),0n),debt=priced.reduce((s,r)=>s+(r.value!<0n?-r.value!:0n),0n);
 const groups=holdingGroups(rows).filter(g=>g.rows.filter(r=>r.counted!==false).every(r=>eligible.includes(r))&&g.value!==null&&g.value>0n);
 const holdings:Allocation[]=groups.map(g=>({id:g.id,name:g.name,value:g.value!,category:g.rows[0].category}));
 const types:Allocation[]=[],chains:Allocation[]=[];
 for(const g of groups){
  const category=g.rows[0].category;
  if(g.rows.every(r=>r.category===category)){
   const existing=types.find(t=>t.id===category);
   if(existing)existing.value+=g.value!;else types.push({id:category,name:SLEEVE_NAMES[category],value:g.value!,category});
  }
  const chain=g.rows[0].chain;
  if(chain&&g.rows.every(r=>r.chain===chain)){
   const existing=chains.find(t=>t.id===chain);
   const core=g.rows[0].venue==='core';
   if(existing){existing.value+=g.value!;if(core)existing.caption='incl. Hyperliquid Core';}else chains.push({id:chain,name:chainName(chain),value:g.value!,category:'spot',...(core?{caption:'incl. Hyperliquid Core'}:{})});
  }
 }
 return {net:priced.length?assets-debt:null,assets:priced.length?assets:null,debt:priced.length?debt:null,priced:priced.length,currentPriced:priced.filter(r=>!r.indicative).length,lastKnown:priced.filter(r=>r.indicative).length,total:rows.filter(r=>r.counted!==false).length,holdings,types,chains,allocationTotal:holdings.reduce((s,h)=>s+h.value,0n),typeTotal:types.reduce((s,h)=>s+h.value,0n),chainTotal:chains.reduce((s,h)=>s+h.value,0n)};
}
