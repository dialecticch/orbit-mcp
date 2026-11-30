import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {renderToStaticMarkup} from 'react-dom/server';
import {beforeEach,describe,expect,it,vi} from 'vitest';
import {consoleCall} from '../api';
import {HyperliquidTransfers,transfersModel} from './HyperliquidTransfers';
import {PerpPermissionsPanel} from './PerpPermissionsPanel';
import {PortfolioView} from './PortfolioPanel';
import {globalPortfolioModel,type GlobalPortfolioSnapshot} from './portfolioModel';
import type {CoreHypeStatus} from './CoreHypeTopUp';
import type {ManagedCore} from './coreRows';
import {approvedPortfolio} from './__fixtures__/portfolio';

vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({address:undefined,isConnected:false}),useSignTypedData:()=>({signTypedDataAsync:vi.fn(),isPending:false})}));
vi.mock('../api',async importOriginal=>({...await importOriginal<typeof import('../api')>(),consoleCall:vi.fn()}));
const call=consoleCall as unknown as ReturnType<typeof vi.fn>;
beforeEach(()=>{vi.clearAllMocks();});

const safe='0x'+'2'.repeat(40);
const NOW=1_700_000_000_000;
const fresh=()=>({observed_at_ms:NOW-60_000,source_time_ms:null,freshness:'fresh'});
const status=(over:Partial<CoreHypeStatus>={}):CoreHypeStatus=>({route:'core_hype_top_up',safe:'hyper',safe_address:safe,chain:'hyperevm',route_available:true,status:'none',message:'No Core HYPE top-up batch is prepared for this Safe.',used_for:'Core gas for withdrawals (about 0.01 HYPE each)',core_hype:{units:'0.034',observed_at_ms:NOW},safe_url:'https://app.safe.global/x',import_hint:'Import the batch file.',...over});
const scope=(escrow=true):ManagedCore=>({safe:'hyper',safe_address:safe,chain_id:999,source:'https://api.hyperliquid.xyz/info',issues:['subaccounts_unavailable'],
 forwarder_escrow:escrow?{forwarder:'0x'+'9'.repeat(40),attributed_units:'0.007',harvest_count:14,forwarder_core_hype_units:'0.0312',forwarder_balance_source:'evmEscrows',observed_at_ms:5,status:'observed',note:"Not your Safe's Core balance. Credited to Orbit's forwarder by earlier gas top-ups. No release path is known."}:null,
 accounts:[{account:{address:safe,kind:'master'},mode:'default',mode_issues:[],combined_nav_usd:null,aggregation_status:'separate_surfaces_unreconciled',quote_usd:{quote_token:0,quote_token_id:'0x06',quote_contract:'0x'+'7'.repeat(40),module:'0x'+'8'.repeat(40),usd_per_quote_unit:'1.00',block:1,block_hash:'0x'+'0'.repeat(64),observed_at_ms:1,source:'configured_module_oracle_reference_usd'},
  spot:{source:'fresh',rows:[{token:0,coin:'USDC',total_units:'5.0',held_units:'0',value_usd:'5.00'}],complete:true,issues:[],provenance:fresh()},
  native_perps:{positions:{source:'fresh',rows:[],complete:true,issues:[],provenance:{...fresh(),source_time_ms:1}},reported_equity_usd:'1.0',withdrawable_usd:'1.0',margin_used_usd:'0',counts_toward_nav:true,equity_check:{status:'agrees',precompile_usd:'1.0',block:100},positions_source:'fresh'}}]});
const flat=(r:ReactTestRenderer)=>JSON.stringify(r.toJSON());
type Json={type:string;props:Record<string,unknown>;children:(Json|string)[]|null};
/** Every node of the rendered JSON tree with the given element type. */
/** The visible text of a rendered JSON node. */
const textOf=(node:Json|string|(Json|string)[]|null):string=>!node?'':Array.isArray(node)?node.map(textOf).join(''):typeof node==='string'?node:textOf(node.children);
function findJson(node:Json|string|(Json|string)[]|null,type:string,out:Json[]=[]):Json[] {
 if(!node)return out;
 if(Array.isArray(node)){node.forEach(n=>findJson(n,type,out));return out;}
 if(typeof node==='string')return out;
 if(node.type===type)out.push(node);
 findJson(node.children,type,out);
 return out;
}
async function mount(s:CoreHypeStatus,core:ManagedCore|null=scope()){call.mockImplementation((name:string)=>name==='get_core_hype_top_up_status'?Promise.resolve(s):Promise.resolve({core_accounts:core?[core]:[]}));let r!:ReactTestRenderer;await act(async()=>{r=create(<HyperliquidTransfers safe="hyper" safeAddress={safe} chainId={999} onTopUp={()=>{}}/>);});return r;}

describe('Spec 4: the transfers card',()=>{
 it('renders the three state lines with and without a pending batch',()=>{
  const none=transfersModel(status(),scope());
  expect(none.hype).toBe('Core HYPE for withdrawals: 0.034 HYPE · enough for 3 withdrawals');
  expect(none.usdc).toBe('Spot USDC reserve: 1 USDC kept for transfer fees');
  expect(none.pending).toBeNull();
  const pending=transfersModel(status({status:'awaiting_owner_execution',message:'A Core HYPE top-up batch is awaiting owner execution (nonce 7).'}),scope());
  expect(pending.pending).toBe('A Core HYPE top-up is waiting for you.');expect(pending.pendingSafeUrl).toBe('https://app.safe.global/x');
  const executed=transfersModel(status({status:'executed',message:'Core HYPE topped up: 0.001 → 0.051 HYPE.'}),scope());
  expect(executed.pending).toBe('Core HYPE topped up: 0.001 → 0.051 HYPE.');
  const empty=transfersModel(status({core_hype:null}),{...scope(false),accounts:[{...scope().accounts[0],spot:{...scope().accounts[0].spot,rows:[]}}]});
  expect(empty.hype).toBe('Core HYPE could not be read');expect(empty.usdc).toBe('No spot USDC on Core');expect(empty.stranded).toBeNull();
  expect(transfersModel(status({core_hype:{units:'0.01',observed_at_ms:1}}),null).hype).toContain('enough for 1 withdrawal');
 });
 it('mounts with one primary, three closed disclosures, identifiers only inside Technical details, and the stranded HYPE explanation behind its disclosure',async()=>{
  const r=await mount(status());
  const html=flat(r);
  expect(html).toContain('Core HYPE for withdrawals: 0.034 HYPE · enough for 3 withdrawals');
  expect(r.root.findAll(n=>n.type==='button'&&n.props.className==='wz-primary').map(n=>n.children.join(''))).toEqual(['Top up Core HYPE']);
  const details=findJson(r.toJSON() as Json,'details');
  expect(details).toHaveLength(2);expect(details.every(d=>!d.props.open)).toBe(true);
  expect(html).toContain('How transfers work');expect(html).toContain('Stranded forwarder HYPE');expect(html).not.toContain('Technical details');
  expect(html).not.toContain('subaccounts_unavailable');
  const stranded=textOf(details[1]);
  expect(stranded).toContain("Not your Safe's Core balance.");expect(stranded).toContain("Not your wallet's balance; excluded from every total.");
  const without=await mount(status(),scope(false));
  expect(findJson(without.toJSON() as Json,'details')).toHaveLength(1);
 });
 it('opens the existing top-up screen as its own view with a way back, and is hidden off HyperEVM',async()=>{
  call.mockImplementation((name:string)=>name==='get_core_hype_top_up_status'?Promise.resolve(status()):name==='get_perp_permissions'?new Promise(()=>{}):Promise.resolve({core_accounts:[scope()]}));
  let r!:ReactTestRenderer;
  await act(async()=>{r=create(<PerpPermissionsPanel safe="hyper" safeAddress={safe} chainId={999} chainLabel="HyperEVM" onPackages={()=>{}}/>);});
  expect(flat(r)).toContain('Hyperliquid transfers');
  const primary=r.root.findAll(n=>n.type==='button'&&n.children.join('')==='Top up Core HYPE')[0];
  await act(async()=>{primary.props.onClick();});
  const view=flat(r);
  expect(view).toContain('hl-top-up-view');expect(view).toContain('Review wallet batch');expect(view).toContain('Back to Perp markets');expect(view).not.toContain('Markets your agent may trade.');
  await act(async()=>{r.root.findAll(n=>n.type==='button'&&n.children.join('')==='Back to Perp markets')[0].props.onClick();});
  expect(flat(r)).toContain('Hyperliquid transfers');
  const off=renderToStaticMarkup(<PerpPermissionsPanel safe="base" safeAddress={safe} chainId={8453} onPackages={()=>{}}/>);
  expect(off).not.toContain('Hyperliquid transfers');
 });
 it('the Portfolio page carries no Core extras and the stranded HYPE is one uncounted Spot row',()=>{
  const d:GlobalPortfolioSnapshot={safes:[{...structuredClone(approvedPortfolio),safe:'alpha',chain_id:8453,safe_address:'0x'+'1'.repeat(40),accounting_basis:'oracle_reference_usd'}],global:{chain_allocation:{status:'available',scope:'all_configured_safes',currency:'USD',reason:null,chains:[{chain:'base',chain_id:8453,value:'77.24'}]},nav:{amount:'83.24'},warnings:[]},core_accounts:[scope()]};
  const g=globalPortfolioModel(d,NOW);
  const html=renderToStaticMarkup(<PortfolioView snapshot={d.safes[0] as typeof approvedPortfolio} aggregate={g} chainAllocation={d.global.chain_allocation}/>);
  expect(html).not.toContain('Source and coverage');expect(html).not.toContain('Top up Core HYPE');expect(html).not.toContain('Hyperliquid Core · hyper');
  expect(html).toContain('HYPE (stranded) · 0.007 HYPE');expect(html).toContain('gas forwarder, not your wallet · Not counted');
  expect(g.sleeves.spot).toBe(g.coreAccounts[0].spot+58_110_000_000_000_000_000n);
  expect(g.rows.some(r=>/stranded/.test(r.name))).toBe(false);
 });
});
