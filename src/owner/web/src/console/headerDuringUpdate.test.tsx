import {renderToStaticMarkup} from 'react-dom/server';
import {describe,expect,it,vi} from 'vitest';
import type {OnboardingStatus} from '../api';
import {completedSetupFor,openSetupStep} from './setupDone';
import {HomeView,overviewPageNeeds,type HomeViewProps} from './HomePage';

vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));

// #368: after setup is done, a permissions update the agent prepared waits for the owner. While it waits (and after the
// owner executes it, until Orbit finishes it) the status reads execution_confirmed=false, root_update waiting or executed,
// and carries no protection block. Overview must not turn back into "Let's finish setting up your agent." for that.
// Shapes below are the ones a test lane recorded for a HyperEVM wallet on 20 Dec.
const scope={safe:'hyperevm-safe',chain:'hyperevm',chainId:999,address:'0x'+'2'.repeat(40)};
const prereq=(over:Record<string,unknown>={})=>({machine:'hyperevm-safe',chain:'hyperevm',safe_address:scope.address,first_setup_complete:true,execution_confirmed:true,...over});
const status=(over:Record<string,unknown>,protection:unknown):OnboardingStatus=>({safe:'hyperevm-safe',batch_prerequisites:prereq(over),...(protection===undefined?{}:{protection})} as never);
const waiting={execution_confirmed:false,root_update:{state:'waiting',tx_builder_json:{},reviewed_batch:{}}};
const executed={execution_confirmed:false,root_update:{state:'executed'}};
const ready={ready:true,status:'healthy',chain:'hyperevm'};

const props=(over:Partial<HomeViewProps>):HomeViewProps=>({portfolio:{value:null,failed:false,retry:vi.fn()},activity:{entries:[],failed:false,retry:vi.fn()},
 needs:{server:[],page:[],failed:false},agent:{state:'running',busy:false,error:null,requestPause:vi.fn(),resume:vi.fn()} as never,protection:'on',
 onNeed:vi.fn(),onOpen:vi.fn(),onChanged:vi.fn(),...over});
const lead=(s:OnboardingStatus)=>{
 const {setupChain}=overviewPageNeeds([scope],[s],false,null,true);
 return renderToStaticMarkup(<HomeView {...props({setup:setupChain?<span/>:null})}/>);
};

describe('#368: an update in flight is not an unfinished setup',()=>{
 it('while the update waits for the owner, with no protection block',()=>{
  const s=status(waiting,undefined);
  expect(completedSetupFor(s,scope)).toBe(true);
  expect(openSetupStep(s,scope)).toBeNull();
  expect(overviewPageNeeds([scope],[s],false,null,true).setupChain).toBeNull();
  expect(lead(s)).not.toContain('finish setting up');
 });
 it('after the owner executed it, until Orbit finishes it, with no protection block',()=>{
  const s=status(executed,undefined);
  expect(completedSetupFor(s,scope)).toBe(true);
  expect(openSetupStep(s,scope)).toBeNull();
  expect(lead(s)).not.toContain('finish setting up');
 });
 it('once finished (protection back, no update) it reads done as before',()=>{
  const s=status({},ready);
  expect(completedSetupFor(s,scope)).toBe(true);
  expect(openSetupStep(s,scope)).toBeNull();
 });
});

describe('#368 pins: a setup that really is unfinished still says so',()=>{
 it('no update and no protection block: protection is the open step, the setup card shows',()=>{
  const s=status({},undefined);
  expect(completedSetupFor(s,scope)).toBe(false);
  expect(openSetupStep(s,scope)).toBe('protection');
 });
 it('a first setup not done, with no update: setup is open and the lead says finish setting up',()=>{
  const s=status({first_setup_complete:false,execution_confirmed:false},undefined);
  expect(completedSetupFor(s,scope)).toBe(false);
  expect(openSetupStep(s,scope)).toBe('setup');
  expect(lead(s)).toContain('Let’s finish setting up your agent.');
 });
 it('an update in flight never hides protection that is there and not ready',()=>{
  const s=status(waiting,{ready:false,status:'needs_funding',chain:'hyperevm'});
  expect(completedSetupFor(s,scope)).toBe(false);
  expect(openSetupStep(s,scope)).toBe('protection');
 });
 it('protection for another network is not this wallet\'s',()=>{
  const s=status({},{...ready,chain:'base'});
  expect(completedSetupFor(s,scope)).toBe(false);
 });
});
