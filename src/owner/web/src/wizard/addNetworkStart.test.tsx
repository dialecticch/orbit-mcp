import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import {LiveWizard} from './Wizard';
import {consoleCall,type OnboardingStatus} from '../api';
import type {WizardIntegration} from './setupIntegration';
import type {WizardState} from './types';
import {PLAN_RUN_EVERY_MS} from './SetupFunding';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));
const fixture=vi.hoisted(()=>({status:null as OnboardingStatus|null,rail:null as WizardState|null,doubted:false}));
vi.mock('./useRail',()=>({useRail:()=>({rail:fixture.rail,env:{outcome:'rail',chain:'hyperevm',rail:fixture.rail},lastSeen:null,doubted:fixture.doubted,checking:false,paused:false,setPaused:vi.fn(),recheck:vi.fn()})}));
vi.mock('./useSetupStatus',()=>({useSetupStatus:()=>({data:fixture.status,error:null}),readSetupStatus:vi.fn()}));
// On an add-network journey, an approved spending plan pays the new agent wallet's gas (no funding
// screen while it does), and the Add click is the go-ahead, so the wallet is created without a second click.
const operator='0x'+'3'.repeat(40),source='0x'+'2'.repeat(40),digest='0x'+'a'.repeat(64);
const consentKey=`orbit:add-network-start:hyperevm:${source}`,corridorKey=`orbit:setup-corridor:hyperevm:${operator}`;
const rail=(current:string):WizardState=>({safe:null,operator,complete:false,payment_modes:['operator_pays'],tier:'free',current_stage_id:current,stages:[
 {id:'collect_inputs',label:'Your setup',status:{kind:'done'},authority:'auto'},
 {id:'operator_ready',label:'Fund your agent',status:current==='operator_ready'?{kind:'waiting',actor:'user',on:'gas'}:{kind:'done'},authority:'auto'},
 {id:'safe_deployed',label:'Create your wallet',status:{kind:'pending'},authority:'auto'},
 {id:'module_deployed',label:'Add the Orbit module',status:{kind:'pending'},authority:'auto'}]} as unknown as WizardState);
const activePlan={digest,status:'active',approved:true,expires_at:4102444800,note:'',networks:[{chain:'hyperevm',name:'HyperEVM',lines:[{id:'gas-hyperevm',kind:'gas_route',words:'Gas for HyperEVM.',state:{state:'waiting'}}]}]};
let view:ReactTestRenderer|undefined;let storage:Map<string,string>;
beforeEach(()=>{
 storage=new Map();
 vi.stubGlobal('localStorage',{getItem:(k:string)=>storage.get(k)??null,setItem:(k:string,v:string)=>{storage.set(k,v);},removeItem:(k:string)=>{storage.delete(k);}});
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
 fixture.doubted=false;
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
const runs=()=>vi.mocked(consoleCall).mock.calls.filter(([name])=>name==='run_funding_plan').length;
it('adding a network: an approved plan paying this network keeps the running list and runs the plan',async()=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval']});
 fixture.rail=rail('operator_ready');
 vi.mocked(consoleCall).mockImplementation(async(name:string,args?:unknown)=>{
  if(name==='get_funding_plan'){expect(args).toEqual({});return activePlan;}
  if(name==='run_funding_plan')return activePlan;
  throw new Error('Unexpected '+name);
 });
 await mount(true);
 expect(text()).not.toContain('Fund your agent.');
 expect(text()).toContain('Nothing for you to do. Keep this page open; each step finishes on its own.');
 expect(runs()).toBe(1);
 await act(async()=>{vi.advanceTimersByTime(PLAN_RUN_EVERY_MS);});
 for(let i=0;i<20;i++)await act(async()=>{await Promise.resolve();});
 expect(runs()).toBe(2);
});

it('adding a network: a failed plan line falls back to the funding screen with one note',async()=>{
 fixture.rail=rail('operator_ready');
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>{
  if(name==='get_funding_plan')return activePlan;
  if(name==='run_funding_plan')return {...activePlan,networks:[{...activePlan.networks[0],lines:[{...activePlan.networks[0].lines[0],state:{state:'failed'}}]}]};
  if(name==='end_plan_gas_transfer')return {state:'ended'};
  if(name==='get_onboarding_status')return {};
  throw new Error('Unexpected '+name);
 });
 await mount(true);
 expect(text()).toContain('Fund your agent.');
 expect(text()).toContain('Your spending plan couldn’t move the network fees. Send them yourself below.');
});

// The step bar never goes back: while Orbit still finds out who pays the network fees, the step is Fund, not Create.
it('adding a network: the step bar says Fund while the plan is read, and stays there when the plan can’t pay',async()=>{
 fixture.rail=rail('operator_ready');
 const phase=()=>view!.root.findByProps({'aria-label':'Setup phase'}).props['data-phase-at'];
 let answer:(plan:unknown)=>void=()=>{};
 vi.mocked(consoleCall).mockImplementation((async(name:string)=>{
  if(name==='get_funding_plan')return new Promise(r=>{answer=r;});
  if(name==='end_plan_gas_transfer')return {state:'ended'};
  if(name==='get_onboarding_status')return {};
  throw new Error('Unexpected '+name);
 }) as never);
 await mount(true);
 expect(text()).toContain('Setting up HyperEVM.');
 expect(phase()).toBe('Fund');
 await act(async()=>{answer({...activePlan,networks:[]});});
 for(let i=0;i<20;i++)await act(async()=>{await Promise.resolve();});
 expect(text()).toContain('Fund your agent.');
 expect(phase()).toBe('Fund');
});

// Orbit sets up the first wallet on Base only, and never sends network fees there.
it('first setup never reads a spending plan at the funding step',async()=>{
 fixture.rail=rail('operator_ready');
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>{if(name==='get_onboarding_status')return {};throw new Error('Unexpected '+name);});
 await act(async()=>{view=create(<LiveWizard chain="base" token="t" presets={{unavailable:'test'}} network={{chain:'base',chain_id:8453,quick_setup:true} as never} integration={integration(async()=>({}),false)}/>);});for(let i=0;i<20;i++)await act(async()=>{await Promise.resolve();});
 expect(text()).toContain('Fund your agent.');
 expect(vi.mocked(consoleCall).mock.calls.some(([name])=>name==='get_funding_plan'||name==='run_funding_plan'||name==='end_plan_gas_transfer')).toBe(false);
});

it('the Add click starts the wallet without a second click, once',async()=>{
 fixture.rail=rail('safe_deployed');storage.set(consentKey,'yes');
 vi.mocked(consoleCall).mockRejectedValue(new Error('not needed'));
 const run=await mount(true);
 expect(run).toHaveBeenCalledOnce();
 expect(storage.get(corridorKey)).toBe('yes');
 expect(storage.has(consentKey)).toBe(false);
});

it('first setup still waits for Start Orbit setup',async()=>{
 fixture.rail=rail('safe_deployed');storage.set(consentKey,'yes');
 vi.mocked(consoleCall).mockRejectedValue(new Error('not needed'));
 const run=await mount(false);
 expect(run).not.toHaveBeenCalled();
 expect(storage.has(corridorKey)).toBe(false);
 expect(view!.root.findAllByType('button').some(b=>b.children.join('')==='Start Orbit setup')).toBe(true);
});

// Orbit runs a first setup only with the owner's go-ahead (owner_started). Every run the owner started, by the
// Start click or the stored go-ahead, says so.
it('a run the owner started says so to Orbit',async()=>{
 fixture.rail=rail('safe_deployed');
 const run=await mount(false);
 const start=view!.root.findAllByType('button').find(b=>b.children.join('')==='Start Orbit setup')!;
 await act(async()=>{start.props.onClick();});
 for(let i=0;i<6;i++)await act(async()=>{await Promise.resolve();});
 expect(run).toHaveBeenCalledWith(expect.objectContaining({owner_started:true}));
});

// The self-send screen only after the plan refused or failed. Gas already sent keeps the list up; a
// plan that can't be read keeps the list up and reads again; a busy plan keeps going.
const withLine=(state:string)=>({...activePlan,networks:[{...activePlan.networks[0],lines:[{...activePlan.networks[0].lines[0],state:{state}}]}]});
it('adding a network: gas the plan already sent never falls back to sending it yourself',async()=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval']});
 fixture.rail=rail('operator_ready');
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>{
  if(name==='get_funding_plan')return activePlan;
  if(name==='run_funding_plan')return withLine('sent');
  return {};
 });
 await mount(true);
 for(let i=0;i<12;i++){await act(async()=>{vi.advanceTimersByTime(PLAN_RUN_EVERY_MS);});for(let j=0;j<6;j++)await act(async()=>{await Promise.resolve();});}
 expect(text()).not.toContain('Fund your agent.');
 expect(text()).not.toContain('Send it yourself below.');
});
it('adding a network: a plan that can’t be read keeps the list up and reads again',async()=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval']});
 fixture.rail=rail('operator_ready');
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>{if(name==='get_funding_plan')throw new Error('connection reset');return {};});
 await mount(true);
 expect(text()).not.toContain('Fund your agent.');
 const reads=()=>vi.mocked(consoleCall).mock.calls.filter(([n])=>n==='get_funding_plan').length;
 const before=reads();
 await act(async()=>{vi.advanceTimersByTime(PLAN_RUN_EVERY_MS);});
 for(let j=0;j<6;j++)await act(async()=>{await Promise.resolve();});
 expect(reads()).toBeGreaterThan(before);
});
// Orbit answers that it can't work the plan out right now (the fee for moving network fees can't be priced). That is
// waited out once, then the owner gets the send-it-yourself step with a line saying why; never an endless wait.
it('adding a network: a plan Orbit can’t work out falls back to sending the fees yourself after a short wait',async()=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval']});
 fixture.rail=rail('operator_ready');
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>{
  if(name==='get_funding_plan')throw Object.assign(new Error('Orbit couldn’t price the gas for HyperEVM right now. Try again in a moment.'),{status:400,body:{data:{code:'gas_price_unavailable',retry:true}}});
  if(name==='end_plan_gas_transfer')return {state:'ended'};
  return {};
 });
 // The regular status names the network's fees, so it says who sends them.
 fixture.status={...fixture.status,operator_funding:{chain:'hyperevm',gas_route_offer:{by_hand:true}}} as unknown as OnboardingStatus;
 await mount(true);
 expect(text()).toContain('Nothing for you to do.');
 expect(text()).not.toContain('Fund your agent.');
 await act(async()=>{vi.advanceTimersByTime(PLAN_RUN_EVERY_MS);});
 for(let j=0;j<20;j++)await act(async()=>{await Promise.resolve();});
 expect(text()).toContain('Fund your agent.');
 expect(text()).toContain('Orbit couldn’t work out how to move your agent’s network fees just now, so nothing was moved. Send them yourself below.');
 expect(text()).not.toContain('Nothing for you to do.');
 for(const w of ['gas_price_unavailable','price the gas'])expect(text()).not.toContain(w);
 // The plan is not read again once the owner has the step.
 const reads=vi.mocked(consoleCall).mock.calls.filter(([n])=>n==='get_funding_plan').length;
 for(let k=0;k<3;k++){await act(async()=>{vi.advanceTimersByTime(PLAN_RUN_EVERY_MS);});for(let j=0;j<6;j++)await act(async()=>{await Promise.resolve();});}
 expect(vi.mocked(consoleCall).mock.calls.filter(([n])=>n==='get_funding_plan').length).toBe(reads);
});
it('adding a network: a busy plan keeps the list up',async()=>{
 fixture.rail=rail('operator_ready');
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>{
  if(name==='get_funding_plan')return activePlan;
  if(name==='run_funding_plan')throw Object.assign(new Error('Busy.'),{body:{data:{code:'plan_busy',retry:true}}});
  return {};
 });
 await mount(true);
 expect(text()).not.toContain('Fund your agent.');
});
// Waiting on gas that was sent, or on a plan that can't be read, never says "Nothing for you to do"
// forever: after 10 minutes the page says it's taking longer and offers Check again.
it.each([['sent gas',()=>withLine('sent')],['an unreadable plan',null]] as const)('adding a network: a long wait on %s says so after ten minutes',async(_,reply)=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval','Date']});
 fixture.rail=rail('operator_ready');
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>{
  if(name==='get_funding_plan'){if(!reply)throw new Error('connection reset');return activePlan;}
  if(name==='run_funding_plan')return reply!();
  return {};
 });
 await mount(true);
 for(let k=0;k<15;k++){await act(async()=>{vi.advanceTimersByTime(PLAN_RUN_EVERY_MS);});for(let j=0;j<6;j++)await act(async()=>{await Promise.resolve();});}
 expect(text()).toContain('This is taking longer than usual.');
 expect(view!.root.findAllByType('button').some(b=>b.children.join('')==='Check again')).toBe(true);
});

// The Add click is the go-ahead also when the funded agent wallet is still being recorded
// (operator_ready pending), so there is no "Start Orbit setup" click on the way.
it('adding a network: a funded agent wallet still being recorded starts without a second click',async()=>{
 const r=rail('safe_deployed');r.current_stage_id='operator_ready';r.stages[1]={...r.stages[1],status:{kind:'pending'}} as never;
 fixture.rail=r;storage.set(consentKey,'yes');
 vi.mocked(consoleCall).mockRejectedValue(new Error('not needed'));
 const run=await mount(true);
 expect(run).toHaveBeenCalledOnce();
 expect(storage.has(consentKey)).toBe(false);
});
