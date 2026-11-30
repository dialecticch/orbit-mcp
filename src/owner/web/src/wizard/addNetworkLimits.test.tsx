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
// Adding a network under signed limits never asks for the limits again. The page drafts the same limits plus the new
// wallet; the owner signs that draft on Approve.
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
function integration(run:()=>Promise<unknown>,adding:boolean):WizardIntegration{
 return {key:'k',readLastRun:async()=>({chain:'hyperevm',exists:false}),run:run as WizardIntegration['run'],review:()=>null,afterExecution:()=>null,
  ...(adding?{addedNetwork:'hyperevm',startConsentKey:consentKey}:{})};
}
const network={chain:'hyperevm',chain_id:999,quick_setup:true} as never;
async function mount(adding:boolean,run=vi.fn(async()=>({}))){
 await act(async()=>{view=create(<LiveWizard chain="hyperevm" token="t" presets={{unavailable:'test'}} network={network} integration={integration(run,adding)}/>);});
 for(let i=0;i<20;i++)await act(async()=>{await Promise.resolve();});
 return run;
}
const text=()=>JSON.stringify(view!.toJSON());

const proposes=()=>vi.mocked(consoleCall).mock.calls.filter(([name])=>name==='propose_global_mandate');
const withMandate=(mandate:Record<string,unknown>)=>{fixture.rail=rail('safe_deployed');fixture.status={...fixture.status,batch_prerequisites:{mandate:{required:true,drafted:false,pending_proposal:false,answers_needed:false,...mandate}}} as unknown as OnboardingStatus;};

it('drafts the same limits plus the new wallet when Orbit says it isn’t covered',async()=>{
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>name==='propose_global_mandate'?{generated:true,kind:'coverage_revision',carried_over:true,proposal_id:'prop-carry',added_safes:[]}:{});
 withMandate({uncovered:true});
 await mount(true);
 expect(proposes()).toEqual([['propose_global_mandate',{carry_over:true}]]);
 expect(storage.get('orbit:setup-limits-proposal')).toBe('prop-carry');
});
it('drafts nothing when a draft is already waiting, or the wallet is covered',async()=>{
 vi.mocked(consoleCall).mockImplementation(async()=>({}));
 withMandate({uncovered:true,pending_proposal:true});
 await mount(true);
 expect(proposes()).toHaveLength(0);
 await act(async()=>view?.unmount());
 withMandate({uncovered:false});
 await mount(true);
 expect(proposes()).toHaveLength(0);
});
it('asks once, and says nothing when Orbit finds nothing to carry over',async()=>{
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>{if(name==='propose_global_mandate')throw Object.assign(new Error('There is nothing to carry over.'),{data:{code:'nothing_uncovered',retry:false}});return {};});
 withMandate({uncovered:true});
 await mount(true);
 for(let i=0;i<10;i++)await act(async()=>{await Promise.resolve();});
 expect(proposes()).toHaveLength(1);
 expect(text()).not.toContain('nothing to carry over');
});
// Orbit reports the add-network coverage on the status's add_chain record, also before the new wallet exists.
it('drafts the carry-over from the add-network record before the wallet exists',async()=>{
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>name==='propose_global_mandate'?{proposal_id:'prop-early'}:{});
 fixture.rail=rail('operator_ready');
 fixture.status={...fixture.status,batch_prerequisites:null,add_chain:{mandate:{active:true,uncovered:true}}} as unknown as OnboardingStatus;
 await mount(true);
 expect(proposes()).toEqual([['propose_global_mandate',{carry_over:true}]]);
 expect(storage.get('orbit:setup-limits-proposal')).toBe('prop-early');
});
// A temporary error is asked again (bounded); the carried draft is marked, so Approve only says "your limits stay the same"
// for that draft.
it('asks again after a temporary error, and marks the carried draft',async()=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout']});
 let n=0;
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>{if(name!=='propose_global_mandate')return {};if(++n===1)throw new Error('connection reset');return {proposal_id:'prop-2'};});
 withMandate({uncovered:true});
 await mount(true);
 expect(proposes()).toHaveLength(1);
 await act(async()=>{vi.advanceTimersByTime(15_000);});
 for(let i=0;i<10;i++)await act(async()=>{await Promise.resolve();});
 expect(proposes()).toHaveLength(2);
 expect(storage.get('orbit:setup-limits-carried')).toBe('prop-2');
});
// Other limits already waiting stop the carry-over; temporary errors are asked at most three times; the
// owner's Check again asks again from the start.
it('stops when other limits are already waiting',async()=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout']});
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>{if(name==='propose_global_mandate')throw Object.assign(new Error('pending'),{data:{code:'proposal_pending',retry:false}});return {};});
 withMandate({uncovered:true});
 await mount(true);
 await act(async()=>{vi.advanceTimersByTime(60_000);});
 for(let i=0;i<10;i++)await act(async()=>{await Promise.resolve();});
 expect(proposes()).toHaveLength(1);
});
it('asks at most three times after temporary errors',async()=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout']});
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>{if(name==='propose_global_mandate')throw new Error('connection reset');return {};});
 withMandate({uncovered:true});
 await mount(true);
 for(let k=0;k<6;k++){await act(async()=>{vi.advanceTimersByTime(15_000);});for(let i=0;i<10;i++)await act(async()=>{await Promise.resolve();});}
 expect(proposes()).toHaveLength(3);
});
