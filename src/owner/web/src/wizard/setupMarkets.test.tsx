import {act,create,type ReactTestInstance,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {LiveWizard} from './Wizard';
import {consoleCall,type OnboardingStatus} from '../api';
import {preparationFailure} from './envelope';
import type {PerpStatus} from '../console/PerpPermissionsPanel';
import type {LiveSetupContext,WizardIntegration} from './setupIntegration';
import type {WizardState} from './types';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));
const fixture=vi.hoisted(()=>({status:null as OnboardingStatus|null,rail:null as WizardState|null}));
vi.mock('./useRail',()=>({useRail:()=>({rail:fixture.rail,env:{outcome:'rail',chain:'hyperevm',rail:fixture.rail},lastSeen:null,checking:false,paused:false,setPaused:vi.fn(),recheck:vi.fn()})}));
vi.mock('./useSetupStatus',()=>({useSetupStatus:()=>({data:fixture.status,error:null}),readSetupStatus:vi.fn()}));
// A setup with Hyperliquid Perpetuals asks for the markets itself: without a saved list Orbit prepares nothing, and
// the page used to end on a setup that couldn't be prepared.
const PERPS='dialectic/hyperliquid-perps',ZERO='0x'+'0'.repeat(64);
const operator='0x'+'3'.repeat(40),safe='0x'+'2'.repeat(40);
const LEVERAGE='About leverage.',WITH='With the signer.',WITHOUT='Without the signer.';
const btc={environment:'mainnet',dex:'',asset_id:0,name:'BTC'},eth={environment:'mainnet',dex:'',asset_id:1,name:'ETH'};
const perp=(over:Partial<PerpStatus>={}):PerpStatus=>({market_binding_supported:true,package_installed:true,can_review:false,chain:'hyperevm',unsupported_market_positions:[],markets:[],draft:null,leverage:LEVERAGE,
 active:{status:'absent',root:ZERO,market_position_ids:[],actions:[]},signer_step:{declared:true,without_signer:false,with:WITH,without:WITHOUT},...over});
const rail={safe,operator,complete:false,payment_modes:['operator_pays'],tier:'free',current_stage_id:'batch_proposed',stages:[
 {id:'safe_deployed',label:'Create your wallet',status:{kind:'done'},authority:'auto'},
 {id:'module_deployed',label:'Add the Orbit module',status:{kind:'done'},authority:'auto'},
 {id:'proposer_set',label:'Proposer',status:{kind:'done'},authority:'auto'},
 {id:'batch_proposed',label:'Approve',status:{kind:'pending'},authority:'auto'}]} as unknown as WizardState;
const prerequisites=(list:'needed'|'answered'|'not_yet'|'skipped'|undefined,executed=false)=>({recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:{machine:'hyper-safe',chain:'hyperevm',safe_address:safe,
 credential_saved:true,catalog_access_available:true,credential:{state:'available',checked_safe:safe,curator:'dialectic'},required_package_ids:[],package_selection_confirmed:true,
 ...(list?{perp_market_list:list}:{}),
 setup_plan:{package_ids:list?[PERPS]:[],proposal_transport:'owner_export'},missing_packages:[],packages_ready:true,execution_confirmed:executed}} as unknown as OnboardingStatus);
let view:ReactTestRenderer|undefined,status:PerpStatus,saved:unknown[],saveFails:string|null;
beforeEach(()=>{
 vi.stubGlobal('localStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
 fixture.rail=rail;fixture.status=prerequisites('needed');status=perp();saved=[];saveFails=null;
 vi.mocked(consoleCall).mockImplementation(async(name:string,args?:unknown)=>{
  if(name==='get_perp_permissions')return status;
  if(name==='search_perp_markets')return {markets:[btc,eth].map(market=>({market,compatible:true,sz_decimals:5})),declared_dexes:[]};
  if(name==='save_perp_markets'){if(saveFails)throw new Error(saveFails);saved.push(args);return {draft:{revision:'r1',markets:[]}};}
  if(name==='get_gas_top_up'||name==='get_erc20_allowlist')throw new Error('not read here');
  return {};
 });
});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.resetAllMocks();});
const settle=async()=>{for(let i=0;i<30;i++)await act(async()=>{await Promise.resolve();});};
const review=vi.fn(()=><p>the approval screen</p>);
async function mount(run:WizardIntegration['run']=async()=>({} as never),seen:(live:LiveSetupContext)=>void=()=>{}){
 review.mockImplementation(((live:LiveSetupContext)=>{seen(live);return <p>the approval screen</p>;}) as never);
 const integration={key:'k',readLastRun:async()=>({chain:'hyperevm',exists:false}),run,review,afterExecution:()=>null,addedNetwork:'hyperevm'} as unknown as WizardIntegration;
 await act(async()=>{view=create(<LiveWizard chain="hyperevm" token="t" presets={{unavailable:'test'}} network={{chain:'hyperevm',chain_id:999,quick_setup:true} as never} integration={integration}/>);});
 await settle();
}
const text=()=>JSON.stringify(view!.toJSON());
const label=(n:ReactTestInstance):string=>n.children.map(c=>typeof c==='string'?c:label(c)).join('');
const button=(name:string)=>view!.root.findAllByType('button').find(b=>label(b)===name);
const press=async(name:string)=>{await act(async()=>{await button(name)!.props.onClick();});await settle();};
const find=async(q:string)=>{await act(async()=>{view!.root.findByProps({placeholder:'Search symbol'}).props.onChange({target:{value:q}});});};

describe('the market step in setup',()=>{
 it('asks before the approval screen, and Continue needs a market',async()=>{
  await mount();
  expect(text()).toContain('Choose markets');expect(text()).not.toContain('the approval screen');
  expect(button('Continue')!.props.disabled).toBe(true);
  await find('btc');await press('Add BTC');
  expect(button('Continue')!.props.disabled).toBe(false);
 });
 it('saves the list against the wallet’s root with the signer, then goes on to the approval screen',async()=>{
  await mount();await find('btc');await press('Add BTC');await press('Continue');
  expect(saved).toEqual([{safe:'hyper-safe',markets:[btc],baseline_root:ZERO,with_signer:true}]);
  expect(text()).toContain('the approval screen');expect(text()).not.toContain('Choose markets');
 });
 it('keeps the choice to leave the signer out',async()=>{
  await mount();expect(text()).toContain(WITH);
  await find('eth');await press('Add ETH');
  await act(async()=>{view!.root.findByProps({type:'checkbox'}).props.onChange({target:{checked:false}});});
  expect(text()).toContain(WITHOUT);await press('Continue');
  expect(saved).toEqual([{safe:'hyper-safe',markets:[eth],baseline_root:ZERO,with_signer:false}]);
 });
 it('a failed save says so plainly, keeps the list and can be tried again',async()=>{
  saveFails='rpc error: 0xdeadbeef';await mount();await find('btc');await press('Add BTC');await press('Continue');
  expect(text()).toContain('Couldn’t save. Nothing was sent.');expect(text()).not.toContain('0xdeadbeef');expect(button('Remove BTC')).toBeTruthy();
  saveFails=null;await press('Continue');expect(text()).toContain('the approval screen');
 });
 it('lets the owner change the packages instead',async()=>{await mount();expect(button('Change packages')).toBeTruthy();});
 it('shows what the list means for leverage, in Orbit’s words',async()=>{await mount();expect(text()).toContain(LEVERAGE);});
 it('offers no signer choice when the package has none',async()=>{
  status=perp({signer_step:undefined});await mount();await find('btc');await press('Add BTC');await press('Continue');
  expect(saved).toEqual([{safe:'hyper-safe',markets:[btc],baseline_root:ZERO}]);
 });
 it('says plainly when the markets can’t be read, and reads them again',async()=>{
  let fail=true;const read=vi.mocked(consoleCall).getMockImplementation()!;
  vi.mocked(consoleCall).mockImplementation(async(name,args)=>{if(fail&&name==='search_perp_markets')throw new Error('0xdeadbeef');return read(name,args);});
  await mount();expect(text()).toContain('Market details couldn’t be read.');expect(text()).not.toContain('0xdeadbeef');
  fail=false;await press('Try again');await find('btc');await press('Add BTC');expect(button('Continue')!.props.disabled).toBe(false);
 });
 it('is not shown without the package, before it is installed, once answered, or once the setup is approved',async()=>{
  for(const s of [prerequisites(undefined),prerequisites('not_yet'),prerequisites('answered'),prerequisites('needed',true)]){
   fixture.status=s;await mount();expect(text()).not.toContain('Choose markets');await act(async()=>view!.unmount());
  }
 });
 it('asks when a run stops for the missing list, even if the status doesn’t say it is needed',async()=>{
  fixture.status=prerequisites(undefined);let live:LiveSetupContext|undefined;const prepare=()=>live!.runAuto!();
  await mount(async()=>({corridor:{composed:{ok:false,code:'perp_market_list_needed',error:'0xdeadbeef'}}} as never),l=>{live=l;});
  expect(text()).toContain('the approval screen');await act(async()=>{await prepare();});await settle();
  expect(text()).toContain('Choose markets');expect(text()).not.toContain('0xdeadbeef');
  await find('btc');await press('Add BTC');await press('Continue');
  expect(saved).toHaveLength(1);expect(text()).toContain('the approval screen');
  // Orbit asks again: the step comes back instead of an empty page.
  await act(async()=>{await prepare();});await settle();expect(text()).toContain('Choose markets');
 });
 it('asks when preparing the approval itself is refused for the missing list',async()=>{
  fixture.status=prerequisites('answered');let live:LiveSetupContext|undefined;await mount(undefined,l=>{live=l;});
  expect(text()).toContain('the approval screen');await act(async()=>{live!.askMarkets!();});await settle();expect(text()).toContain('Choose markets');
 });
 it('asks again when the list was skipped elsewhere, and packages can still be changed',async()=>{
  fixture.status=prerequisites('skipped');status=perp({draft:{skipped:true}});await mount();
  expect(text()).toContain('Choose markets');expect(button('Continue')!.props.disabled).toBe(true);expect(button('Change packages')).toBeTruthy();
 });
 it('a run that stops for the missing list is the step’s turn, not a failure',()=>{
  expect(preparationFailure({corridor:{composed:{ok:false,code:'perp_market_list_needed',error:'x'}}} as never)).toBeNull();
  expect(preparationFailure({corridor:{composed:{ok:false,error:'x'}}} as never)).not.toBeNull();
 });
});
