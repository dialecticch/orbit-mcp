import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {readFileSync} from 'node:fs';
import {dirname,join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {LiveWizard} from './Wizard';
import {MandateLimits} from './MandateLimits';
import {PreparePackages} from './PreparePackages';
import {SetupProposer} from './SetupProposer';
import {ORBIT_WAIT_SENTENCES,SAVED_WAIT_MS,WAIT_UNREAD,setupWait} from './envelope';
import type {WizardState} from './types';
import type {LiveSetupContext,SetupContext,WizardIntegration} from './setupIntegration';
import type {BatchPrerequisites,OnboardingStatus} from '../api';

// A run that only couldn't read the network says so next to its button, on every setup step that starts a run. The button then
// says Try again, and the sentence goes as soon as the next try starts.
const fixture=vi.hoisted(()=>({rail:null as WizardState|null,status:null as OnboardingStatus|null,run:null as null|((...a:unknown[])=>Promise<unknown>)}));
vi.mock('./useRail',()=>({useRail:()=>({rail:fixture.rail,env:{outcome:'rail',chain:'base',rail:fixture.rail},checking:false,paused:false,setPaused:vi.fn(),recheck:vi.fn(),lastSeen:0})}));
vi.mock('./useSetupStatus',()=>({useSetupStatus:()=>({data:fixture.status,error:null}),readSetupStatus:vi.fn()}));
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(()=>new Promise(()=>{}))}));
vi.mock('./envelope',async original=>({...await original<typeof import('./envelope')>(),runSetup:(...a:unknown[])=>fixture.run!(...a)}));
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:false}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:vi.fn()})}));

const [NETWORK,PROVIDER]=ORBIT_WAIT_SENTENCES;
const operator='0x'+'1'.repeat(40),CORRIDOR=`orbit:setup-corridor:base:${operator}`;
const rail=(current:string,done:string[],complete=false)=>({current_stage_id:current,complete,operator,safe:null,tier:null,first_swap:null,payment_modes:['operator_pays'],
 stages:['operator_ready','safe_deployed','module_deployed','proposer_set','ownership_transferred',...(complete?['complete']:[])].map(id=>({id,label:id,authority:'auto',status:{kind:done.includes(id)||complete?'done':'pending'}}))} as unknown as WizardState);
const waited={stopped:NETWORK,stopped_code:null,retry:true,reached:'operator_ready',stopped_state:'safe_deployed'};
const store=new Map<string,string>();
let view:ReactTestRenderer|undefined;
beforeEach(()=>{
 store.clear();fixture.run=null;
 const area={getItem:(k:string)=>store.get(k)??null,setItem:(k:string,v:string)=>void store.set(k,v),removeItem:(k:string)=>void store.delete(k)};
 vi.stubGlobal('sessionStorage',area);vi.stubGlobal('localStorage',area);
 vi.stubGlobal('fetch',vi.fn(async()=>new Response(JSON.stringify({chain:'base',exists:false}))));
 fixture.rail=rail('safe_deployed',['operator_ready']);
 fixture.status={recovery_backup:{required:true,saved_by_user:true}} as OnboardingStatus;
});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.clearAllMocks();});
// The record of a run whose text is for the agent: read again after the run, it proves that nothing is still on its way.
const record=(over:Record<string,unknown>={})=>({chain:'base',exists:true,complete:false,lines:[],stopped:'agent text',stopped_code:null,broadcast:null,...over});
const settle=()=>act(async()=>{await new Promise(r=>setTimeout(r,0));});
const page=(integration?:WizardIntegration)=><LiveWizard chain="base" token="test" presets={{unavailable:'Fixture'}} integration={integration}/>;
const withRun=(run:WizardIntegration['run'],lastRun:Record<string,unknown>={chain:'base',exists:false}):WizardIntegration=>
 ({key:'wait',readRail:vi.fn(async()=>({outcome:'rail',chain:'base',rail:fixture.rail} as never)),readLastRun:vi.fn(async()=>lastRun as never),run,review:vi.fn(()=>null),afterExecution:vi.fn(()=>null)});
async function mount(element:JSX.Element){await act(async()=>{view=create(element);});await settle();}
const text=()=>JSON.stringify(view!.toJSON());
const labels=()=>view!.root.findAllByType('button').map(b=>b.children.join(''));
const press=async(label:string)=>{await act(async()=>{void view!.root.findAllByType('button').find(b=>b.children.join('')===label)!.props.onClick();});await settle();};

describe('which stops are said',()=>{
 it('says Orbit’s own two sentences, without the part for the agent',()=>{
  expect(setupWait({stopped:NETWORK})).toBe(NETWORK);
  expect(setupWait({stopped:`${NETWORK}\nFailed read: the chain id: http 503`})).toBe(NETWORK);
  expect(setupWait({stopped:`${PROVIDER} No Safe was created. (http 503)`})).toBe(PROVIDER);
 });
 it('gives a plain sentence where Orbit’s text is for the agent but trying again helps',()=>{
  expect(setupWait({stopped:'could not read the owner wallets of 0x12: timed out',retry:true})).toBe(WAIT_UNREAD);
 });
 it('leaves every other stop to its own screen',()=>{
  expect(setupWait({stopped:'the deployment is not confirmed yet'})).toBeNull();
  expect(setupWait({stopped:NETWORK,stopped_code:'setup_stopped'})).toBeNull();
  expect(setupWait({})).toBeNull();
 });
 it('uses the words Orbit has in its source',()=>{
  const src=join(dirname(fileURLToPath(import.meta.url)),'../../../..');
  expect(readFileSync(join(src,'onboard/executor.rs'),'utf8')).toContain(`"${NETWORK}"`);
  expect(readFileSync(join(src,'chain/module_factory.rs'),'utf8')).toContain(`"${PROVIDER}"`);
 });
});

describe('the start of setup',()=>{
 it('shows the sentence with Try again, and drops it as soon as the next try starts',async()=>{
  let end!:(r:unknown)=>void;
  const run=vi.fn().mockResolvedValueOnce(waited).mockImplementationOnce(()=>new Promise(r=>{end=r;}));
  await mount(page(withRun(run)));
  expect(text()).not.toContain(NETWORK);
  await press('Start Orbit setup');
  expect(text()).toContain(NETWORK);
  expect(labels()).toContain('Try again');expect(labels()).not.toContain('Start Orbit setup');
  expect(run).toHaveBeenCalledOnce(); // nothing starts by itself
  await press('Try again');
  expect(run).toHaveBeenCalledTimes(2);
  expect(text()).not.toContain(NETWORK);
  await act(async()=>end({reached:'operator_ready'}));await settle();
  expect(text()).not.toContain(NETWORK);expect(labels()).toContain('Start Orbit setup');
 });
 it('goes when the step turns out to be done',async()=>{
  const integration=withRun(vi.fn(async()=>waited));
  await mount(page(integration));await press('Start Orbit setup');
  fixture.rail=rail('module_deployed',['operator_ready','safe_deployed']);
  await act(async()=>view!.update(page(integration)));await settle();
  expect(text()).not.toContain(NETWORK);
 });
 it('leaves the remembered setup click alone, as before',async()=>{
  store.set(CORRIDOR,'yes');
  const run=vi.fn(async()=>waited);
  await mount(page(withRun(run)));
  expect(run).toHaveBeenCalledOnce();
  expect(text()).toContain(NETWORK);
  expect(store.get(CORRIDOR)).toBe('yes');
 });
 it('changes nothing for a stop it doesn’t say',async()=>{
  await mount(page(withRun(vi.fn(async()=>({...waited,stopped:'not confirmed yet',retry:null})))));
  await press('Start Orbit setup');
  expect(labels()).toContain('Start Orbit setup');expect(labels()).not.toContain('Try again');expect(text()).not.toContain('not confirmed yet');
 });
 it('shows Orbit’s sentence for a refused run, and the general one without it',async()=>{
  const refused=(data:object)=>vi.fn(async()=>{throw Object.assign(new Error('raw detail'),{data});});
  await mount(page(withRun(refused({code:'x',owner_words:'Orbit’s own sentence.'}))));
  await press('Start Orbit setup');
  expect(text()).toContain('Orbit’s own sentence.');expect(text()).not.toContain('raw detail');expect(labels()).toContain('Check status');
  await act(async()=>view!.unmount());
  await mount(page(withRun(refused({code:'x'}))));
  await press('Start Orbit setup');
  expect(text()).toContain('Setup stopped before finishing.');expect(text()).not.toContain('raw detail');
 });
});

describe('after a reload',()=>{
 const saved=(ago:number)=>({chain:'base',exists:true,complete:false,lines:[],...waited,retry:null,at_unix:Math.floor((Date.now()-ago)/1000)});
 it('still shows it for a few minutes, and the next try replaces it',async()=>{
  await mount(page(withRun(vi.fn(async()=>({reached:'operator_ready'})),saved(60_000))));
  expect(text()).toContain(NETWORK);expect(labels()).toContain('Try again');
  await press('Try again');
  expect(text()).not.toContain(NETWORK);
 });
 it('never shows an old one',async()=>{
  await mount(page(withRun(vi.fn(async()=>({})),saved(SAVED_WAIT_MS+60_000))));
  expect(text()).not.toContain(NETWORK);expect(labels()).toContain('Start Orbit setup');
 });
});

describe('the later steps',()=>{
 it('the ownership transfer that is tried again',async()=>{
  fixture.rail=rail('ownership_transferred',['operator_ready','safe_deployed','module_deployed','proposer_set']);
  fixture.status={...fixture.status,batch_prerequisites:{handoff:{state:'reverted'},credential:{state:'available'}}} as unknown as OnboardingStatus;
  await mount(page(withRun(vi.fn(async()=>({...waited,stopped:'agent text',stopped_state:'ownership_transferred'})),record())));
  await press('Try the transfer again');
  expect(text()).toContain(WAIT_UNREAD);expect(labels()).toContain('Try the transfer again');expect(text()).not.toContain('agent text');
 });
 it('Finish setup',async()=>{
  fixture.rail=rail('complete',[],true);
  fixture.status={...fixture.status,batch_prerequisites:{execution_confirmed:true,local_root_active:false,configuration_only:false}} as unknown as OnboardingStatus;
  fixture.run=vi.fn(async()=>({...waited,stopped:'agent text',stopped_state:null,reached:null}));
  vi.stubGlobal('fetch',vi.fn(async()=>new Response(JSON.stringify(record()))));
  await mount(page());
  await press('Finish setup');
  expect(fixture.run).toHaveBeenCalledOnce();
  // The whole rail reads done here, so the sentence must not count as over.
  expect(text()).toContain(WAIT_UNREAD);expect(labels()).toContain('Try again');expect(labels()).not.toContain('Finish setup');
 });
 it('Finish setup says a refusal too, although every step reads done',async()=>{
  fixture.rail=rail('complete',[],true);
  fixture.status={...fixture.status,batch_prerequisites:{execution_confirmed:true,local_root_active:false,configuration_only:false}} as unknown as OnboardingStatus;
  fixture.run=vi.fn(async()=>({stopped:'agent text',stopped_code:'setup_stopped'}));
  await mount(page());await press('Finish setup');
  expect(text()).toContain('Setup stopped before finishing. Your agent can see why.');expect(labels()).toContain('Try again');expect(text()).not.toContain('agent text');
 });
 it.each([['needs_watchdog','prepare_watchdog','Turn on protection','Try again'],['needs_funding','get_protection_plan','Fund the protection wallet','Fund the protection wallet']])('protection (%s)',async(status,tool,before,after)=>{
  fixture.rail=rail('complete',[],true);
  fixture.status={...fixture.status,batch_prerequisites:{execution_confirmed:true,local_root_active:false,configuration_only:true},
   protection:{ready:false,status,reason:'Protection needs a step.',chain:'base',next_action:{tool,args:{safe:'base-safe',expected_safe:'0x'+'2'.repeat(40),expected_chain_id:8453}}}} as unknown as OnboardingStatus;
  await mount(page(withRun(vi.fn(async()=>({...waited,stopped:'agent text',stopped_state:null,reached:null})),record())));
  await press(before);
  expect(text()).toContain(WAIT_UNREAD);expect(labels()).toContain(after);
 });
 it('preparing the packages',async()=>{
  const readiness={chain:'base',credential_saved:true,packages_ready:false,composition_available:false} as unknown as BatchPrerequisites,onRun=vi.fn();
  await mount(<PreparePackages readiness={readiness} running={false} canRun runWait={WAIT_UNREAD} runAgainHelps onRun={onRun} onBack={vi.fn()}/>);
  expect(text()).toContain(WAIT_UNREAD);expect(text()).not.toContain('Preparing your packages');
  onRun.mockClear();await press('Try again');expect(onRun).toHaveBeenCalledOnce();
  // A stop that trying again can't fix is said, without a new button.
  await act(async()=>view!.update(<PreparePackages readiness={readiness} running={false} canRun runWait="Orbit’s stop." onRun={onRun} onBack={vi.fn()}/>));
  expect(text()).toContain('Orbit’s stop.');expect(labels()).not.toContain('Try again');
 });
 it.each([['setup_stopped',false],['module_creation_unverified',true]])('preparing the packages after a stop with a code (%s)',async(stopped_code,again)=>{
  fixture.rail=rail('batch_proposed',['operator_ready','safe_deployed','module_deployed','proposer_set','ownership_transferred']);
  // Nothing else this page reads has an answer here.
  vi.stubGlobal('fetch',vi.fn(async()=>new Response('{}',{status:500})));
  fixture.rail.stages.push({id:'batch_proposed',label:'batch_proposed',authority:'user',status:{kind:'pending'}} as never);
  fixture.status={...fixture.status,batch_prerequisites:{chain:'base',safe_address:'0x'+'4'.repeat(40),can_generate:false,credential_saved:true,catalog_access_available:true,package_selection_confirmed:true,setup_plan:{package_ids:[]},packages_ready:false,composition_available:false}} as unknown as OnboardingStatus;
  fixture.run=vi.fn(async()=>({stopped:'agent text',stopped_code,retry:again,stopped_state:'batch_proposed',reached:'ownership_transferred'}));
  await mount(page());await settle();
  expect(text()).toContain('Prepare your setup packages');expect(fixture.run).toHaveBeenCalled();
  expect(labels().includes('Try again')).toBe(again);
 });
 it('the proposal key step',async()=>{
  const a=(n:string)=>'0x'+n.repeat(40);
  const context:SetupContext={chain:'base',chainId:8453,destination:{chain:'base',chainId:8453,safe:'base-safe',address:a('2')}};
  const live=(runWait:string|null)=>({rail:{operator,current_stage_id:'proposer_set',setupScope:{chain:'base',chain_id:8453,address:a('2'),module:a('5')},stages:[
   {id:'safe_deployed',status:{kind:'done'}},{id:'module_deployed',status:{kind:'done'}},{id:'proposer_set',authority:'auto',status:{kind:'pending'}}]},
   readiness:{safe_address:a('2')},running:false,canRun:true,awaitingConfirmation:false,runError:null,runWait,run:vi.fn(async()=>{}),recheck:vi.fn(),checkRequestStatus:vi.fn()} as unknown as LiveSetupContext);
  await mount(<SetupProposer context={context} live={live(null)}/>);
  expect(labels()).toContain('Continue setup');
  await act(async()=>view!.update(<SetupProposer context={context} live={live(WAIT_UNREAD)}/>));
  expect(text()).toContain(WAIT_UNREAD);expect(labels()).toContain('Try again');expect(labels()).not.toContain('Continue setup');
 });
 it('the limits form shows Orbit’s sentence, else its own',async()=>{
  const presets={tiers:[{id:'cautious',values:{}}]} as never;
  const propose=vi.fn().mockRejectedValueOnce(Object.assign(new Error('raw'),{body:{data:{owner_words:'Orbit’s own sentence.'}}})).mockRejectedValueOnce(new Error('raw'));
  await mount(<MandateLimits why="Why." presets={presets} propose={propose} submitLabel="Set" readPending={async()=>({proposals:[]})}/>);
  await act(async()=>{view!.root.findAll(n=>n.type==='input'&&n.props.inputMode==='decimal')[0].props.onChange({target:{value:'2000'}});});
  if(!view!.root.findAllByType('button').some(b=>!b.props.disabled))await act(async()=>{view!.root.findAll(n=>n.type==='input'&&n.props.type==='radio')[0].props.onChange();});
  await press('Set');expect(text()).toContain('Orbit’s own sentence.');
  await press('Set');expect(text()).not.toContain('Orbit’s own sentence.');expect(text()).toContain('Your limits couldn’t be prepared.');expect(text()).not.toContain('raw');
 });
});
