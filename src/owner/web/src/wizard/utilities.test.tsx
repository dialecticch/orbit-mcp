import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {LiveWizard} from './Wizard';
import type {Stage,WizardState} from './types';
import type {WizardIntegration,LastSetupRequest} from './setupIntegration';
import type {OnboardingStatus} from '../api';

// "Change RPC" and "Add Safe API key" appear only where they can help, never on every setup screen, and a Safe API key never
// on a route that does not use Safe's service.
const fixture=vi.hoisted(()=>({rail:null as WizardState|null,status:null as OnboardingStatus|null,env:null as unknown}));
vi.mock('./useRail',()=>({useRail:()=>({rail:fixture.rail,env:fixture.env??{outcome:'rail',chain:'base',rail:fixture.rail},checking:false,settling:false,paused:false,setPaused:vi.fn(),recheck:vi.fn(),lastSeen:0})}));
vi.mock('./useSetupStatus',()=>({useSetupStatus:()=>({data:fixture.status,error:null}),readSetupStatus:vi.fn()}));
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(()=>new Promise(()=>{}))}));

const operator='0x'+'1'.repeat(40);
const stage=(id:string,kind:'pending'|'done'):Stage=>({id,label:id,authority:'auto',status:{kind}} as Stage);
let view:ReactTestRenderer|undefined;
beforeEach(()=>{
 fixture.env=null;
 fixture.rail={current_stage_id:'safe_deployed',complete:false,operator,safe:null,tier:null,first_swap:null,payment_modes:['operator_pays'],stages:[stage('operator_ready','done'),stage('safe_deployed','pending')]} as WizardState;
 fixture.status={recovery_backup:{required:true,saved_by_user:true}} as OnboardingStatus;
});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.clearAllMocks();});
async function utilities(log:LastSetupRequest&Record<string,unknown>={chain:'base',exists:false}){
 const onUtilities=vi.fn();
 const integration:WizardIntegration={key:'utilities',onUtilities,readRail:vi.fn(),readLastRun:vi.fn(async()=>log),run:vi.fn(),review:vi.fn(()=>null),afterExecution:vi.fn(()=>null)};
 await act(async()=>{view=create(<LiveWizard chain="base" token="test" presets={{unavailable:'Fixture'}} integration={integration}/>);});
 await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 const calls=onUtilities.mock.calls;return calls[calls.length-1]?.[0];
}
describe('U5: setup utilities only where relevant',()=>{
 it('offers neither on an ordinary step',async()=>{
  expect(await utilities()).toEqual({rpc:false,safeKey:false});
 });
 it('offers a new connection when the chain could not be read or a send failed',async()=>{
  fixture.env={outcome:'could_not_observe',chain:'base',why:'x',actor:'user'};
  expect((await utilities()).rpc).toBe(true);
  await act(async()=>view?.unmount());fixture.env=null;
  const failed={chain:'base',exists:true,stopped_state:'safe_deployed',broadcast:{step:'safe_deployed',state:'send_failed',tx_hash:null,detail:'x'}};
  expect((await utilities(failed)).rpc).toBe(true);
 });
 // The Safe API key is offered only when Safe's service is actually busy, never on every review.
 it('offers no Safe API key at a review while Safe’s service is answering',async()=>{
  const batch=(transport:'safe_service'|'owner_export')=>{
   fixture.rail={...fixture.rail!,current_stage_id:'batch_proposed',stages:[stage('safe_deployed','done'),stage('batch_proposed','pending')]} as WizardState;
   fixture.status={...fixture.status!,batch_prerequisites:{chain:'base',proposal_transport:transport,can_generate:true} as never};
  };
  batch('safe_service');
  expect((await utilities()).safeKey).toBe(false);
  await act(async()=>view?.unmount());
  batch('owner_export');
  expect((await utilities()).safeKey).toBe(false);
 });
});
