// Once a setup batch is prepared or waits in the Safe app, Overview stays on Overview. Overview's setup card embeds the live
// setup engine; reading the reviewed batch must not re-route the page to setup. Only the user's own Continue opens setup.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import type {ReactNode} from 'react';
import {App} from '../App';
import {consoleCall,type NetworkCapability,type OnboardingStatus,type ReviewedBatchIdentity} from '../api';
import {serializeOwnerNavigation,type SafeScope} from '../console/ownerNavigation';
import type {WizardState} from './types';
const address='0x'+'8'.repeat(40),hash='0x'+'a'.repeat(64);
const scope:SafeScope={safe:'base-safe',chain:'base',chainId:8453,address};
const fixture=vi.hoisted(()=>({status:null as OnboardingStatus|null,rail:null as WizardState|null,identities:[] as (ReviewedBatchIdentity|null)[]}));
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));
vi.mock('./useRail',()=>({useRail:()=>({rail:fixture.rail,env:{outcome:'rail',chain:'base',rail:fixture.rail},lastSeen:0,checking:false,paused:false,setPaused:vi.fn(),recheck:vi.fn()})}));
vi.mock('./useSetupStatus',()=>({useSetupStatus:()=>({data:fixture.status,error:null})}));
// The real review reads the prepared (or queued) batch and reports its identity, once, without the owner doing anything.
vi.mock('./SetupReview',async()=>{
 const {useEffect}=await import('react');
 return {SetupReview:({identity,onIdentity}:{identity:ReviewedBatchIdentity|null;onIdentity:(id:ReviewedBatchIdentity)=>void})=>{
  fixture.identities.push(identity);
  useEffect(()=>{if(!identity)onIdentity({safe:'base-safe',expected_safe:address,expected_chain_id:8453,safe_tx_hash:hash});},[identity]); // eslint-disable-line react-hooks/exhaustive-deps
  return <div data-stop="batch-review"/>;
 }};
});
// Overview's card, reduced to what matters here: the embedded setup screen and the owner's Continue.
vi.mock('../console/Console',()=>({Console:({route,setupScreen,onSetup}:{route:{page:string};setupScreen:(s:SafeScope|null,chain:string)=>ReactNode;onSetup:(s?:SafeScope)=>void})=>
 <div data-page={route.page}>{route.page==='home'&&<>{setupScreen(scope,'base')}<button data-continue="" onClick={()=>onSetup(scope)}>Continue</button></>}</div>}));
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.resetAllMocks();fixture.identities=[];});
const settle=()=>act(async()=>{await new Promise(r=>setTimeout(r,30));});
it.each(['prepared','queued in the Safe app'] as const)('Overview with a %s setup batch stays on Overview',async state=>{
 const loc={pathname:'/owner',search:serializeOwnerNavigation({page:'home'}),hash:''};
 vi.stubGlobal('location',loc);vi.stubGlobal('window',Object.assign(new EventTarget(),{setInterval,clearInterval,setTimeout,clearTimeout,location:loc}));
 const changeUrl=(_s:unknown,_t:string,url:string)=>{loc.search=new URL(url,'http://localhost').search;};
 vi.stubGlobal('history',{pushState:vi.fn(changeUrl),replaceState:vi.fn(changeUrl)});
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
 vi.stubGlobal('fetch',vi.fn(async()=>new Response(JSON.stringify({}))));
 fixture.status={recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:{chain:'base',machine:'base-safe',machine_source:'setup_target',safe_address:address,credential_saved:true,catalog_access_available:true,package_selection_confirmed:true,setup_plan:{package_ids:[]}}} as unknown as OnboardingStatus;
 fixture.rail={operator:'0x'+'2'.repeat(40),safe:address,tier:'pro',first_swap:null,payment_modes:['operator_pays'],complete:false,current_stage_id:'batch_proposed',stages:[{id:'batch_proposed',label:'Review',authority:state==='prepared'?'needs_owner_signature':'needs_owner_execution',status:{kind:'pending'}}]} as unknown as WizardState;
 vi.mocked(consoleCall).mockImplementation(async name=>name==='list_safes'?[{name:'base-safe',chain:'base',safe:address,module:'0x'+'9'.repeat(40),default_context:true}] as never:{first_setup_complete:false,execution_confirmed:false} as never);
 const networks=[{chain:'base',chain_id:8453,quick_setup:true}] as NetworkCapability[];
 await act(async()=>{view=create(<App pending={null} pollErr={null} wcConfigured={false} onBusy={vi.fn()} initialTab="wizard" onboardingChain="base" presets={{unavailable:'test'}} networks={networks}/>);});
 await settle();await settle();
 // The page is still Overview: no route change at all...
 expect(new URLSearchParams(loc.search).get('nav_page')).toBe('home');
 // ...although the embedded review did read the batch, and keeps it for itself.
 expect(view!.root.findAllByProps({'data-stop':'batch-review'}).length).toBeGreaterThan(0);
 expect(fixture.identities.some(id=>id?.safe_tx_hash===hash)).toBe(true);
 expect(view!.root.findAllByProps({'data-page':'home'})).toHaveLength(1);
 // The owner's Continue is what opens setup.
 await act(async()=>view!.root.findByProps({'data-continue':''}).props.onClick());
 await settle();
 expect(new URLSearchParams(loc.search).get('nav_page')).toBe('setup');
});
