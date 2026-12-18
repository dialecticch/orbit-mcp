import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import {SettingsPage} from './SettingsPage';
import {consoleCall,endPortalPairing,getStopForGood,getOrbitVersion,getPortalPairings,getRpcSettings,getSafeServiceSettings,getSafeSettings,getWatchdogSettings} from '../api';
vi.mock('../api',async orig=>({...await orig<typeof import('../api')>(),consoleCall:vi.fn(),getSafeSettings:vi.fn(),getRpcSettings:vi.fn(),getSafeServiceSettings:vi.fn(),getOrbitVersion:vi.fn(),getWatchdogSettings:vi.fn(),getStopForGood:vi.fn(),getPortalPairings:vi.fn(),endPortalPairing:vi.fn()}));
// Settings in the approved layout: topics, one line per row, opened in place; each row says its state while closed.
const A='0x'+'1'.repeat(40),B='0x'+'2'.repeat(40),K=['0x'+'a'.repeat(40),'0x'+'b'.repeat(40),'0x'+'c'.repeat(40)],G='0x'+'d'.repeat(40);
const base={safe:'base-safe',chain:'base',chainId:8453,address:A},hyper={safe:'hyper-safe',chain:'hyperevm',chainId:999,address:B};
const safes=[{name:'base-safe',chain:'base',safe:A,module:A},{name:'hyper-safe',chain:'hyperevm',safe:B,module:B}] as never;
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
const show=async(p:Partial<Parameters<typeof SettingsPage>[0]>={})=>{await act(async()=>{view=create(<SettingsPage safes={safes} scopes={[base,hyper]} panelFor={panelFor} onOpen={vi.fn()} onRules={vi.fn()} onAddNetwork={vi.fn()} {...p}/>);});await act(async()=>{await Promise.resolve();});return view!;};
const text=()=>JSON.stringify(view!.toJSON());
const row=(id:string)=>view!.root.find(n=>n.props['data-row']===id);
const press=async(id:string)=>{await act(async()=>row(id).findAllByType('button')[0].props.onClick());await act(async()=>{await Promise.resolve();});};
it('topics in order, Hyperliquid only with a HyperEVM wallet',async()=>{
 await show();
 expect(view!.root.findAllByType('h2').map(h=>h.children.join(''))).toEqual(['Your wallets','Your approval keys','Protection','Hyperliquid','Recovery','Connections','Stop for good','About Orbit']);
 await show({scopes:[base],safes:[(safes as unknown as object[])[0]] as never});
 expect(view!.root.findAllByType('h2').map(h=>h.children.join(''))).not.toContain('Hyperliquid');
});
it('a wallet row opens to its full address; Add a network goes to add a network',async()=>{
 const onAddNetwork=vi.fn();await show({onAddNetwork});
 expect(text()).not.toContain(A);await press('w:base-safe');expect(text()).toContain(A);
 expect(view!.root.findAll(n=>n.type==='button'&&n.props['aria-label']==='Copy address: Base wallet').length).toBe(1);
 await press('addnet');expect(onAddNetwork).toHaveBeenCalled();
});
it('one wallet chosen above: only that wallet',async()=>{
 await show({scope:base});
 expect(view!.root.findAll(n=>typeof n.props['data-row']==='string'&&n.props['data-row'].startsWith('w:')).map(n=>n.props['data-row'])).toEqual(['w:base-safe']);
});
it('an unfinished wallet says so and continues setup',async()=>{
 vi.mocked(consoleCall).mockImplementation(async(tool:string,args:unknown)=>tool==='get_onboarding_status'?((args as {safe:string}).safe==='hyper-safe'?{safe:'hyper-safe',batch_prerequisites:{machine:'hyper-safe',execution_confirmed:false,local_root_active:false}}:done('base-safe')) as never:new Promise(()=>{}) as never);
 const onContinueSetup=vi.fn();await show({onContinueSetup});
 expect(text()).toContain('Setup not finished');await press('w:hyper-safe');
 await act(async()=>row('w:hyper-safe').findAllByType('button').find(b=>b.children.join('')==='Continue setup')!.props.onClick());
 expect(onContinueSetup).toHaveBeenCalledWith(hyper);
});
it('approval keys: one line when all is fine; open by itself when they need confirming',async()=>{
 await show();
 expect(text()).toContain('Every change needs 2 of your 3 approval keys.');expect(text()).toContain('3 keys, all confirmed');expect(text()).not.toContain('Approval key 1');
 vi.mocked(getSafeSettings).mockImplementation(async m=>settings(m,'needs_confirmation') as never);
 await show();
 expect(text()).toContain('3 keys, not confirmed yet');expect(text()).toContain('Approval key 1');expect(text()).toContain('Confirm these approval keys');
});
it('protection: a row per wallet; unread says so and reads again',async()=>{
 await show();
 expect(text()).toContain('Couldn’t check');
 await press('p:base-safe');expect(text()).toContain('Couldn’t check protection just now.');
 const before=vi.mocked(getWatchdogSettings).mock.calls.length;
 await act(async()=>row('p:base-safe').findAllByType('button').find(b=>b.children.join('')==='Try again')!.props.onClick());
 expect(vi.mocked(getWatchdogSettings).mock.calls.length).toBeGreaterThan(before);
});
it('protection that is on opens its own settings',async()=>{
 vi.mocked(getWatchdogSettings).mockResolvedValue({identity:{safe:'base-safe',expected_safe:A,expected_chain_id:8453},scope:{chain_id:8453,safe:A},process:'stopped'} as never);
 await show({scope:base});await press('p:base-safe');expect(panelFor).toHaveBeenCalledWith('watchdog',base);
});
it('the protection wallet shows what it holds on each network',async()=>{
 await show();await press('pw');
 expect(text()).toContain('It pays the network fees for an emergency pause. It isn’t part of your total.');const amounts=row('pw').findAll(n=>n.props.className==='amt').map(n=>n.children.join(''));expect(amounts).toContain('0.003 ETH');expect(text()).toContain(G);
});
it('a link to a Settings item opens its row',async()=>{
 await show({item:'recovery'});expect(text()).toContain('panel recovery');
 await show({item:'orbit-version'});expect(text()).toContain('panel orbit-version');
});
it('connections: a network that isn’t reachable opens the group; prices and swaps lead to Rules',async()=>{
 const onRules=vi.fn();await show({onRules});
 expect(text()).toContain('HyperEVM is not reachable right now');expect(text()).toContain('Not reachable right now');
 expect(text()).toContain('Added');await press('prices');expect(onRules).toHaveBeenCalled();expect(text()).not.toContain('panel feeds-swappers');
});
it('About Orbit: version on the row, Get help inside',async()=>{
 await show();expect(text()).toContain('0.1.17');expect(text()).not.toContain('Tell your agent:');
 await press('help');expect(text()).toContain('Tell your agent:');expect(text()).toContain('orbit-mcp support-bundle');
});
it('no technical words',async()=>{
 await show();const m=text().replace(/"[a-zA-Z-]+":/g,'').match(/[^"]{0,40}(owner|guardian|endpoint|RPC|module)[^"]{0,40}/i);expect(m?.[0]).toBeUndefined();
});
it('paired browsers: hidden when there are none or the read fails; each one can be unpaired',async()=>{
 await show();
 expect(text()).not.toContain('Paired browsers');expect(text()).not.toContain('No browser is paired');
 const P={id:'p1',owner:K[0],created_unix:1_700_000_000,expires_unix:1_800_000_000,last_used_unix:null,expired:false};
 vi.mocked(getPortalPairings).mockResolvedValue({pairings:[P,{...P,id:'p2',expired:true}]});
 vi.mocked(endPortalPairing).mockResolvedValue({ended:true});
 await show();
 expect(text()).toContain('2 paired');
 await press('g-paired');expect(text()).toContain('Expired');await press('pb:p1');expect(text()).toContain('Not used yet.');expect(text()).toContain('ending aaaa');
 const calls=vi.mocked(getPortalPairings).mock.calls.length;
 await act(async()=>row('pb:p1').findAllByType('button').find(b=>b.children.join('')==='Unpair this browser')!.props.onClick());
 await act(async()=>{await Promise.resolve();});
 expect(endPortalPairing).toHaveBeenCalledWith('p1');expect(vi.mocked(getPortalPairings).mock.calls.length).toBeGreaterThan(calls);
 vi.mocked(getPortalPairings).mockRejectedValue(new Error('down'));
 await show();
 expect(text()).not.toContain('Paired browsers');
});
