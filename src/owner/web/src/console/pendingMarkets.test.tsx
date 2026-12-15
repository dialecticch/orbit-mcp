import {act,create,type ReactTestInstance,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import {consoleCall} from '../api';
import {PendingChangesPanel,type CheckoutDraft,type CheckoutScope,type PendingChangesPanelProps} from './PendingChangesPanel';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));
// Adding Hyperliquid Perpetuals later: the pending change asks for the markets in place, and its Edit opens them.
const PERPS='dialectic/hyperliquid-perps',root='0x'+'7'.repeat(64);
const scope:CheckoutScope={safe:'hyper-safe',expected_safe:'0x'+'1'.repeat(40),expected_chain_id:999,module:'0x'+'3'.repeat(40)};
const draft=(intent:object={}):CheckoutDraft=>({schema_version:1,scope,revision:1,digest:'0x'+'a'.repeat(64),items:[{id:'i1',intent:{kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[PERPS],...intent}}]} as CheckoutDraft);
const market=(asset_id:number,name:string)=>({environment:'mainnet',dex:'',asset_id,name});
let view:ReactTestRenderer|undefined,saved:any[],held:unknown;const chooseMarkets=vi.fn(),edit=vi.fn();
beforeEach(()=>{saved=[];held=null;
 vi.mocked(consoleCall).mockImplementation(async(name:string,args?:unknown)=>{
  if(name==='get_perp_permissions')return {market_binding_supported:true,package_installed:true,draft:held,active:{status:'verified',root,markets:[],market_position_ids:[],actions:[]},signer_step:{declared:true,without_signer:false,with:'With.',without:'Without.'}};
  if(name==='search_perp_markets')return {markets:[market(0,'BTC'),market(1,'ETH')].map(m=>({market:m,compatible:true})),declared_dexes:[]};
  if(name==='save_perp_markets'){saved.push(args);return {draft:{revision:'market-rev'}};}
  throw new Error('Unexpected '+name);
 });
});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.resetAllMocks();});
const settle=async()=>{for(let i=0;i<12;i++)await act(async()=>{await Promise.resolve();});};
async function mount(over:Partial<PendingChangesPanelProps>={}){
 const actions={refreshDraft:vi.fn(),remove:vi.fn(),prepare:vi.fn(),recover:vi.fn(),check:vi.fn(),download:vi.fn(),finalize:vi.fn(),edit,chooseMarkets};
 await act(async()=>{view=create(<PendingChangesPanel scope={scope} draft={draft()} reviewReference={null} review={null} reviewState={null} recovery="empty" actions={actions} {...over}/>);});await settle();
}
const label=(n:ReactTestInstance):string=>n.children.map(c=>typeof c==='string'?c:label(c)).join('');
const button=(name:string)=>view!.root.findAllByType('button').find(b=>label(b)===name);
const press=async(name:string)=>{await act(async()=>{await button(name)!.props.onClick();});await settle();};
const count=(s:string)=>JSON.stringify(view!.toJSON()).split(s).length-1;
it('a Prepare that waits on the markets asks for them here, once, then prepares',async()=>{
 await mount({prepareRefusal:{code:'perp_market_list_needed',detail:'0xdead'}});
 expect(count('"Choose markets"]')).toBe(1);expect(count('couldn’t be prepared')).toBe(0);
 // The question sits under its headline, before the changes.
 const page=JSON.stringify(view!.toJSON());expect(page.indexOf('Find a market')).toBeLessThan(page.indexOf('Package permissions'));
 await act(async()=>{view!.root.findByProps({placeholder:'Search symbol'}).props.onChange({target:{value:'btc'}});});await press('Add BTC');await press('Continue');
 expect(saved).toEqual([{safe:'hyper-safe',markets:[market(0,'BTC')],baseline_root:root,with_signer:true}]);
 expect(chooseMarkets).toHaveBeenCalledWith(scope,'market-rev',true);
});
it('Edit opens the markets in place, starting from the saved list, without preparing',async()=>{
 held={skipped:false,markets:[{market:market(1,'ETH')}]};await mount({draft:draft({perp_market_revision:'old'})});
 await press('Edit');expect(edit).not.toHaveBeenCalled();expect(button('Remove ETH')).toBeTruthy();expect(button('Prepare for approval')).toBeUndefined();
 await press('Continue');expect(chooseMarkets).toHaveBeenCalledWith(scope,'market-rev',false);expect(button('Prepare for approval')).toBeTruthy();
});
it('Edit again closes the markets without saving',async()=>{
 await mount();await press('Edit');expect(count('Find a market')).toBe(1);await press('Edit');
 expect(count('Find a market')).toBe(0);expect(button('Prepare for approval')).toBeTruthy();expect(saved).toEqual([]);
});
it('Edit on an update, which keeps the wallet’s markets, goes to the Perp markets page instead',async()=>{
 await mount({draft:draft({update:true})});await press('Edit');expect(edit).toHaveBeenCalledOnce();expect(count('Find a market')).toBe(0);
});
