import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {LiveWizard} from './Wizard';
import {stopStage,typedStopCleared} from './envelope';
import type {WizardState} from './types';
import type {WizardIntegration} from './setupIntegration';
import type {OnboardingStatus} from '../api';

// After a typed refusal the page keeps the stop card through the status updates that follow the run, and never runs the
// refused step again by itself: not while mounted, and not after the page is left and opened again.
const fixture=vi.hoisted(()=>({rail:null as WizardState|null,status:null as OnboardingStatus|null}));
vi.mock('./useRail',()=>({useRail:()=>({rail:fixture.rail,env:{outcome:'rail',chain:'base',rail:fixture.rail},checking:false,paused:false,setPaused:vi.fn(),recheck:vi.fn(),lastSeen:0})}));
vi.mock('./useSetupStatus',()=>({useSetupStatus:()=>({data:fixture.status,error:null}),readSetupStatus:vi.fn()}));
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(()=>new Promise(()=>{}))}));

const operator='0x'+'1'.repeat(40);
const CORRIDOR=`orbit:setup-corridor:base:${operator}`;
type Kind='done'|'pending';
const rail=(current:string,kinds:Record<string,Kind>,complete=false)=>({current_stage_id:current,complete,operator,safe:null,tier:null,first_swap:null,payment_modes:['operator_pays'],
 stages:['operator_ready','safe_deployed','module_deployed','proposer_set','ownership_transferred'].map(id=>({id,label:id,authority:'auto',status:{kind:kinds[id]??'pending'}}))} as unknown as WizardState);
const store=new Map<string,string>();
let view:ReactTestRenderer|undefined;
let element:JSX.Element;
beforeEach(()=>{
 store.clear();
 vi.stubGlobal('sessionStorage',{getItem:(k:string)=>store.get(k)??null,setItem:(k:string,v:string)=>void store.set(k,v),removeItem:(k:string)=>void store.delete(k)});
 // The setup click is remembered in this browser per network and operator wallet.
 vi.stubGlobal('localStorage',{getItem:(k:string)=>store.get(k)??null,setItem:(k:string,v:string)=>void store.set(k,v),removeItem:(k:string)=>void store.delete(k)});
 fixture.status={recovery_backup:{required:true,saved_by_user:true}} as OnboardingStatus;
});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.clearAllMocks();});
const settle=()=>act(async()=>{await new Promise(r=>setTimeout(r,0));});
async function mount(run:WizardIntegration['run'],lastRun:Record<string,unknown>={chain:'base',exists:false},extra:Partial<WizardIntegration>={}){
 const integration:WizardIntegration={key:'typed-stop',readRail:vi.fn(async()=>({outcome:'rail',chain:'base',rail:fixture.rail} as never)),readLastRun:vi.fn(async()=>lastRun as never),run,review:vi.fn(()=>null),afterExecution:vi.fn(()=>null),...extra};
 element=<LiveWizard chain="base" token="test" presets={{unavailable:'Fixture'}} integration={integration}/>;
 await act(async()=>{view=create(element);});
 await settle();
}
const poll=async(next:WizardState)=>{fixture.rail=next;await act(async()=>{view!.update(<LiveWizard {...element.props}/>);});await settle();};
const text=()=>JSON.stringify(view!.toJSON());
const labels=()=>view!.root.findAllByType('button').map(b=>b.children.join(''));
const press=async(label:string)=>{await act(async()=>{await view!.root.findAllByType('button').find(b=>b.children.join('')===label)!.props.onClick();});await settle();};

describe('a typed stop card',()=>{
 it('stays through the status updates after the run and clears once the stopped step reads done',async()=>{
  fixture.rail=rail('safe_deployed',{operator_ready:'done'});
  const run=vi.fn(async()=>({stopped:'…',stopped_code:'module_deployment_disabled',reached:'operator_ready',stopped_state:'safe_deployed'}));
  await mount(run);
  await press('Start Orbit setup'); // the create step's own button
  expect(run).toHaveBeenCalledOnce();
  expect(text()).toContain('New wallets can’t be set up on Base right now.');
  // the run's own recheck and the next polls: same stage, new rail objects
  await poll(rail('safe_deployed',{operator_ready:'done'}));
  await poll(rail('safe_deployed',{operator_ready:'done'}));
  expect(text()).toContain('New wallets can’t be set up on Base right now.');
  expect(labels()).toContain('Try again');
  // The status reads the stopped step done
  await poll(rail('module_deployed',{operator_ready:'done',safe_deployed:'done'}));
  expect(text()).not.toContain('New wallets can’t be set up');
  expect(run).toHaveBeenCalledOnce();
 });

 it('never runs a refused corridor step again by itself, across updates or a remount',async()=>{
  fixture.rail=rail('proposer_set',{operator_ready:'done',safe_deployed:'done',module_deployed:'done'});
  store.set(CORRIDOR,'yes'); // the user's earlier Continue setup
  const run=vi.fn(async()=>({stopped:'…',stopped_code:'setup_stopped',reached:'module_deployed',stopped_state:'proposer_set'}));
  await mount(run);
  expect(run).toHaveBeenCalledOnce(); // the corridor, on the user's consent
  expect(text()).toContain('Setup stopped before finishing.');
  await poll(rail('proposer_set',{operator_ready:'done',safe_deployed:'done',module_deployed:'done'}));
  await act(async()=>view!.unmount());
  await act(async()=>{view=create(<LiveWizard {...element.props}/>);});
  await settle();
  await poll(rail('proposer_set',{operator_ready:'done',safe_deployed:'done',module_deployed:'done'}));
  expect(run).toHaveBeenCalledOnce();
  expect(labels()).toContain('Continue setup');
 });

 it('keeps "can’t reach" up, and runs nothing, while the network still does not answer (review 12, Minor 3)',async()=>{
  fixture.rail=rail('proposer_set',{operator_ready:'done',safe_deployed:'done',module_deployed:'done'});
  store.set(CORRIDOR,'yes');
  const run=vi.fn(async()=>{throw Object.assign(new Error('unreachable'),{data:{code:'rpc_unreachable'}});});
  await mount(run);
  expect(run).toHaveBeenCalledOnce();
  expect(text()).toContain('Orbit can’t reach Base right now');
  // an agent finishes the step elsewhere; the connection is still down
  await poll(rail('ownership_transferred',{operator_ready:'done',safe_deployed:'done',module_deployed:'done',proposer_set:'done'}));
  await poll(rail('ownership_transferred',{operator_ready:'done',safe_deployed:'done',module_deployed:'done',proposer_set:'done'}));
  expect(text()).toContain('Orbit can’t reach Base right now');
  expect(run).toHaveBeenCalledOnce();
 });

 it('shows the same stop after a reload, never "Ready to continue setup." (P-RC2-2)',async()=>{
  fixture.rail=rail('safe_deployed',{operator_ready:'done'});
  const run=vi.fn(async()=>({}));
  await mount(run,{chain:'base',exists:true,reached:'operator_ready',complete:false,stopped:'…',stopped_state:'safe_deployed',stopped_code:'module_deployment_disabled',lines:[],at_unix:1});
  expect(text()).toContain('New wallets can’t be set up on Base right now.');
  expect(text()).toContain('Setup can’t continue right now.');
  expect(text()).not.toContain('Ready to continue setup.');
  expect(labels()).toContain('Try again');
  expect(run).not.toHaveBeenCalled();
  // the stopped step reads done: the saved stop no longer applies
  await poll(rail('module_deployed',{operator_ready:'done',safe_deployed:'done'}));
  expect(text()).not.toContain('New wallets can’t be set up');
 });

 it('holds a stop whose named step already reads done when it stops (review 13)',async()=>{
  fixture.rail=rail('safe_deployed',{operator_ready:'done'});
  const run=vi.fn(async()=>({stopped:'…',stopped_code:'setup_stopped',reached:'collect_inputs',stopped_state:'operator_ready'}));
  await mount(run);
  await press('Start Orbit setup');
  await poll(rail('safe_deployed',{operator_ready:'done'}));
  expect(text()).toContain('Setup stopped before finishing.');
 });

 it('shows the stop on a setup screen of its own, like the proposer screen (review 12, Minor 4)',async()=>{
  fixture.rail=rail('proposer_set',{operator_ready:'done',safe_deployed:'done',module_deployed:'done'});
  await mount(vi.fn(async()=>({})),{chain:'base',exists:true,reached:'module_deployed',complete:false,stopped:'…',stopped_state:'proposer_set',stopped_code:'setup_stopped',lines:[],at_unix:1},{proposer:()=><p>Proposer screen</p>});
  await act(async()=>{await new Promise(r=>setTimeout(r,1100));});
  expect(text()).toContain('Proposer screen');
  expect(text()).toContain('Setup stopped before finishing. Your agent can see why.');
  expect(labels()).toContain('Try again');
 });

 const corridorRail=()=>rail('proposer_set',{operator_ready:'done',safe_deployed:'done',module_deployed:'done'});
 const agentStop={chain:'base',exists:true,reached:'module_deployed',complete:false,stopped:'…',stopped_state:'proposer_set',stopped_code:'setup_stopped',lines:[],at_unix:1};

 it('runs nothing and claims nothing until the saved stop has been read, then takes back the consent (rc.3 review 1, Important 1)',async()=>{
  fixture.rail=corridorRail();
  store.set(CORRIDOR,'yes'); // the user's Continue setup; the stop came from the agent
  let answer:(v:unknown)=>void=()=>{};
  const slow=vi.fn(()=>new Promise(r=>{answer=r;}));
  const run=vi.fn(async()=>({}));
  await mount(run,undefined,{readLastRun:slow as never});
  expect(run).not.toHaveBeenCalled();
  expect(text()).not.toContain('Ready to continue setup.');
  await act(async()=>{answer(agentStop);});
  await settle();
  expect(text()).toContain('Setup stopped before finishing.');
  expect(run).not.toHaveBeenCalled();
  expect(store.has(CORRIDOR)).toBe(false);
  await poll(corridorRail());
  expect(run).not.toHaveBeenCalled();
 });

 it('offers one button under the stop: Try again, not also Continue setup (rc.3 review 1, Minor 4)',async()=>{
  fixture.rail=corridorRail();
  await mount(vi.fn(async()=>({})),agentStop);
  expect(labels()).toContain('Try again');
  expect(labels()).not.toContain('Continue setup');
 });

 it('drops the saved stop when a new run starts, even if the next read fails (rc.3 review 1, Minor 5)',async()=>{
  fixture.rail=corridorRail();
  let reads=0;
  const read=vi.fn(async()=>{reads++;if(reads>1)throw new Error('down');return agentStop;});
  await mount(vi.fn(async()=>({})),undefined,{readLastRun:read as never});
  expect(text()).toContain('Setup stopped before finishing.');
  await press('Try again');
  expect(text()).not.toContain('Setup stopped before finishing.');
 });

 it('after a reload, holds a stop whose step was already done when it stopped (rc.3 review 1, Minor 1)',async()=>{
  const r=corridorRail();
  fixture.rail={...r,stages:[{id:'collect_inputs',label:'collect_inputs',authority:'auto',status:{kind:'done'}},...r.stages]} as WizardState;
  await mount(vi.fn(async()=>({})),{...agentStop,reached:'collect_inputs',stopped_state:'collect_inputs'});
  expect(text()).toContain('Setup stopped before finishing.');
  expect(text()).not.toContain('Ready to continue setup.');
 });

 it('says plainly when the last run cannot be read, and still runs nothing by itself (rc.3 review 2, Minor A)',async()=>{
  fixture.rail=rail('safe_deployed',{operator_ready:'done'});
  store.set(CORRIDOR,'yes');
  const run=vi.fn(async()=>({}));
  await mount(run,undefined,{readLastRun:vi.fn(async()=>{throw new Error('503');}) as never});
  expect(text()).toContain('Orbit couldn’t read your last setup run. Continue setup when you’re ready.');
  expect(text()).not.toContain('Checking your setup…');
  expect(labels()).toContain('Start Orbit setup');
  expect(run).not.toHaveBeenCalled();
 });

 it('names the step from the run, and holds when the run names none',()=>{
  const r=rail('safe_deployed',{operator_ready:'done'});
  expect(stopStage({stopped_state:'proposer_set',reached:'collect_inputs'},r)).toBe('proposer_set');
  expect(stopStage({reached:'operator_ready'},r)).toBe('safe_deployed');
  expect(stopStage({},r)).toBeNull();
  expect(typedStopCleared(null,r)).toBe(false);
  expect(typedStopCleared(null,{...r,complete:true})).toBe(true);
 });
});

// The setup consent is remembered per network and operator wallet, but only the user's own click records it, and finishing setup clears it.
describe('the remembered setup click',()=>{
 it('is recorded by the owner’s click',async()=>{
  fixture.rail=rail('safe_deployed',{operator_ready:'done'});
  await mount(vi.fn(async()=>({})));
  expect(store.has(CORRIDOR)).toBe(false);
  await press('Start Orbit setup');
  expect(store.get(CORRIDOR)).toBe('yes');
 });
 it('is cleared once setup is complete',async()=>{
  store.set(CORRIDOR,'yes');
  fixture.rail=rail('ownership_transferred',{operator_ready:'done',safe_deployed:'done',module_deployed:'done',proposer_set:'done',ownership_transferred:'done'},true);
  await mount(vi.fn(async()=>({})));
  expect(store.has(CORRIDOR)).toBe(false);
 });
 it('is never stored under a key without an operator',async()=>{
  fixture.rail={...rail('safe_deployed',{operator_ready:'done'}),operator:null} as unknown as WizardState;
  await mount(vi.fn(async()=>({})));
  for(const label of labels())if(/Start Orbit setup|Continue setup/.test(label))await press(label);
  expect([...store.keys()].filter(k=>k.startsWith('orbit:setup-corridor:'))).toEqual([]);
 });
});
