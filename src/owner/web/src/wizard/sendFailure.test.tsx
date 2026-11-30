import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {LiveWizard,lastSendFailure} from './Wizard';
import type {Stage,WizardState} from './types';
import type {WizardIntegration,LastSetupRequest} from './setupIntegration';
import type {OnboardingStatus} from '../api';

const fixture=vi.hoisted(()=>({rail:null as WizardState|null,status:null as OnboardingStatus|null}));
vi.mock('./useRail',()=>({useRail:()=>({rail:fixture.rail,env:{outcome:'rail',chain:'base',rail:fixture.rail},checking:false,paused:false,setPaused:vi.fn(),recheck:vi.fn(),lastSeen:0})}));
vi.mock('./useSetupStatus',()=>({useSetupStatus:()=>({data:fixture.status,error:null}),readSetupStatus:vi.fn()}));
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(()=>new Promise(()=>{}))}));

const operator='0x'+'1'.repeat(40);
const deploy:Stage={id:'safe_deployed',label:'Deploy Safe',authority:'auto',status:{kind:'pending'}};
// The executor's own typed record of a send the RPC refused (eth_feeHistory).
const failed={chain:'base',exists:true,stopped:'safe_deployed did not land — the chain has nothing at the predicted address. The send itself failed: server returned an error response: error code -32601: eth_feeHistory not supported',stopped_state:'safe_deployed',broadcast:{step:'safe_deployed',state:'send_failed' as const,tx_hash:null,detail:'eth_feeHistory not supported'}};
let view:ReactTestRenderer|undefined;
beforeEach(()=>{
 fixture.rail={current_stage_id:'safe_deployed',complete:false,operator,safe:null,tier:null,first_swap:null,payment_modes:['operator_pays'],stages:[{id:'operator_ready',label:'Wallet',authority:'auto',status:{kind:'done'}},deploy]} as WizardState;
 fixture.status={recovery_backup:{required:true,saved_by_user:true}} as OnboardingStatus;
});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.clearAllMocks();});
async function mount(log:LastSetupRequest&Record<string,unknown>,run=vi.fn(async()=>({})),readRail=vi.fn(async()=>({outcome:'rail',chain:'base',rail:fixture.rail} as never)),readLastRun=vi.fn(async()=>log)){
 const integration:WizardIntegration={key:'send-failure',readRail,readLastRun,run,review:vi.fn(()=>null),afterExecution:vi.fn(()=>null)};
 await act(async()=>{view=create(<LiveWizard chain="base" token="test" presets={{unavailable:'Fixture'}} integration={integration}/>);});
 await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 return {integration,run,readRail,readLastRun,text:JSON.stringify(view!.toJSON()),buttons:view!.root.findAllByType('button').map(b=>b.children.join(''))};
}
const texts=()=>JSON.stringify(view!.toJSON());
const labels=()=>view!.root.findAllByType('button').map(b=>b.children.join(''));
const press=async(label:string)=>{await act(async()=>{await view!.root.findAllByType('button').find(b=>b.children.join('')===label)!.props.onClick();await new Promise(r=>setTimeout(r,0));});};
describe('U1: a failed setup send is never silent',()=>{
 it('reads the failure only from the typed broadcast record for this step',()=>{
  expect(lastSendFailure(failed,'safe_deployed')).toBe('send_failed');
  expect(lastSendFailure(failed,'module_deployed')).toBeNull();
  expect(lastSendFailure({...failed,broadcast:{...failed.broadcast,state:'unconfirmed'}},'safe_deployed')).toBeNull();
  expect(lastSendFailure({...failed,broadcast:{...failed.broadcast,state:'reverted'}},'safe_deployed')).toBe('reverted');
  expect(lastSendFailure(null,'safe_deployed')).toBeNull();
 });
 // A failed send may still have been accepted by the network, so the screen never claims nothing changed and never re-sends at once.
 it('says the step may not have gone through, checks first, and only then offers Try again',async()=>{
  const {text,buttons,run,readLastRun}=await mount({...failed,send_pending:false});
  expect(text).toContain('The last step may not have gone through.');
  expect(text).toContain('Check before trying again.');
  expect(text).not.toContain('nothing changed');
  expect(text).not.toContain('Ready to continue setup.');
  for(const technical of ['eth_feeHistory','-32601','did not land','send itself failed'])expect(text).not.toContain(technical);
  expect(buttons).toContain('Check again');
  expect(buttons).not.toContain('Try again');
  expect(buttons).not.toContain('Continue setup');
  const reads=readLastRun.mock.calls.length;
  await press('Check again');
  expect(readLastRun.mock.calls.length).toBeGreaterThan(reads);
  expect(run).not.toHaveBeenCalled();
  // The chain still shows the step absent and the record still says the send failed.
  expect(texts()).toContain('It didn’t go through, so nothing changed.');
  expect(labels()).toContain('Try again');
  await press('Try again');
  expect(run).toHaveBeenCalledOnce();
 });
 // A send the network accepted but has not mined yet is pending, not absent: no "nothing changed" and no Try again.
 it('treats a send still in the mempool as pending, never absent',async()=>{
  const {run}=await mount({...failed,send_pending:true});
  await press('Check again');
  expect(texts()).toContain('The last step may still be on its way.');
  expect(texts()).not.toContain('nothing changed');
  expect(labels()).not.toContain('Try again');
  expect(labels()).toContain('Check again');
  expect(run).not.toHaveBeenCalled();
 });
 // An unreadable pending check (a read error or its timeout, `send_pending: null`) proves nothing: never "absent", never Try again.
 it.each([null,undefined])('treats an unreadable pending check (%s) as a check that did not finish',async pending=>{
  const {run}=await mount({...failed,send_pending:pending});
  await press('Check again');
  expect(texts()).toContain('The check didn’t finish. Check again in a moment.');
  expect(texts()).not.toContain('nothing changed');
  expect(labels()).not.toContain('Try again');
  expect(labels()).toContain('Check again');
  expect(run).not.toHaveBeenCalled();
 });
 it('never offers Try again when the check finds the step landed',async()=>{
  const landed={...fixture.rail!,current_stage_id:'module_deployed',stages:[...fixture.rail!.stages.slice(0,1),{...deploy,status:{kind:'done'}},{id:'module_deployed',label:'Module',authority:'auto',status:{kind:'pending'}}]} as WizardState;
  const {run}=await mount(failed,undefined,vi.fn(async()=>({outcome:'rail',chain:'base',rail:landed} as never)));
  await press('Check again');
  expect(labels()).not.toContain('Try again');
  expect(texts()).not.toContain('It didn’t go through');
  expect(run).not.toHaveBeenCalled();
 });
 it('a reverted send is definite and may be tried again directly',async()=>{
  const {text,buttons}=await mount({...failed,broadcast:{...failed.broadcast,state:'reverted'}});
  expect(text).toContain('The network turned it down, so nothing changed.');
  expect(buttons).toContain('Try again');
 });
 it('a clean stop still offers Continue setup',async()=>{
  const {text,buttons}=await mount({chain:'base',exists:false});
  // At the create step the gas has arrived and the offer is "Start Orbit setup".
  expect(text).toContain('Your agent’s wallet is funded.');
  expect(buttons).toContain('Start Orbit setup');
 });
});
