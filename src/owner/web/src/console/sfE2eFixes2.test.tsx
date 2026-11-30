import {renderToStaticMarkup} from 'react-dom/server';
import {describe,expect,it,vi} from 'vitest';
vi.mock('../api',async orig=>({...(await orig<typeof import('../api')>()),consoleCall:vi.fn()}));
import type {OnboardingStatus} from '../api';
import {completedSetupFor,openSetupStep,setupUnread} from './setupDone';
import {overviewPageNeeds,HomeView,type HomeViewProps} from './HomePage';

const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const status=(p:Record<string,unknown>):OnboardingStatus=>({safe:'base-safe',
 batch_prerequisites:{machine:'base-safe',chain:'base',safe_address:scope.address,...p},protection:{ready:false,chain:'base',status:'unknown'}} as never);
const text=(html:string)=>html.replace(/<[^>]+>/g,' ').replace(/&#x27;/g,"'").replace(/\s+/g,' ');
const view=(over:Partial<HomeViewProps>):HomeViewProps=>({portfolio:{value:null,failed:false,retry:vi.fn()},activity:{entries:[],failed:false,retry:vi.fn()},needs:{server:[],page:[],failed:false},
 agent:{state:'running',busy:false,error:null,requestPause:vi.fn(),resume:vi.fn()} as never,protection:null,onNeed:vi.fn(),onOpen:vi.fn(),onChanged:vi.fn(),...over});

describe('G2: Overview while the first setup is unfinished',()=>{
 it('an unfinished setup whose chain read failed is still the setup item, with a way back',()=>{
  // first_setup_complete null: Orbit's own record says not done; only the chain read failed.
  const s=status({first_setup_complete:null,execution_confirmed:null,local_root_active:false});
  expect(completedSetupFor(s,scope)).toBe(false);
  expect(openSetupStep(s,scope)).toBe('setup');
  expect(setupUnread(s)).toBe(true);
  const bell=overviewPageNeeds([scope],[s],false,null,true);
  expect(bell.items.map(i=>i.id).some(id=>id==='setup'||id.startsWith('setup:'))).toBe(true);
  expect(overviewPageNeeds([scope],[s],false,null).setupChain).toBe('base');
 });
 it('with the setup card shown, the lead points to it and never says it keeps trying',()=>{
  const t=text(renderToStaticMarkup(<HomeView {...view({setup:<button>Continue setup</button>,setupUnread:true})}/>));
  expect(t).toContain('Let’s finish setting up your agent.');
  expect(t).not.toContain('Nothing needs you');
  expect(t).not.toContain('It keeps trying');
  expect(t).toContain('Continue setup');
  expect(t.match(/can’t check your setup right now/g)?.length??0).toBeLessThanOrEqual(1);
 });
 it('"can’t check right now" only when a read really failed',()=>{
  const t=text(renderToStaticMarkup(<HomeView {...view({setup:<button>Continue setup</button>,setupUnread:false})}/>));
  expect(t).not.toContain('can’t check');
  expect(setupUnread(status({first_setup_complete:false,execution_confirmed:false}))).toBe(false);
 });
});

describe('G9 (run 7): the done page lists each change once',()=>{
 it('rows that read the same and ended the same are one row',async()=>{
  const {doneRows}=await import('./ChangesPage');
  const rows=[{key:'a',label:'Package permissions · Base',outcome:'applied'},{key:'b',label:'Package permissions · Base',outcome:'applied'},{key:'c',label:'On-chain limits · Base',outcome:'applied'},{key:'d',label:'Package permissions · Base',outcome:'unknown'}];
  expect(doneRows(rows).map(r=>r.key)).toEqual(['a','c','d']);
 });
});

describe('G9 / E-F11: the change review names packages in words',()=>{
 it('no raw package id in the list',async()=>{
  const fs=await import('node:fs');
  const s=fs.readFileSync(new URL('./PendingChangesPanel.tsx',import.meta.url),'utf8');
  expect(s).toContain('<li key={id}>{setupPackageName(id)}</li>');
  const {setupPackageName}=await import('../wizard/PackageSelection');
  expect(setupPackageName('dialectic/erc20-transfers')).toBe('Token Transfers');
 });
});
