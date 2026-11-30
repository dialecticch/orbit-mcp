import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {App} from '../App';
import {consoleCall,type NetworkCapability} from '../api';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(),getReviewedBatchStatus:vi.fn()}));
vi.mock('./ProductionSetupAdapter',()=>({ProductionSetupAdapter:()=><div data-stop="adapter"/>}));
// A fresh install that needs an access code does not show "Setup status could not be read" over a Base picker whose Continue
// fails the same way: Orbit refuses every setup write until a code is accepted, so the code is asked first; each failure gets
// its own sentence.
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());vi.unstubAllGlobals();vi.resetAllMocks();});
const networks:NetworkCapability[]=[
 {chain:'base',chain_id:8453,native_symbol:'ETH',environment:'mainnet',quick_setup:true,existing_safe_config:true,initial_setup_available:true,note:''},
 {chain:'hyperevm',chain_id:999,native_symbol:'HYPE',environment:'mainnet',quick_setup:true,existing_safe_config:true,initial_setup_available:false,initial_setup_note:'HyperEVM can be added after onboarding.',note:''},
];
const fresh={initial_setup:true,initial_chain:null,initial_chain_can_change:true,onboarding_surface:'wizard',safe:null,quick_setup:{}};
const fail=(status:number,code?:string)=>Object.assign(new Error('refused'),{status,data:code?{code}:undefined});
async function mount(search:string,calls:(name:string,n:number)=>unknown){
 const loc={pathname:'/owner',search,hash:''};
 vi.stubGlobal('location',loc);vi.stubGlobal('window',new EventTarget());
 const changeUrl=(_s:unknown,_t:string,url:string)=>{loc.search=new URL(url,'http://localhost').search;};
 vi.stubGlobal('history',{pushState:changeUrl,replaceState:changeUrl});
 const seen=new Map<string,number>();
 vi.mocked(consoleCall).mockImplementation(async name=>{const n=(seen.get(name)??0)+1;seen.set(name,n);if(name==='list_safes')return [];return calls(name,n);});
 await act(async()=>{view=create(<App pending={null} pollErr={null} wcConfigured={false} onBusy={vi.fn()} initialTab="wizard" onboardingChain="base" presets={{unavailable:'test'}} networks={networks}/>);});
 for(let i=0;i<6;i++)await act(async()=>{await Promise.resolve();});
 return JSON.stringify(view!.toJSON());
}
const recorded=()=>vi.mocked(consoleCall).mock.calls.filter(([name])=>name==='record_onboarding_surface');
const picker=()=>view!.root.findAllByType('input').some(i=>i.props.value==='base');

it('asks for the access code first, and saves no network while a code is needed',async()=>{
 const html=await mount('?tab=setup',name=>{if(name==='get_onboarding_status')return {...fresh,access_code:{needed:true,masked:null}};throw fail(400,'access_code_needed');});
 expect(html).toContain('Do you have an Orbit access code?');
 expect(picker()).toBe(false);
 expect(recorded()).toEqual([]);
 expect(html).not.toContain('could not be read');
});
it('a save Orbit refuses for a missing code reads the status again and shows the code step',async()=>{
 const html=await mount('?tab=setup',(name,n)=>{
  if(name==='get_onboarding_status')return n===1?{...fresh,access_code:{needed:false,masked:null}}:{...fresh,access_code:{needed:true,masked:null}};
  if(name==='record_onboarding_surface')throw fail(400,'access_code_needed');
  throw new Error('Unexpected '+name);
 });
 expect(html).toContain('Do you have an Orbit access code?');
 expect(html).not.toMatch(/could not be (read|saved)|wasn’t saved/);
 expect(picker()).toBe(false);
});
it('a failed status read shows only its sentence and Check again, no picker',async()=>{
 const html=await mount('?nav_v=1&nav_page=setup&nav_section=network',name=>{if(name==='get_onboarding_status')throw fail(500);throw new Error('Unexpected '+name);});
 expect(html).toContain('Orbit couldn’t read your setup progress.');
 expect(html).toContain('Check again');
 expect(picker()).toBe(false);
 expect(recorded()).toEqual([]);
});
it('a failed network save says so, not that the status could not be read',async()=>{
 const html=await mount('?tab=setup',name=>{if(name==='get_onboarding_status')return {...fresh,access_code:{needed:false,masked:null}};if(name==='record_onboarding_surface')throw fail(500);throw new Error('Unexpected '+name);});
 expect(html).toContain('Your network choice wasn’t saved.');
 expect(html).not.toContain('could not be read');
});
it.each([401,403])('a link this Orbit rejects (%i) gets the fresh-link sentence and nothing else',async code=>{
 const html=await mount('?nav_v=1&nav_page=setup&nav_section=network',name=>{if(name==='get_onboarding_status')throw fail(code);throw new Error('Unexpected '+name);});
 expect(html).toContain('This page needs a fresh link. Ask your agent to open your owner page again.');
 expect(html).not.toContain('Check again');
 expect(picker()).toBe(false);
});

// On a reload the network picker does not show before the status read lands (then the access code step replaces it). Nothing
// to choose shows until Orbit has answered.
it('shows no picker before the status read lands',async()=>{
 const loc={pathname:'/owner',search:'?nav_v=1&nav_page=setup&nav_section=network',hash:''};
 vi.stubGlobal('location',loc);vi.stubGlobal('window',new EventTarget());
 const changeUrl=(_s:unknown,_t:string,url:string)=>{loc.search=new URL(url,'http://localhost').search;};
 vi.stubGlobal('history',{pushState:changeUrl,replaceState:changeUrl});
 vi.mocked(consoleCall).mockImplementation(async name=>{if(name==='list_safes')return [];if(name==='get_onboarding_status')return new Promise(()=>{});throw new Error('Unexpected '+name);});
 await act(async()=>{view=create(<App pending={null} pollErr={null} wcConfigured={false} onBusy={vi.fn()} initialTab="wizard" onboardingChain="base" presets={{unavailable:'test'}} networks={networks}/>);});
 expect(picker()).toBe(false);
});

// "Your workspace could not be read." reads again by itself and recovers.
it('recovers from a failed workspace read by itself',async()=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval']});
 const loc={pathname:'/owner',search:'?nav_v=1&nav_page=home',hash:''};
 vi.stubGlobal('location',loc);vi.stubGlobal('window',new EventTarget());
 const changeUrl=(_s:unknown,_t:string,url:string)=>{loc.search=new URL(url,'http://localhost').search;};
 vi.stubGlobal('history',{pushState:changeUrl,replaceState:changeUrl});
 let reads=0;
 vi.mocked(consoleCall).mockImplementation(async name=>{if(name==='list_safes'){reads++;if(reads===1)throw new Error('down');return [];}return {};});
 await act(async()=>{view=create(<App pending={null} pollErr={null} wcConfigured={false} onBusy={vi.fn()} initialTab="console" onboardingChain="base" presets={{unavailable:'test'}} networks={networks}/>);});
 for(let i=0;i<4;i++)await act(async()=>{await Promise.resolve();});
 expect(JSON.stringify(view!.toJSON())).toContain('Your workspace could not be read.');
 await act(async()=>{await vi.advanceTimersByTimeAsync(6000);});
 for(let i=0;i<4;i++)await act(async()=>{await Promise.resolve();});
 expect(reads).toBeGreaterThan(1);
 expect(JSON.stringify(view!.toJSON())).not.toContain('Your workspace could not be read.');
 vi.useRealTimers();
});

// With early access off, the first screen shows no "Your network choice wasn't saved" error above the Terms and no one-option
// "Where would you like to start?" screen: the one network waits for the Terms and is then chosen for the user.
const terms={needed:true,accepted:false,terms_version:1,terms_url:'https://orbit.example.invalid/terms/1',owner_words:'Orbit’s Terms (version 1): https://orbit.example.invalid/terms/1',text_hash:'ab'.repeat(32),button:'Accept Terms and continue'};
it('early access off: the Terms first, in a card, with no error and no network saved',async()=>{
 const html=await mount('?tab=setup',name=>{if(name==='get_onboarding_status')return {...fresh,access_code:{needed:false,masked:null},terms};throw fail(400,'terms_acceptance_needed');});
 expect(html).toContain('Accept Terms and continue');
 expect(view!.root.findAllByProps({'data-stop':'terms'})).toHaveLength(1);
 expect(html).not.toMatch(/wasn’t saved|could not be (read|saved)/);
 expect(recorded()).toEqual([]);
 expect(picker()).toBe(false);
});
it('early access off: once the Terms are accepted, the one network is chosen without a screen',async()=>{
 let accepted=false;
 const html=await mount('?tab=setup',name=>{
  if(name==='get_onboarding_status')return {...fresh,access_code:{needed:false,masked:null},terms:{...terms,needed:!accepted,accepted}};
  if(name==='record_onboarding_surface'){if(!accepted)throw fail(400,'terms_acceptance_needed');return {};}
  throw new Error('Unexpected '+name);
 });
 expect(html).toContain('Accept Terms and continue');
 vi.stubGlobal('fetch',vi.fn(async()=>{accepted=true;return {json:async()=>({state:'accepted',message:''})} as Response;}));
 const accept=view!.root.findAllByType('button').find(b=>b.children.join('')==='Accept Terms and continue')!;
 await act(async()=>{accept.props.onClick();});
 for(let i=0;i<8;i++)await act(async()=>{await Promise.resolve();});
 expect(recorded()).toEqual([['record_onboarding_surface',{surface:'wizard',chain:'base'}]]);
 const after=JSON.stringify(view!.toJSON());
 expect(after).not.toContain('Where would you like to start?');
 expect(after).not.toMatch(/wasn’t saved/);
});
it('a save refused for the Terms reads the status again, never an error',async()=>{
 const html=await mount('?tab=setup',(name,n)=>{
  if(name==='get_onboarding_status')return n===1?{...fresh,access_code:{needed:false,masked:null}}:{...fresh,access_code:{needed:false,masked:null},terms};
  if(name==='record_onboarding_surface')throw fail(400,'terms_acceptance_needed');
  throw new Error('Unexpected '+name);
 });
 expect(html).toContain('Accept Terms and continue');
 expect(html).not.toMatch(/wasn’t saved|could not be (read|saved)/);
});
