// Assumes Q2 = yes (the owner has not answered): with two HyperEVM wallets, Settings → Hyperliquid lists each,
// each part acts on its own wallet, and a route for the second wallet opens the second wallet's signer row.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
vi.mock('./HyperliquidSigner',()=>({HyperliquidSigner:(p:{safe:string;safeAddress:string})=><p>{`signer for ${p.safe} at ${p.safeAddress}`}</p>}));
vi.mock('./HyperliquidAccountSettings',()=>({HyperliquidAccountSettings:(p:{safe:string})=><p>{`leverage for ${p.safe}`}</p>}));
vi.mock('./HyperliquidTransfers',()=>({HyperliquidTransfers:(p:{safe:string})=><p>{`fees for ${p.safe}`}</p>}));
import {SettingsPage} from './SettingsPage';
import {consoleCall,getStopForGood,getOrbitVersion,getPortalPairings,getRpcSettings,getSafeServiceSettings,getSafeSettings,getWatchdogSettings} from '../api';
vi.mock('../api',async orig=>({...await orig<typeof import('../api')>(),consoleCall:vi.fn(),getSafeSettings:vi.fn(),getRpcSettings:vi.fn(),getSafeServiceSettings:vi.fn(),getOrbitVersion:vi.fn(),getWatchdogSettings:vi.fn(),getStopForGood:vi.fn(),getPortalPairings:vi.fn(),endPortalPairing:vi.fn()}));
// Settings in the approved layout: topics, one line per row, opened in place; each row says its state while closed.
const A='0x'+'1'.repeat(40),B='0x'+'2'.repeat(40),K=['0x'+'a'.repeat(40),'0x'+'b'.repeat(40),'0x'+'c'.repeat(40)],G='0x'+'d'.repeat(40);
const C='0x'+'3'.repeat(40);
const base={safe:'base-safe',chain:'base',chainId:8453,address:A},hyper={safe:'hyper-safe',chain:'hyperevm',chainId:999,address:B},hyper2={safe:'hyper-two',chain:'hyperevm',chainId:999,address:C};
const safes=[{name:'base-safe',chain:'base',safe:A,module:A},{name:'hyper-safe',chain:'hyperevm',safe:B,module:B,display_name:'Trading'},{name:'hyper-two',chain:'hyperevm',safe:C,module:C}] as never;
const settings=(machine:string,record='confirmed')=>({machine,chain:machine==='base-safe'?'base':'hyperevm',safe:machine==='base-safe'?A:B,native_symbol:machine==='base-safe'?'ETH':'HYPE',explorer_url:null,settings_url:'https://app.safe.global/settings',owners_record:record,
 onchain:{owners:{status:'observed',value:K},threshold:{status:'observed',value:2},guardian:{address:G,native_balance_wei:{status:'observed',value:'3000000000000000'}},operator:{}}});
const done=(safe:string)=>({safe,batch_prerequisites:{machine:safe,execution_confirmed:true,local_root_active:true},protection:{ready:true},recovery_backup:{required:true,saved_by_user:true}});
let view:ReactTestRenderer|undefined;
beforeEach(()=>{
 vi.mocked(getSafeSettings).mockImplementation(async m=>settings(m) as never);
 vi.mocked(getRpcSettings).mockResolvedValue({revision:'r',environment_managed:false,rows:[{chain:'base',chain_id:8453,active_endpoints:['x'],saved_endpoints:['x'],activation_pending:false,editable:true,reachable:true},{chain:'hyperevm',chain_id:999,active_endpoints:['y'],saved_endpoints:['y'],activation_pending:false,editable:true,reachable:false}]} as never);
 vi.mocked(getSafeServiceSettings).mockResolvedValue({configured:true,source:'managed',editable:true,revision:'r',origin:null,verification:'not_checked'});
 vi.mocked(getOrbitVersion).mockResolvedValue({version:'0.1.17'} as never);
 vi.mocked(getStopForGood).mockResolvedValue({networks:[{safe:'base-safe',network:'base',network_name:'Base',state:'nothing_to_remove',sentence:'Nothing to remove.'}]});
 vi.mocked(getPortalPairings).mockResolvedValue({pairings:[]});
 vi.mocked(getWatchdogSettings).mockRejectedValue(new Error('down'));
 vi.mocked(consoleCall).mockImplementation(async(tool:string,args:unknown)=>tool==='get_onboarding_status'?done((args as {safe:string}).safe) as never:new Promise(()=>{}) as never);
});
afterEach(()=>{act(()=>view?.unmount());view=undefined;vi.clearAllMocks();});
const panelFor=vi.fn((item:string,sc?:{safe:string})=><p>{`panel ${item}${sc?' '+sc.safe:''}`}</p>);
const show=async(p:Partial<Parameters<typeof SettingsPage>[0]>={})=>{await act(async()=>{view=create(<SettingsPage safes={safes} scopes={[base,hyper,hyper2]} panelFor={panelFor} onOpen={vi.fn()} onRules={vi.fn()} onAddNetwork={vi.fn()} {...p}/>);});await act(async()=>{await Promise.resolve();});return view!;};
const text=()=>JSON.stringify(view!.toJSON());
const row=(id:string)=>view!.root.find(n=>n.props['data-row']===id);
const press=async(id:string)=>{await act(async()=>row(id).findAllByType('button')[0].props.onClick());await act(async()=>{await Promise.resolve();});};
const h2=()=>view!.root.findAllByType('h2').map(h=>h.children.join(''));
const rowIds=()=>view!.root.findAll(n=>typeof n.props['data-row']==='string').map(n=>n.props['data-row'] as string);
it('two HyperEVM wallets: both listed, each named as the wallet switcher names it',async()=>{
 await show();
 expect(h2().filter(t=>t.startsWith('Hyperliquid'))).toEqual(['Hyperliquid · HyperEVM · Trading','Hyperliquid · HyperEVM · hyper-two']);
 for(const s of ['hyper-safe','hyper-two'])for(const r of ['hl-signer','hl-lev','hl-hype'])expect(rowIds()).toContain(`${r}:${s}`);
});
it('each part acts on its own wallet',async()=>{
 await show();
 await press('hl-signer:hyper-two');
 expect(text()).toContain(`signer for hyper-two at ${C}`);expect(text()).not.toContain('signer for hyper-safe');
 await press('hl-signer:hyper-safe');
 expect(text()).toContain(`signer for hyper-safe at ${B}`);
});
it('a route to the second wallet (its stopped-key notice) opens the second wallet\'s signer row',async()=>{
 await show({item:'hyperliquid',scope:hyper2});
 expect(text()).toContain(`signer for hyper-two at ${C}`);expect(text()).not.toContain('signer for hyper-safe');
});
it('All chains with no wallet chosen opens the first HyperEVM wallet\'s signer',async()=>{
 await show({item:'hyperliquid'});
 expect(text()).toContain(`signer for hyper-safe at ${B}`);expect(text()).not.toContain('signer for hyper-two');
});
it('one HyperEVM wallet looks as before: one part titled Hyperliquid',async()=>{
 await show({scopes:[base,hyper],safes:(safes as unknown as object[]).slice(0,2) as never,item:'hyperliquid',scope:hyper});
 expect(h2().filter(t=>t.startsWith('Hyperliquid'))).toEqual(['Hyperliquid']);
 expect(text()).toContain(`signer for hyper-safe at ${B}`);
});
