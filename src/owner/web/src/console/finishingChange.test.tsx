import {renderToStaticMarkup} from 'react-dom/server';
import {describe,expect,it,vi} from 'vitest';
import type {OnboardingStatus} from '../api';
import {completedSetupFor,openSetupStep,orbitFinishingChange} from './setupDone';
import {FINISHING_POLL_MS,finishingPollMs} from './homeReads';
import {setupCardEmpty} from './HomeSetup';
import {HomeView,overviewPageNeeds,type HomeViewProps} from './HomePage';
import {waitingRootUpdate} from './PendingRootUpdate';

vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));

// After a package change from Packages is executed, the status reads
// execution_confirmed=false/local_root_active=false until Orbit finishes it by itself. The server types that as
// root_update {state:'executed'}. It is not "finish setting up": Overview, the bell and Settings never send the owner
// back into setup for it, and the statuses are read again until Orbit is done.
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const status=(over:Record<string,unknown>={}):OnboardingStatus=>({safe:'base-safe',
 batch_prerequisites:{machine:'base-safe',chain:'base',safe_address:scope.address,execution_confirmed:true,local_root_active:false,root_update:{state:'executed'},...over},
 protection:{ready:true,chain:'base'}} as never);

describe('a change Orbit is finishing by itself',()=>{
 it('is not an unfinished setup',()=>{
  expect(orbitFinishingChange(status())).toBe(true);
  expect(completedSetupFor(status(),scope)).toBe(true);
  expect(openSetupStep(status(),scope)).toBeNull();
  const {items,setupChain}=overviewPageNeeds([scope],[status()],false,null,true);
  expect(setupChain).toBeNull();
  expect(items.some(i=>i.id==='setup'||i.id.startsWith('setup:'))).toBe(false);
  expect(waitingRootUpdate(status(),'base-safe')).toBeNull();
 });
 it('a first setup still waiting for activation stays setup',()=>{
  const first=status({root_update:undefined});
  expect(orbitFinishingChange(first)).toBe(false);
  expect(completedSetupFor(first,scope)).toBe(false);
  expect(openSetupStep(first,scope)).toBe('setup');
 });
 it('reads the statuses again only while Orbit finishes',()=>{
  expect(finishingPollMs([status()])).toBe(FINISHING_POLL_MS);
  expect(finishingPollMs([status({root_update:undefined,local_root_active:true}),null])).toBeNull();
  expect(finishingPollMs(null)).toBeNull();
 });
});

describe('Overview never points at a step that is not there',()=>{
 it('the setup card is empty when every step on the rail is done',()=>{
  expect(setupCardEmpty([{n:1,title:'a',sub:'',state:'done'},{n:2,title:'b',sub:'',state:'done'}] as never)).toBe(true);
  expect(setupCardEmpty([{n:1,title:'a',sub:'',state:'done'},{n:2,title:'b',sub:'',state:'next'}] as never)).toBe(false);
  expect(setupCardEmpty([])).toBe(false);
  expect(setupCardEmpty(null)).toBe(false);
 });
 const props=(over:Partial<HomeViewProps>):HomeViewProps=>({portfolio:{value:null,failed:false,retry:vi.fn()},activity:{entries:[],failed:false,retry:vi.fn()},
  needs:{server:[],page:[],failed:false},agent:{state:'running',busy:false,error:null,requestPause:vi.fn(),resume:vi.fn()} as never,protection:'on',
  onNeed:vi.fn(),onOpen:vi.fn(),onChanged:vi.fn(),...over});
 it('with an empty setup card the lead does not say the next step is below',()=>{
  const html=renderToStaticMarkup(<HomeView {...props({setup:<span/>,setupEmpty:true})}/>);
  expect(html).not.toContain('The next step is below.');
  expect(html).not.toContain('finish setting up');
  expect(html).toContain('Your agent is running.');
 });
 it('with steps showing, the lead still points at them',()=>{
  const html=renderToStaticMarkup(<HomeView {...props({setup:<span/>})}/>);
  expect(html).toContain('The next step is below.');
 });
});
