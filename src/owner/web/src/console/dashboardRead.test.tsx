import {PortfolioView} from './PortfolioPanel';
import {describe,it,expect} from 'vitest';
import {renderToStaticMarkup} from 'react-dom/server';
import {provenEmpty,globalPortfolioModel,holdingGroups,chainAllocationModel,decimal,type PortfolioPosition,type GlobalPortfolioSnapshot} from './portfolioModel';
import {approvedPortfolio} from './__fixtures__/portfolio';
import type {ExecutionRow,OperationRow} from '../api';
import {ActivityEntry,TransactionHash,transactionUrl,type ActivityMetadata} from './ActivityEntry';
import {activityTabs,historyItems,mergeHistoryRows,statusPill} from './activityModel';
import {ActivityHistory} from './LedgerPanel';
const empty:PortfolioPosition={position_id:'x',label:'Empty',description:'',value:'0',is_debt:false,group_id:'0',holding_evidence:{state:'zero',source:'balance',block:1}};
const globalDoc=():GlobalPortfolioSnapshot=>({safes:[{...structuredClone(approvedPortfolio),safe:'alpha',chain_id:8453,safe_address:'0x'+'1'.repeat(40),accounting_basis:'oracle_reference_usd'}],global:{chain_allocation:{status:'available',scope:'all_configured_safes',currency:'USD',reason:null,chains:[{chain:'Base',chain_id:8453,value:'77.24'}]}}});
describe('current holding evidence and all-Safe scope',()=>{
 it('only hides explicit zero evidence, never price-only zero or unknown history',()=>{expect(provenEmpty(empty)).toBe(true);expect(provenEmpty({...empty,holding_evidence:undefined})).toBe(false);expect(provenEmpty({...empty,holding_evidence:{state:'unknown',source:'failed read',block:1}})).toBe(false);});
 it.each([{quantity:'0.0000000000000000000001'},{exposure_raw:'1'},{value:'0.0001'},{quantity:'12',valuation_source:'unpriced'},{is_debt:true,exposure_raw:'-1'}])('keeps conflicting or nonzero raw evidence %s',change=>expect(provenEmpty({...empty,...change})).toBe(false));
 it('aggregates across chains, keeps identities distinct and nets linked components once',()=>{const d=globalDoc();const second={...structuredClone(d.safes[0]),safe:'beta',chain:'mainnet',chain_id:1} as Exclude<typeof d.safes[number],{error:string}>;d.safes.push(second);d.global.chain_allocation!.chains.push({chain:'Ethereum',chain_id:1,value:'77.24'});const m=globalPortfolioModel(d);expect(m.nav).toBe(decimal('154.48'));expect(m.debt).toBe(decimal('42'));expect(new Set(m.rows.map(r=>r.id)).size).toBe(12);expect(holdingGroups(m.rows).filter(g=>g.linked)).toHaveLength(2);expect(m.rows.every(r=>!r.detail.includes('alpha')&&!r.detail.includes('beta'))).toBe(true);});
 it('shows aliases only where more than one Safe shares a chain',()=>{const d=globalDoc();d.safes.push({...d.safes[0],safe:'beta',safe_address:'0x'+'2'.repeat(40)} as typeof approvedPortfolio);d.global.chain_allocation!.chains[0].value='154.48';const m=globalPortfolioModel(d);expect(m.rows.some(r=>r.detail.includes('alpha'))).toBe(true);expect(m.rows.some(r=>r.detail.includes('beta'))).toBe(true);});
 it('retains known rows while disabling totals for duplicate, failed or mixed-currency snapshots',()=>{for(const mode of ['duplicate','error','currency']){const d=globalDoc();if(mode==='duplicate')d.safes.push(structuredClone(d.safes[0]));if(mode==='error')d.safes.push({safe:'unreadable',error:'Read failed'});if(mode==='currency')delete (d.safes[0] as any).accounting_basis;const m=globalPortfolioModel(d);expect(m.nav).toBeNull();expect(m.rows).toHaveLength(6);expect(m.positionReason).not.toBeNull();}});
 it('does not suppress bridge claims or invent complete totals during transfer',()=>{const d=globalDoc();(d.safes[0] as any).bridges_in_flight=[{op_id:'pending',dest_chain:'mainnet',state:'pending',value_raw:'100'}];d.global.chain_allocation!.status='unavailable';d.global.chain_allocation!.reason='Transfer pending';const m=globalPortfolioModel(d);expect(m.nav).toBeNull();expect(m.rows.some(r=>r.category==='transit')).toBe(true);});
 it('uses unknown net for an unpriced group and preserves signed components',()=>{const m=globalPortfolioModel(globalDoc());m.rows.find(r=>r.debt)!.value=null;const group=holdingGroups(m.rows).find(g=>g.linked)!;expect(group.value).toBeNull();expect(group.rows).toHaveLength(2);});
 it('rejects duplicate chains, negative values and malformed chart scope',()=>{const d=globalDoc().global.chain_allocation!;expect(chainAllocationModel({...d,chains:[...d.chains,...d.chains]}).reason).not.toBeNull();expect(chainAllocationModel({...d,chains:[{...d.chains[0],value:'-1'}]}).reason).not.toBeNull();});
});
describe('Activity provenance and pagination',()=>{
 const hash='0x'+'a'.repeat(64),metadata:ActivityMetadata={kind:'deposit',label:'Deposit',chain:'base',source:'execution',transaction_url:`https://basescan.org/tx/${hash}`};
 it('only links validated recorded chain URLs, never unknown or unsafe destinations',()=>{expect(transactionUrl(hash,metadata)).toBe(metadata.transaction_url);for(const url of ['javascript:alert(1)','https://user:pass@basescan.org/tx/'+hash,'https://basescan.org/tx/0xwrong'])expect(transactionUrl(hash,{...metadata,transaction_url:url})).toBeNull();expect(transactionUrl(hash,{...metadata,chain:null})).toBeNull();expect(renderToStaticMarkup(<TransactionHash hash={hash}/>)).not.toContain('href=');});
 it('keeps exactly five views and uses semantic metadata for HARVEST',()=>{expect(activityTabs).toHaveLength(5);const o={id:'gas',machine:'alpha',kind:'harvest',updated_unix:2,activity:{...metadata,category:'operations',label:'Gas top-up'}} as unknown as OperationRow;const items=historyItems([], [o], []);expect(items[0].category).toBe('operations');expect(items[0].label).toBe('Gas top-up');expect(renderToStaticMarkup(<ActivityHistory items={items} category="actions"/>)).not.toContain('Gas top-up</h3>');expect(renderToStaticMarkup(<ActivityHistory items={items} category="operations"/>)).toContain('Gas top-up</h3>');});
 it('deduplicates stable keys across pages and between linked execution/operation evidence',()=>{const x={idempotency_key:'one',safe:'alpha',ts_unix:1} as ExecutionRow,o={id:'one',machine:'alpha',updated_unix:1} as OperationRow;expect(historyItems([x,x],[o],[])).toHaveLength(1);expect(mergeHistoryRows([{id:'1',value:'old'}],[{id:'1',value:'new'},{id:'2',value:'next'}],r=>r.id)).toEqual([{id:'1',value:'new'},{id:'2',value:'next'}]);});
 it('unknown actions stay unknown and malformed timestamps do not crash rendering',()=>{expect(historyItems([{idempotency_key:'x',safe:'alpha',ts_unix:0} as ExecutionRow],[],[])[0].label).toBe('Action unavailable');expect(()=>renderToStaticMarkup(<ActivityEntry label="Unknown" context="alpha" time={1e100}><p>Evidence</p></ActivityEntry>)).not.toThrow();});
});

it('preserves rendered Unicode punctuation and accented labels',()=>{const label='Épargne · USDC';const html=renderToStaticMarkup(<ActivityEntry label={label} context='Safe · Ethereum' time={1}><p>Coût : 1 €</p></ActivityEntry>);expect(html).toContain(label);expect(html).toContain('Coût : 1 €');expect(html).not.toContain('Â·');expect(html).not.toContain('Ã‰');});

it('R28-11: counts priced Core spot and perp equity into the net portfolio value, positions as exposure',()=>{
 const d=globalDoc();d.global.nav={amount:'UNVERIFIABLE'};d.global.warnings=['Core balances and native-perp equity are shown separately; combined valuation is unreconciled and excluded from the priced EVM subtotal.'];
 const fresh={observed_at_ms:Date.now(),source_time_ms:null,freshness:'fresh'};
 d.core_accounts=[{safe:'hyper',safe_address:'0x'+'2'.repeat(40),chain_id:999,source:'https://api.hyperliquid.xyz/info',issues:[],accounts:[{
  account:{address:'0x'+'2'.repeat(40),kind:'master'},mode:'default',mode_issues:[],combined_nav_usd:null,aggregation_status:'separate_surfaces_unreconciled',
  quote_usd:{quote_token:0,quote_token_id:'0x06',quote_contract:'0x'+'7'.repeat(40),module:'0x'+'8'.repeat(40),usd_per_quote_unit:'1.00',block:1,block_hash:'0x'+'0'.repeat(64),observed_at_ms:1,source:'configured_module_oracle_reference_usd'},
  spot:{rows:[{token:0,coin:'USDC',total_units:'5',held_units:'0',value_usd:'5.00'}],complete:true,issues:[],provenance:fresh},
  native_perps:{positions:{rows:[{coin:'ETH',signed_size:'-1.5',notional_usd:'4500',entry_price_usd:'3000',unrealized_pnl_usd:'-55'}],complete:true,issues:[],provenance:{...fresh,source_time_ms:1}},reported_equity_usd:'1.00'}
 }]}];
 const m=globalPortfolioModel(d);expect(m.nav).toBe(decimal('83.24'));expect(m.reason).toBeNull();expect(m.warnings.some(w=>/shown separately/.test(w))).toBe(false);
 expect(m.chainModel.data.find(c=>c.id==='999')?.value).toBe(decimal('6'));expect(m.chainModel.data.find(c=>c.id==='999')?.caption).toBe('incl. Hyperliquid Core');
 const html=renderToStaticMarkup(<PortfolioView snapshot={d.safes[0] as typeof approvedPortfolio} aggregate={m} chainAllocation={d.global.chain_allocation}/>);
 expect(html).toContain('Net portfolio value');expect(html).toContain('Complete USD snapshots');expect(html).toContain('Hyperliquid Core included');
 // The perp account is a row in the one table, not a panel line.
 expect(html).toContain('Perp equity');expect(html).toContain('ETH-PERP · Short');expect(html).toContain('PnL −$55.00');expect(html).toContain('DeFi $19.13 · Spot $63.11 · Perps $1.00');
 expect(html).not.toContain('EVM subtotal');expect(html).not.toContain('Core shown separately');expect(html).not.toContain('4,500.00</td>');
});

describe('X6: activity tabs and status pills',()=>{
 it('names the five views in plain words and maps row statuses to a fixed pill set',()=>{
  expect(activityTabs.map(([,label])=>label)).toEqual(['Agent actions','Transfers and setup','Payments','Wallet changes','Mandate changes']);
  expect(statusPill('success')).toBe('Confirmed');expect(statusPill('reverted')).toBe('Failed');expect(statusPill('send_unconfirmed')).toBe('Sent');expect(statusPill('pending')).toBe('Pending');
  expect(statusPill('some_status_added_later')).toBeNull();expect(statusPill(undefined)).toBeNull();
  const o={id:'gas',machine:'alpha',kind:'harvest',updated_unix:2,status:'success'} as unknown as OperationRow;
  const html=renderToStaticMarkup(<ActivityHistory items={historyItems([],[o],[])} category="actions"/>);
  expect(html).toContain('class="pill pill-confirmed">Confirmed</span>');expect(html).not.toContain('>success<');
 });
});
