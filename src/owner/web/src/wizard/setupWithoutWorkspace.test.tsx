// Before the owner batch ran, the wallet's module wasn't deployed and the workspace reads failed; setup must still open whatever the workspace reads say.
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

async function open(search:string,finished=false){
 const loc={pathname:'/owner',search,hash:''};
 vi.stubGlobal('location',loc);vi.stubGlobal('window',new EventTarget());
 const changeUrl=(_s:unknown,_t:string,url:string)=>{loc.search=new URL(url,'http://localhost').search;};
 vi.stubGlobal('history',{pushState:changeUrl,replaceState:changeUrl});
 vi.mocked(consoleCall).mockImplementation(async name=>{
  // The workspace read fails, as with the module still waiting in the owner batch.
  if(name==='list_safes')throw new Error('no code at module');
  if(name==='get_onboarding_status')return {initial_setup:false,initial_chain:'base',initial_corridor:true,onboarding_surface:'wizard',batch_prerequisites:{machine:'base-safe',machine_source:'setup_target',chain:'base',safe_address:address,execution_confirmed:finished,local_root_active:finished},quick_setup:{}};
  throw new Error('Unexpected '+name);
 });
 await act(async()=>{view=create(<App pending={null} pollErr={null} wcConfigured={false} onBusy={vi.fn()} initialTab="wizard" onboardingChain="base" presets={{unavailable:'test'}} networks={networks}/>);});
 for(let i=0;i<3;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 return JSON.stringify(view!.toJSON());
}

it('setup opens when the workspace reads fail',async()=>{
 const html=await open('?tab=setup');
 expect(html).toContain('"data-stop":"adapter"');
 expect(html).not.toContain('"data-context-recovery":"error"');
});

it('other pages still say the workspace could not be read, and offer setup',async()=>{
 const html=await open('?nav_v=1&nav_page=home');
 expect(html).toContain('"data-context-recovery":"error"');
 expect(html).toContain('Go to setup');
});

// A finished wallet whose workspace read fails: setup can't help, so Overview doesn't send the person there, and the
// setup page says what failed (the workspace, not the network) with a way back.
it('with setup finished, a failed workspace read offers no Go to setup',async()=>{
 const html=await open('?nav_v=1&nav_page=home',true);
 expect(html).toContain('"data-context-recovery":"error"');
 expect(html).not.toContain('Go to setup');
});
it('with setup finished, the setup page says the workspace could not be read and offers Back to Overview',async()=>{
 const html=await open('?tab=setup',true);
 expect(html).not.toContain('"data-stop":"adapter"');
 expect(html).toContain('Your workspace could not be read.');
 expect(html).toContain('Back to Overview');
 expect(html).not.toContain('Could not check');
});
