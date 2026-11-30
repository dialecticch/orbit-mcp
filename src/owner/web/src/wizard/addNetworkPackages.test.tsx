import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import {LiveWizard} from './Wizard';
import {consoleCall,type OnboardingStatus} from '../api';
import type {WizardIntegration} from './setupIntegration';
import type {WizardState} from './types';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));
const fixture=vi.hoisted(()=>({status:null as OnboardingStatus|null,rail:null as WizardState|null}));
vi.mock('./useRail',()=>({useRail:()=>({rail:fixture.rail,env:{outcome:'rail',chain:'hyperevm',rail:fixture.rail},lastSeen:null,checking:false,paused:false,setPaused:vi.fn(),recheck:vi.fn()})}));
vi.mock('./useSetupStatus',()=>({useSetupStatus:()=>({data:fixture.status,error:null}),readSetupStatus:vi.fn()}));
// Adding a network records the source wallet's packages and shows no packages screen; Approve still lists what the setup
// allows, and Settings changes packages later.
const operator='0x'+'3'.repeat(40),source='0x'+'2'.repeat(40);
const consentKey=`orbit:add-network-start:hyperevm:${source}`;
const rail=(current:string):WizardState=>({safe:null,operator,complete:false,payment_modes:['operator_pays'],tier:'free',current_stage_id:current,stages:[
 {id:'collect_inputs',label:'Your setup',status:{kind:'done'},authority:'auto'},
 {id:'operator_ready',label:'Fund your agent',status:current==='operator_ready'?{kind:'waiting',actor:'user',on:'gas'}:{kind:'done'},authority:'auto'},
 {id:'safe_deployed',label:'Create your wallet',status:{kind:'pending'},authority:'auto'},
 {id:'module_deployed',label:'Add the Orbit module',status:{kind:'pending'},authority:'auto'}]} as unknown as WizardState);
let view:ReactTestRenderer|undefined;let storage:Map<string,string>;
beforeEach(()=>{
 storage=new Map();
 vi.stubGlobal('localStorage',{getItem:(k:string)=>storage.get(k)??null,setItem:(k:string,v:string)=>{storage.set(k,v);},removeItem:(k:string)=>{storage.delete(k);}});
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
 fixture.status={recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:null} as unknown as OnboardingStatus;
});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.useRealTimers();vi.unstubAllGlobals();vi.resetAllMocks();});
function integration(run:()=>Promise<unknown>,adding:boolean,extra:Partial<WizardIntegration>={}):WizardIntegration{
 return {...extra,key:'k',readLastRun:async()=>({chain:'hyperevm',exists:false}),run:run as WizardIntegration['run'],review:()=>null,afterExecution:()=>null,
  ...(adding?{addedNetwork:'hyperevm',startConsentKey:consentKey}:{})};
}
const network={chain:'hyperevm',chain_id:999,quick_setup:true} as never;
async function mount(adding:boolean,run=vi.fn(async()=>({})),extra:Partial<WizardIntegration>={}){
 await act(async()=>{view=create(<LiveWizard chain="hyperevm" token="t" presets={{unavailable:'test'}} network={network} integration={integration(run,adding,extra)}/>);});
 for(let i=0;i<20;i++)await act(async()=>{await Promise.resolve();});
 return run;
}
const text=()=>JSON.stringify(view!.toJSON());

const required=['dialectic/starter-kit'];
const ready=()=>{fixture.rail=rail('safe_deployed');fixture.rail.stages[2].status={kind:'done'} as never;fixture.rail.current_stage_id='module_deployed';
 fixture.status={...fixture.status,batch_prerequisites:{credential_saved:true,catalog_access_available:true,required_package_ids:required,package_selection_confirmed:false,packages_ready:false}} as unknown as OnboardingStatus;};
it('records the copied packages and shows no packages screen',async()=>{
 vi.mocked(consoleCall).mockImplementation(async()=>({packages:[]}));
 ready();
 const selectPackages=vi.fn(async()=>{});
 await mount(true,undefined,{selectPackages,copiedPackages:['dialectic/starter-kit','dialectic/gas-top-up']} as Partial<WizardIntegration>);
 await vi.waitFor(()=>expect(selectPackages).toHaveBeenCalledWith(['dialectic/starter-kit','dialectic/gas-top-up']));
 expect(text()).not.toContain('Choose your packages.');
});
it('shows the packages screen when recording them fails',async()=>{
 vi.mocked(consoleCall).mockImplementation(async()=>({packages:[]}));
 ready();
 const selectPackages=vi.fn(async()=>{throw new Error('refused');});
 await mount(true,undefined,{selectPackages,copiedPackages:['dialectic/starter-kit']} as Partial<WizardIntegration>);
 await vi.waitFor(()=>expect(selectPackages).toHaveBeenCalledOnce());
 await vi.waitFor(()=>expect(text()).toContain('Choose your packages.'));
});
