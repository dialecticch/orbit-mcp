import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {App} from '../App';
import {consoleCall,type NetworkCapability} from '../api';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(),getReviewedBatchStatus:vi.fn()}));
vi.mock('./ProductionSetupAdapter',()=>({ProductionSetupAdapter:()=><div data-stop="adapter"/>}));
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());vi.unstubAllGlobals();vi.resetAllMocks();});
const networks:NetworkCapability[]=[
 {chain:'base',chain_id:8453,native_symbol:'ETH',environment:'mainnet',quick_setup:true,existing_safe_config:true,initial_setup_available:true,note:''},
];
const address='0x'+'2'.repeat(40);
// A setup opened without a Safe (a bare ?tab=setup after the Safe exists) resolves to the configured Safe the status names, so
// the rail is read for that Safe instead of being refused as chain-only. The navigation is a replace, and nothing is recorded by it.
it('a bare setup route scopes itself to the configured Safe the status names',async()=>{
 const loc={pathname:'/owner',search:'?tab=setup',hash:''};
 vi.stubGlobal('location',loc);vi.stubGlobal('window',new EventTarget());
 const replaced:string[]=[];
 const changeUrl=(_s:unknown,_t:string,url:string)=>{loc.search=new URL(url,'http://localhost').search;};
 vi.stubGlobal('history',{pushState:changeUrl,replaceState:(s:unknown,t:string,url:string)=>{replaced.push(url);changeUrl(s,t,url);}});
 vi.mocked(consoleCall).mockImplementation(async name=>{
  if(name==='list_safes')return [{name:'base-safe',chain:'base',safe:address,module:'0x'+'5'.repeat(40)}];
  if(name==='get_onboarding_status')return {initial_setup:false,initial_chain:'base',initial_corridor:true,onboarding_surface:'wizard',batch_prerequisites:{machine:'base-safe',machine_source:'setup_target',chain:'base',safe_address:address,execution_confirmed:false,local_root_active:false},quick_setup:{}};
  if(name==='list_packages')return {packages:[],unpinned_curators:[]};
  throw new Error('Unexpected '+name);
 });
 await act(async()=>{view=create(<App pending={null} pollErr={null} wcConfigured={false} onBusy={vi.fn()} initialTab="wizard" onboardingChain="base" presets={{unavailable:'test'}} networks={networks}/>);});
 await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 expect(replaced.some(url=>/nav_safe=base-safe/.test(url)&&/nav_page=setup/.test(url))).toBe(true);
 const html=JSON.stringify(view!.toJSON());
 expect(html).not.toContain('chain-only setup is ambiguous');expect(html).not.toContain('Ours. This is a bug');
 expect(vi.mocked(consoleCall).mock.calls.some(([name])=>name==='record_onboarding_surface')).toBe(false);
});
