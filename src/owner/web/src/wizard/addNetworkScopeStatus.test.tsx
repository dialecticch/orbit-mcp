import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import {LiveWizard} from './Wizard';
import {consoleCall,type OnboardingStatus} from '../api';
import type {WizardIntegration} from './setupIntegration';
import type {WizardState} from './types';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));
type Read={data:OnboardingStatus|null;error:string|null;checking:boolean;startedAt?:number};
const fixture=vi.hoisted(()=>({read:null as unknown,rail:null as WizardState|null}));
vi.mock('./useRail',()=>({useRail:()=>({rail:fixture.rail,env:{outcome:'rail',chain:'hyperevm',rail:fixture.rail},lastSeen:null,checking:false,settling:false,paused:false,setPaused:vi.fn(),recheck:vi.fn()})}));
vi.mock('./useSetupStatus',()=>({useSetupStatus:()=>fixture.read,readSetupStatus:vi.fn()}));
// Issue 361: adding a network, right after the new wallet exists the rail reads "limits next" while the status is not yet
// read for the new scope (or was read before the carry-over proposal). That moment never shows the first-setup signing card.
const operator='0x'+'3'.repeat(40);
const rail=():WizardState=>({safe:null,operator,complete:false,payment_modes:['operator_pays'],tier:'free',current_stage_id:'mandate_signed',stages:[
 {id:'collect_inputs',label:'Your setup',status:{kind:'done'},authority:'auto'},
 {id:'operator_ready',label:'Fund your agent',status:{kind:'done'},authority:'auto'},
 {id:'safe_deployed',label:'Create your wallet',status:{kind:'done'},authority:'auto'},
 {id:'module_deployed',label:'Add the Orbit module',status:{kind:'skipped',reason:'x'}},
 {id:'mandate_signed',label:'Sign the mandate',status:{kind:'waiting',actor:'user',on:'the mandate comes next'},authority:'needs_owner_signature'},
 {id:'batch_proposed',label:'Execute the setup batch',status:{kind:'waiting',actor:'user',on:'review'},authority:'needs_owner_signature'}]} as unknown as WizardState);
const status=(mandate:Record<string,unknown>,plan:string[]=['dialectic/gas-top-up','dialectic/starter-kit'])=>({recovery_backup:{required:true,saved_by_user:true},
 batch_prerequisites:{execution_confirmed:false,setup_plan:{package_ids:plan},mandate:{required:true,drafted:false,pending_proposal:false,answers_needed:false,uncovered:true,...mandate}}}) as unknown as OnboardingStatus;
let view:ReactTestRenderer|undefined;
beforeEach(()=>{
 vi.stubGlobal('localStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>name==='propose_global_mandate'?{proposal_id:'prop-1'}:{});
 fixture.rail=rail();
});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.resetAllMocks();});
const integration=(adding:boolean):WizardIntegration=>({key:'k',readLastRun:async()=>({chain:'hyperevm',exists:false}),run:vi.fn() as WizardIntegration['run'],review:()=>null,afterExecution:()=>null,
 ...(adding?{addedNetwork:'hyperevm',startConsentKey:'orbit:add-network-start:hyperevm:src'}:{})});
const network={chain:'hyperevm',chain_id:999,quick_setup:true} as never;
const settle=async()=>{for(let i=0;i<20;i++)await act(async()=>{await Promise.resolve();});};
const render=()=><LiveWizard chain="hyperevm" token="t" presets={{unavailable:'test'}} network={network} integration={integration(true)}/>;
async function mount(read:Read|null){fixture.read=read??{data:null,error:null,checking:false};await act(async()=>{view=create(render());});await settle();}
async function feed(read:Read){fixture.read=read;await act(async()=>{view!.update(render());});await settle();}
const text=()=>JSON.stringify(view!.toJSON());
// A status without the fee top-ups package in its plan: the Fee top-ups step does not apply, so nothing else catches the screen.
const NO_GAS=['dialectic/starter-kit'];
const SIGNING='Sign your agent’s limits.',CHECKING='Checking your setup…';

it('holds on the checking screen while the status for the new scope is not read yet',async()=>{
 await mount(null);
 expect(text()).toContain(CHECKING);
 expect(text()).not.toContain(SIGNING);expect(text()).not.toContain('Review and sign');
});
it('holds when the last status read began before the carry-over proposal was sent',async()=>{
 await mount({data:status({},NO_GAS),error:null,checking:false,startedAt:Date.now()-10_000});
 expect(vi.mocked(consoleCall).mock.calls.filter(([n])=>n==='propose_global_mandate')).toHaveLength(1);
 expect(text()).toContain(CHECKING);
 expect(text()).not.toContain(SIGNING);expect(text()).not.toContain('Review and sign');
});
it('moves on to Fee top-ups once a read that began after the proposal says the limits are drafted',async()=>{
 await mount({data:status({},NO_GAS),error:null,checking:false,startedAt:Date.now()-10_000});
 await feed({data:status({pending_proposal:true,drafted:true}),error:null,checking:false,startedAt:Date.now()+5_000});
 expect(text()).toContain('Fee top-ups.');
 expect(text()).not.toContain(SIGNING);expect(text()).not.toContain(CHECKING);
});
it('shows the status error, not the signing card or an endless check, when the new read fails',async()=>{
 await mount(null);
 await feed({data:null,error:'Setup status did not answer within 30 seconds.',checking:false});
 expect(text()).toContain('Setup status could not be read.');
 expect(text()).not.toContain(SIGNING);expect(text()).not.toContain(CHECKING);
 // A failed read beside the stale answer from before the proposal says the same.
 await feed({data:status({},NO_GAS),error:'connection reset',checking:false,startedAt:Date.now()-10_000});
 expect(text()).toContain('Setup status could not be read.');
 expect(text()).not.toContain(SIGNING);
});
it('first setup (no integration) still shows the signing card for a status with nothing drafted',async()=>{
 fixture.read={data:status({uncovered:false},NO_GAS),error:null,checking:false,startedAt:Date.now()-10_000};
 await act(async()=>{view=create(<LiveWizard chain="hyperevm" token="t" presets={{unavailable:'test'}} network={network}/>);});await settle();
 expect(text()).toContain(SIGNING);
 expect(text()).not.toContain(CHECKING);
});
