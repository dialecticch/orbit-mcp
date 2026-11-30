import {renderToStaticMarkup} from 'react-dom/server';
import {describe,expect,it,vi} from 'vitest';
vi.mock('../api',async orig=>({...(await orig<typeof import('../api')>()),consoleCall:vi.fn(),getBillingRead:vi.fn()}));
import type {OnboardingStatus} from '../api';
import type {PackageRow} from './PackagesPanel';
import {completedSetupFor,openSetupStep,setupUnread} from './setupDone';
import {protectionNeeds} from './homeModel';
import {overviewPageNeeds,HomeView,type HomeViewProps} from './HomePage';
import {PackagesView,type PackagesViewProps} from './PackagesPage';
import {browseAction,packageView,tokenAddressName} from './packagesModel';
import {ownerProposalReason} from './checkoutHost';
import {chainName} from './ChainIcon';

const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const status=(p:Record<string,unknown>):OnboardingStatus=>({safe:'base-safe',
 batch_prerequisites:{machine:'base-safe',chain:'base',safe_address:scope.address,...p},protection:{ready:true,chain:'base',status:'ready'}} as never);
const text=(html:string)=>html.replace(/<[^>]+>/g,' ').replace(/&#x27;/g,"'").replace(/\s+/g,' ');

describe('B1 / M11: Overview decides "finished" from first_setup_complete',()=>{
 it('a finished first setup is done even while execution_confirmed and local_root_active read false',()=>{
  const s=status({first_setup_complete:true,execution_confirmed:false,local_root_active:false});
  expect(completedSetupFor(s,scope)).toBe(true);
  expect(openSetupStep(s,scope)).toBeNull();
 });
 it('an unfinished first setup stays setup',()=>{
  const s=status({first_setup_complete:false,execution_confirmed:true,local_root_active:true});
  expect(completedSetupFor(s,scope)).toBe(false);
  expect(openSetupStep(s,scope)).toBe('setup');
 });
 it('an unread status is "can\'t check", never Needs you',()=>{
  // `first_setup_complete: null` (Orbit's own record says not done) keeps the setup item: sfE2eFixes2.test.tsx.
  for(const s of [status({execution_confirmed:null})]){
   expect(setupUnread(s)).toBe(true);
   expect(openSetupStep(s,scope)).toBeNull();
   const {items,setupChain}=overviewPageNeeds([scope],[s],false,null,true);
   expect(items).toEqual([]);expect(setupChain).toBeNull();
  }
  expect(setupUnread(status({execution_confirmed:false}))).toBe(false);
  expect(setupUnread(null)).toBe(false);
 });
 it('Overview says so in plain words',()=>{
  const props:HomeViewProps={portfolio:{value:null,failed:false,retry:vi.fn()},activity:{entries:[],failed:false,retry:vi.fn()},needs:{server:[],page:[],failed:false},
   agent:{state:'running',busy:false,error:null,requestPause:vi.fn(),resume:vi.fn()} as never,protection:'on',onNeed:vi.fn(),onOpen:vi.fn(),onChanged:vi.fn(),setupUnread:true};
  const t=text(renderToStaticMarkup(<HomeView {...props}/>));
  expect(t).toContain('can’t check your setup right now');
  expect(t).not.toMatch(/Needs you.*setup/);
  // never an all-clear above it while setup can't be checked.
  expect(t).not.toContain('Nothing needs you');
  expect(t.match(/can’t check your setup right now/g)).toHaveLength(1);
 });
});

describe('m21: a protection check that has not reported is a wait, not "isn’t running"',()=>{
 it('watchdog_unverified raises nothing',()=>{
  const s={safe:scope.safe,protection:{ready:false,status:'watchdog_unverified',chain:'base'}} as unknown as OnboardingStatus;
  expect(protectionNeeds([scope],[s])).toEqual([]);
  const w={safe:scope.safe,protection:{ready:false,status:'needs_watchdog',chain:'base'}} as unknown as OnboardingStatus;
  expect(protectionNeeds([scope],[w])).toHaveLength(1);
 });
});

const row=(over:Partial<PackageRow>):PackageRow=>({package_id:'dialectic/x',version:'0.2.0',name:'X',curator:{id:'dialectic',pubkey:'k'},content_only:false,installed_on:[],update_available:false,chains:[8453],access_min_tier:'free',requires_paid_entitlement:false,...over});
const props=(over:Partial<PackagesViewProps>):PackagesViewProps=>({views:[],failed:false,onRetry:()=>{},tab:'browse',onTab:()=>{},rank:1,details:{},busy:{},notes:{},onOpen:()=>{},onAdd:()=>{},onNeedsPlan:()=>{},onReview:()=>{},...over});

describe('(a) token chips never show "?"',()=>{
 const addr='0x'+'ab'.repeat(20);
 // Addresses are shown in full.
 it('a symbol-less token is named by its full address',()=>{expect(tokenAddressName(addr)).toBe(addr);});
 it('a token with no symbol shows its full address, never a short one',()=>{
  const v=packageView(row({installed_on:['base-safe']}),[scope]);
  const detail={tokens:[{chain_id:8453,address:addr,symbol:null,used_by_positions:[]}],manifest:{chains:{'8453':{positions:[]}}}};
  const html=renderToStaticMarkup(<PackagesView {...props({tab:'tokens',views:[v],details:{'dialectic/x':detail}})}/>);
  expect(text(html)).not.toMatch(/\?/);
  expect(html).not.toContain('0xabab…abab');
  expect(html).toContain(addr);
 });
});

describe('(c) copy and state',()=>{
 it('the review does not say sending is unavailable next to a sign button',()=>{
  const r=ownerProposalReason({proposal_status:'not_submitted',can_propose:false,can_retry:false} as never)!;
  expect(r).not.toMatch(/isn’t available/);
  expect(r).toContain('Safe app');
 });
 it('Browse does not call a package Installed while its change waits for approval',()=>{
  const v=packageView(row({installed_on:['base-safe']}),[scope]);
  expect(browseAction(v,1,chainName,[scope])).toEqual({kind:'waiting'});
  expect(browseAction(v,1,chainName)).toEqual({kind:'installed'});
  const html=renderToStaticMarkup(<PackagesView {...props({views:[v],notes:{'dialectic/x':{kind:'staged',scopes:[scope]}}})}/>);
  expect(html).not.toMatch(/>Installed<\/span>/);
  expect(text(html)).toContain('Waiting for your approval');
 });
});

import {createElement} from 'react';
import {act,create} from 'react-test-renderer';
import {consoleCall} from '../api';
import {finishingDelay,FINISHING_MAX_READS,useSetupStatuses,type SetupStatuses} from './homeReads';

describe('R5: Orbit finishing a change is bounded and quiet',()=>{
 it('backs off 15, 30, 60 s and stops',()=>{
  expect([0,1,2,3,FINISHING_MAX_READS-1].map(finishingDelay)).toEqual([15000,30000,60000,60000,60000]);
  expect(finishingDelay(FINISHING_MAX_READS)).toBeNull();
 });
 it('reads only the finishing Safe, then stops and offers Check again',async()=>{
  vi.useFakeTimers();
  const other={safe:'eth-safe',chain:'mainnet',chainId:1,address:'0x'+'2'.repeat(40)};
  const fin=status({execution_confirmed:true,local_root_active:false,root_update:{state:'executed'}});
  const calls:string[]=[];
  vi.mocked(consoleCall).mockImplementation((async(_n:string,a:{safe:string})=>{calls.push(a.safe);return a.safe==='base-safe'?fin:{...status({first_setup_complete:true}),safe:'eth-safe'};}) as never);
  let last:SetupStatuses|undefined;
  const C=()=>{last=useSetupStatuses([scope,other]);return null;};
  await act(async()=>{create(createElement(C));});
  expect(calls).toEqual(['base-safe','eth-safe']);calls.length=0;
  expect(last!.finishing).toBe(true);expect(last!.stalled).toBe(false);
  for(let i=0;i<FINISHING_MAX_READS;i++)await act(async()=>{await vi.advanceTimersByTimeAsync(60_000);});
  expect(calls.every(c=>c==='base-safe')).toBe(true);
  expect(calls.length).toBe(FINISHING_MAX_READS);
  expect(last!.stalled).toBe(true);
  await act(async()=>{await vi.advanceTimersByTimeAsync(300_000);});
  expect(calls.length).toBe(FINISHING_MAX_READS);
  vi.useRealTimers();
 });
 it('Overview shows the quiet line, and Check again when stalled',()=>{
  const base:HomeViewProps={portfolio:{value:null,failed:false,retry:vi.fn()},activity:{entries:[],failed:false,retry:vi.fn()},needs:{server:[],page:[],failed:false},
   agent:{state:'running',busy:false,error:null,requestPause:vi.fn(),resume:vi.fn()} as never,protection:'on',onNeed:vi.fn(),onOpen:vi.fn(),onChanged:vi.fn()};
  expect(text(renderToStaticMarkup(<HomeView {...base} finishing={{stalled:false,onCheck:vi.fn()}}/>))).toContain('Finishing your change.');
  const t=text(renderToStaticMarkup(<HomeView {...base} finishing={{stalled:true,onCheck:vi.fn()}}/>));
  expect(t).toContain('Orbit is still finishing this; check back later.');expect(t).toContain('Check again');
 });
});
