import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {App} from '../App';
import {consoleCall,type NetworkCapability} from '../api';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(),getReviewedBatchStatus:vi.fn()}));
vi.mock('./ProductionSetupAdapter',()=>({ProductionSetupAdapter:()=><div data-stop="adapter"/>}));
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());vi.unstubAllGlobals();vi.resetAllMocks();});
const networks:NetworkCapability[]=[
 {chain:'mainnet',chain_id:1,native_symbol:'ETH',environment:'mainnet',quick_setup:true,existing_safe_config:true,initial_setup_available:false,initial_setup_note:'Ethereum can be added after onboarding.',note:''},
 {chain:'base',chain_id:8453,native_symbol:'ETH',environment:'mainnet',quick_setup:true,existing_safe_config:true,initial_setup_available:true,note:''},
 {chain:'hyperevm',chain_id:999,native_symbol:'HYPE',environment:'mainnet',quick_setup:true,existing_safe_config:true,initial_setup_available:false,initial_setup_note:'HyperEVM can be added after onboarding.',note:''},
];
async function mount(search:string,onboardingChain:string|null){
 const loc={pathname:'/owner',search,hash:''};
 vi.stubGlobal('location',loc);vi.stubGlobal('window',new EventTarget());
 const changeUrl=(_s:unknown,_t:string,url:string)=>{loc.search=new URL(url,'http://localhost').search;};
 vi.stubGlobal('history',{pushState:changeUrl,replaceState:changeUrl});
 vi.mocked(consoleCall).mockImplementation(async name=>{
  if(name==='list_safes')return [];
  if(name==='get_onboarding_status')return {initial_setup:true,initial_chain:null,initial_chain_can_change:true,onboarding_surface:'wizard',safe:null,quick_setup:{}};
  if(name==='record_onboarding_surface')return {};
  throw new Error('Unexpected '+name);
 });
 await act(async()=>{view=create(<App pending={null} pollErr={null} wcConfigured={false} onBusy={vi.fn()} initialTab="wizard" onboardingChain={onboardingChain} presets={{unavailable:'test'}} networks={networks}/>);});
 return JSON.stringify(view!.toJSON());
}
const radio=(chain:string)=>view!.root.findAllByType('input').find(i=>i.props.value===chain)!.props;
const shown=(chain:string)=>view!.root.findAllByType('input').some(i=>i.props.value===chain);
// With Base the only network a first setup can start on, the page doesn't ask; it records Base once and opens setup.
// A placeholder or legacy chain never chooses another network.
const recordedChains=()=>vi.mocked(consoleCall).mock.calls.filter(([name])=>name==='record_onboarding_surface').map(([,args])=>(args as {chain?:string}).chain);
it('a placeholder config chain never picks another network; Base is chosen without asking',async()=>{
 const html=await mount('?tab=setup','base');
 expect(recordedChains()).toEqual(['base']);
 expect(html).not.toContain('Where would you like to start?');
});
it('a legacy ?chain=mainnet link on a blank Orbit starts on Base, not Ethereum',async()=>{
 await mount('?tab=setup&chain=mainnet',null);
 expect(recordedChains()).toEqual(['base']);
});
it('a chain recorded before the boundary with nothing started shows the picker and says so',async()=>{
 const loc={pathname:'/owner',search:'?tab=setup',hash:''};
 vi.stubGlobal('location',loc);vi.stubGlobal('window',new EventTarget());
 const changeUrl=(_s:unknown,_t:string,url:string)=>{loc.search=new URL(url,'http://localhost').search;};
 vi.stubGlobal('history',{pushState:changeUrl,replaceState:changeUrl});
 vi.mocked(consoleCall).mockImplementation(async name=>{
  if(name==='list_safes')return [];
  if(name==='get_onboarding_status')return {initial_setup:true,initial_chain:null,initial_chain_superseded:'mainnet',initial_chain_can_change:true,onboarding_surface:'wizard',safe:null,quick_setup:{}};
  throw new Error('Unexpected '+name);
 });
 await act(async()=>{view=create(<App pending={null} pollErr={null} wcConfigured={false} onBusy={vi.fn()} initialTab="wizard" onboardingChain="mainnet" presets={{unavailable:'test'}} networks={networks}/>);});
 const html=JSON.stringify(view!.toJSON());
 expect(html).toContain('initial-chain');expect(html).toContain('Ethereum was selected earlier. Initial setup now starts on Base');
 expect(radio('base').checked).toBe(true);expect(shown('mainnet')).toBe(false);
 // The question that explains a superseded choice is never answered for the user.
 expect(recordedChains()).toEqual([]);
});
// An opened network question (reload, bookmark, Change network) never records a choice before Orbit's status says a first-setup choice can still be made.
it('never records Base while the status is unread, or after setup started',async()=>{
 const loc={pathname:'/owner',search:'?nav_v=1&nav_page=setup&nav_section=network',hash:''};
 vi.stubGlobal('location',loc);vi.stubGlobal('window',new EventTarget());
 const changeUrl=(_s:unknown,_t:string,url:string)=>{loc.search=new URL(url,'http://localhost').search;};
 vi.stubGlobal('history',{pushState:changeUrl,replaceState:changeUrl});
 let answer:(v:unknown)=>void=()=>{};
 vi.mocked(consoleCall).mockImplementation(async name=>{
  if(name==='list_safes')return [];
  if(name==='get_onboarding_status')return new Promise(r=>{answer=r;});
  if(name==='record_onboarding_surface')return {};
  throw new Error('Unexpected '+name);
 });
 await act(async()=>{view=create(<App pending={null} pollErr={null} wcConfigured={false} onBusy={vi.fn()} initialTab="wizard" onboardingChain={null} presets={{unavailable:'test'}} networks={networks}/>);});
 expect(recordedChains()).toEqual([]);
 await act(async()=>{answer({initial_setup:true,initial_chain:'base',initial_chain_can_change:false,onboarding_surface:'wizard',safe:null,quick_setup:{}});});
 for(let i=0;i<4;i++)await act(async()=>{await Promise.resolve();});
 expect(recordedChains()).toEqual([]);
});
