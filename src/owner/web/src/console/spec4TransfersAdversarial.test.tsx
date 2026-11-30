import {describe,expect,it} from 'vitest';
import {transfersModel} from './HyperliquidTransfers';
import type {CoreHypeStatus} from './CoreHypeTopUp';
import type {ManagedCore} from './coreRows';

/** Edges: withdrawal-count flooring below one gas unit, strict executed message gating, the stranded boundary at zero units,
 *  USDC row selection, and proof the stranded units never enter the two state lines. */
const safe='0x'+'2'.repeat(40);
const NOW=1_700_000_000_000;
const fresh=()=>({observed_at_ms:NOW-60_000,source_time_ms:null,freshness:'fresh'});
const status=(over:Partial<CoreHypeStatus>={}):CoreHypeStatus=>({route:'core_hype_top_up',safe:'hyper',safe_address:safe,chain:'hyperevm',route_available:true,status:'none',message:'No batch.',used_for:'gas',core_hype:{units:'0.034',observed_at_ms:NOW},safe_url:'https://app.safe.global/x',import_hint:'Import.',...over});
const scope=(over:Partial<ManagedCore>={},usdcRow:{token:number;total_units:string}|null={token:0,total_units:'5.0'}):ManagedCore=>({safe:'hyper',safe_address:safe,chain_id:999,source:'info',issues:[],forwarder_escrow:null,
 accounts:[{account:{address:safe,kind:'master'},mode:'default',mode_issues:[],combined_nav_usd:null,aggregation_status:'separate_surfaces_unreconciled',quote_usd:null,
  spot:{source:'fresh',rows:usdcRow?[{token:usdcRow.token,coin:'USDC',total_units:usdcRow.total_units,held_units:'0',value_usd:'5.00'}]:[],complete:true,issues:[],provenance:fresh()},
  native_perps:{positions:{source:'fresh',rows:[],complete:true,issues:[],provenance:{...fresh(),source_time_ms:1}},reported_equity_usd:'1.0',withdrawable_usd:'1.0',margin_used_usd:'0',counts_toward_nav:true,equity_check:null,positions_source:'fresh'}}],...over}) as ManagedCore;
const escrowScope=(attributed_units:string):ManagedCore=>scope({forwarder_escrow:{forwarder:'0x'+'9'.repeat(40),attributed_units,harvest_count:14,forwarder_core_hype_units:'0.0312',forwarder_balance_source:'evmEscrows',observed_at_ms:5,status:'observed',note:"Not your Safe's Core balance."} as ManagedCore['forwarder_escrow']});

describe('Spec 4 adversarial: transfersModel edges',()=>{
 it('floors the withdrawal count and never hides a sub-gas balance',()=>{
  // 0.025 / 0.01 = 2.5 -> floor 2, plural.
  expect(transfersModel(status({core_hype:{units:'0.025',observed_at_ms:1}}),scope()).hype).toContain('enough for 2 withdrawals');
  // exactly one gas unit -> singular.
  expect(transfersModel(status({core_hype:{units:'0.01',observed_at_ms:1}}),scope()).hype).toContain('enough for 1 withdrawal');
  expect(transfersModel(status({core_hype:{units:'0.01',observed_at_ms:1}}),scope()).hype).not.toContain('enough for 1 withdrawals');
  // below one gas unit -> honest "0 withdrawals", not "could not be read".
  const low=transfersModel(status({core_hype:{units:'0.009',observed_at_ms:1}}),scope()).hype;
  expect(low).toContain('enough for 0 withdrawals');
  expect(low).not.toContain('could not be read');
 });
 it('only reads Core HYPE as unavailable when the units are actually absent',()=>{
  expect(transfersModel(status({core_hype:null}),scope()).hype).toBe('Core HYPE could not be read');
  expect(transfersModel(null,scope()).hype).toBe('Core HYPE could not be read');
 });
 it('shows the pending line only for the two sanctioned statuses',()=>{
  // executed but not a top-up message -> no pending line (no stale leak).
  expect(transfersModel(status({status:'executed',message:'Core HYPE unchanged.'}),scope()).pending).toBeNull();
  expect(transfersModel(status({status:'executed',message:'Batch superseded.'}),scope()).pending).toBeNull();
  // a top-up message that does not start at the beginning is not matched.
  expect(transfersModel(status({status:'executed',message:'Note: Core HYPE topped up: 0.001 -> 0.05.'}),scope()).pending).toBeNull();
  // none/superseded never pend.
  for(const s of ['none','superseded','awaiting'] as const){
   if(s==='awaiting')continue;
   expect(transfersModel(status({status:s as CoreHypeStatus['status']}),scope()).pending).toBeNull();
  }
 });
 it('selects the USDC reserve line by token 0 and treats empty or non-zero-token rows as no USDC',()=>{
  expect(transfersModel(status(),scope()).usdc).toBe('Spot USDC reserve: 1 USDC kept for transfer fees');
  // An unread Core balance is not a zero one: the line must not say "No spot USDC on Core" under "Core HYPE could not be read".
  expect(transfersModel(status(),null,true).usdc).toBe('Spot USDC could not be read');
  expect(transfersModel(status(),null).usdc).toBe('No spot USDC on Core');
  expect(transfersModel(status(),scope({},null)).usdc).toBe('No spot USDC on Core');            // no rows
  expect(transfersModel(status(),scope({},{token:0,total_units:'0'})).usdc).toBe('No spot USDC on Core'); // zero balance
  expect(transfersModel(status(),scope({},{token:7,total_units:'5.0'})).usdc).toBe('No spot USDC on Core'); // wrong token id
 });
 it('emits the stranded row only above zero units and never folds it into the two state lines',()=>{
  expect(transfersModel(status(),escrowScope('0.007')).stranded).not.toBeNull();
  expect(transfersModel(status(),escrowScope('0')).stranded).toBeNull();
  expect(transfersModel(status(),escrowScope('0.0')).stranded).toBeNull();
  const m=transfersModel(status(),escrowScope('0.007'));
  expect(m.stranded!.snapshot).toContain('excluded from every subtotal');
  // the stranded units are display-only: they appear in neither state line.
  expect(m.hype).not.toContain('0.007');
  expect(m.usdc).not.toContain('0.007');
 });
});
