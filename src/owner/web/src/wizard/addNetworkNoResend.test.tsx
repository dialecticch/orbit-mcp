import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import type {LiveSetupContext,GuardianFundingPlan} from './setupIntegration';
// Adding a network, seen in a real browser: while the watchdog hasn't reported, Orbit answered each Enable after about
// 30 s and every plan read had a new revision, so the page sent Enable again after each answer and Check again stayed
// disabled. Once protection was turned on, the page waits and reads; it never turns it on again by itself.
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(async()=>({local_root_active:true})),consoleCall:vi.fn(async()=>({})),refusalData:()=>null}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn(async()=>({protection:{ready:false,status:'watchdog_unverified',chain:'base'}}))}));
vi.mock('./setupIntegration',()=>({exactExecution:()=>true}));
const flags=vi.hoisted(()=>({ready:false}));
vi.mock('./setupReads',()=>({readSafeFunding:async()=>({balances:[]}),readProtection:async()=>({}),guardianPlanMatches:()=>true,setupReady:()=>flags.ready,initialPrompts:[],bridgePrompt:()=>null}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
vi.mock('./RecoveryBackup',()=>({RecoveryBackup:()=>null}));
const {SetupFunding,GuardianPlanView,PROTECTION_RECHECK_MS,TOP_UP_SETTLE_MS,resetFinishingWaits}=await import('./SetupFunding');
let view:ReactTestRenderer|undefined;
const store=new Map<string,string>();
const kept=new Map<string,string>();
beforeEach(()=>{store.clear();flags.ready=false;vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval','Date']});
 vi.stubGlobal('sessionStorage',{getItem:(k:string)=>store.get(k)??null,setItem:(k:string,v:string)=>{store.set(k,v);},removeItem:(k:string)=>{store.delete(k);}});
 kept.clear();vi.stubGlobal('localStorage',{getItem:(k:string)=>kept.get(k)??null,setItem:(k:string,v:string)=>{kept.set(k,v);},removeItem:(k:string)=>{kept.delete(k);},key:(i:number)=>[...kept.keys()][i]??null,get length(){return kept.size;}});});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;resetFinishingWaits();vi.unstubAllGlobals();vi.useRealTimers();});
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const key=`${scope.safe}:${scope.chainId}:${scope.address}`;
const base={scope,revision:'r1',available:true,lastEnable:'none',route:'already_funded',already_approved_by:'nothing_to_send',sourceAddress:'0x'+'2'.repeat(40),guardianAddress:'0x'+'3'.repeat(40),nativeSymbol:'ETH',amountBaseUnits:'0',operatorBalanceBaseUnits:'5000',operatorReserveBaseUnits:'100',estimatedFeeBaseUnits:'10',reason:'ready'} as unknown as GuardianFundingPlan;
const step=async(ms:number)=>{await act(async()=>{await vi.advanceTimersByTimeAsync(ms);for(let j=0;j<8;j++)await Promise.resolve();});};
const text=()=>JSON.stringify(view!.toJSON());
const mount=async(protection:unknown)=>{
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:vi.fn()} as unknown as LiveSetupContext} protection={protection as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 await step(10);
};

it('an Enable answered slowly while the watchdog hasn’t reported is sent once, though the plan revision keeps moving',async()=>{
 let reads=0,sent=false;
 // Once the request is answered, every read is a new revision, as Orbit gave while the watchdog hadn't reported.
 const plan=vi.fn(async()=>(sent?{...base,revision:`r${++reads+1}`,lastEnable:'confirmed',lastEnableRevision:'r1'}:base) as GuardianFundingPlan);
 const enable=vi.fn(()=>new Promise<void>(done=>{setTimeout(()=>{sent=true;done();},30_000);}));
 await mount({plan,enable});
 expect(enable).toHaveBeenCalledTimes(1);
 for(let t=0;t<180_000;t+=PROTECTION_RECHECK_MS)await step(PROTECTION_RECHECK_MS);
 expect(enable).toHaveBeenCalledTimes(1);
 expect(text()).toContain('Finishing your setup.');
});

it('a new mount with this page’s saved request keeps Finishing while the watchdog hasn’t reported',async()=>{
 store.set(`orbit:setup-enable:${key}`,JSON.stringify({revision:'r0'}));
 const enable=vi.fn(async()=>{});
 await mount({plan:vi.fn(async()=>base),enable});
 for(let i=0;i<5;i++)await step(PROTECTION_RECHECK_MS);
 expect(text()).toContain('Finishing your setup.');
 expect(text()).not.toContain('hasn’t reported yet');
 expect(enable).not.toHaveBeenCalled();
});

it('Check again on the “hasn’t reported yet” card is a read: a request still in flight doesn’t disable it',()=>{
 view=create(<GuardianPlanView plan={{...base,lastEnable:'confirmed'} as GuardianFundingPlan} busy pending={false} protectionStatus="watchdog_unverified" onEnable={()=>{}} onCheck={()=>{}}/>);
 const check=view.root.findAllByType('button').find(b=>b.children.join('')==='Check again');
 expect(check).toBeDefined();
 expect(check!.props.disabled).toBeFalsy();
});

it('a second network added in the same page session turns protection on by itself, once',async()=>{
 const second={safe:'eth-safe',chain:'ethereum',chainId:1,address:'0x'+'5'.repeat(40)};
 let current:typeof scope=scope;
 // Both plans read the same revision, so only the scope tells the two requests apart.
 const plan=vi.fn(async()=>({...base,scope:current}) as GuardianFundingPlan);
 const enable=vi.fn(async()=>{});
 await mount({plan,enable});
 expect(enable).toHaveBeenCalledTimes(1);
 current=second;
 await act(async()=>{view!.update(<SetupFunding context={{chain:'ethereum',chainId:1,destination:second}} identity={{safe:second.safe,expected_safe:second.address,expected_chain_id:1,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:vi.fn()} as unknown as LiveSetupContext} protection={{plan,enable} as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 await step(10);
 for(let i=0;i<10;i++)await step(PROTECTION_RECHECK_MS);
 expect(enable).toHaveBeenCalledTimes(2);
 expect(enable.mock.calls[1]).not.toEqual(enable.mock.calls[0]);
});

it('a watchdog that stopped after protection was turned on is started again: one Enable, then the wait',async()=>{
 const {readSetupStatus}=await import('./useSetupStatus');
 // Stopped (a reboot): Orbit reads protection as needing its watchdog, and the plan keeps the earlier confirmed enable.
 let started=false;
 vi.mocked(readSetupStatus).mockImplementation(async()=>({protection:{ready:false,status:started?'watchdog_unverified':'needs_watchdog',chain:'base'}}) as never);
 // The plan holds still until the request is sent; afterwards every read is a new revision.
 let reads=0;
 const plan=vi.fn(async()=>({...base,revision:started?`r${++reads+1}`:'r1',lastEnable:'confirmed',lastEnableRevision:'r0'}) as GuardianFundingPlan);
 const enable=vi.fn(async()=>{started=true;});
 await mount({plan,enable});
 expect(enable).toHaveBeenCalledTimes(1);
 expect(text()).toContain('Finishing your setup.');
 for(let t=0;t<180_000;t+=PROTECTION_RECHECK_MS)await step(PROTECTION_RECHECK_MS);
 expect(enable).toHaveBeenCalledTimes(1);
});

it('a stopped watchdog whose restart doesn’t show yet is not sent again, though the plan revision keeps moving',async()=>{
 const {readSetupStatus}=await import('./useSetupStatus');
 vi.mocked(readSetupStatus).mockImplementation(async()=>({protection:{ready:false,status:'needs_watchdog',chain:'base'}}) as never);
 let reads=0,sent=false;
 const plan=vi.fn(async()=>({...base,revision:sent?`r${++reads+1}`:'r1',lastEnable:'confirmed',lastEnableRevision:'r0'}) as GuardianFundingPlan);
 const enable=vi.fn(async()=>{sent=true;});
 await mount({plan,enable});
 for(let t=0;t<180_000;t+=PROTECTION_RECHECK_MS)await step(PROTECTION_RECHECK_MS);
 expect(enable).toHaveBeenCalledTimes(1);
});

it('after a confirmed enable, nothing is sent by itself unless the watchdog stopped',async()=>{
 const {readSetupStatus}=await import('./useSetupStatus');
 for(const status of ['healthy','needs_funding','unknown']){
  vi.mocked(readSetupStatus).mockImplementation(async()=>({protection:{ready:false,status,chain:'base'}}) as never);
  const plan=vi.fn(async()=>({...base,revision:'r1',lastEnable:'confirmed',lastEnableRevision:'r0'}) as GuardianFundingPlan);
  const enable=vi.fn(async()=>{});
  await mount({plan,enable});
  for(let i=0;i<5;i++)await step(PROTECTION_RECHECK_MS);
  expect(enable,status).not.toHaveBeenCalled();
  await act(async()=>view?.unmount());view=undefined;resetFinishingWaits();
 }
});

// The page never says it is turning protection on while it sends nothing: after a confirmed enable, a guardian short of
// fees or an unread balance shows its card at once (no "Finishing your setup." wait), and nothing is sent by itself.
const shortOfFees={...base,route:'safe_permission',already_approved_by:'setup_permission',amountBaseUnits:'1000',lastEnable:'confirmed',lastEnableRevision:'r0'} as unknown as GuardianFundingPlan;
// The same shortage on the agent's-wallet route: never sent by itself.
const shortFromAgent={...shortOfFees,route:'operator_native',already_approved_by:null} as unknown as GuardianFundingPlan;

// Row c (receipts refused on one RPC): right after setup's own enable confirmed, the protection status still read
// needs_funding for ~19 s. During first setup that is Finishing, never the fees card, and nothing is sent.
it('during first setup, a confirmed enable with a status still reading needs_funding keeps Finishing: no fees card, nothing sent',async()=>{
 const {readSetupStatus}=await import('./useSetupStatus');
 vi.mocked(readSetupStatus).mockImplementation(async()=>({protection:{ready:false,status:'needs_funding',chain:'base'}}) as never);
 const enable=vi.fn(async()=>{});
 await mount({plan:vi.fn(async()=>shortOfFees),enable});
 for(let i=0;i<4;i++)await step(PROTECTION_RECHECK_MS);
 expect(text()).toContain('Finishing your setup.');
 expect(text()).not.toContain('Your protection wallet needs fees.');
 expect(enable).not.toHaveBeenCalled();
});

/** The setup page after setup was seen ready once: the follow-up behaves as on 1c3251c. */
const mountAfterSetup=async(protection:unknown)=>{
 flags.ready=true;
 await mount(protection);
 flags.ready=false;
 await step(60_000);
};

it('after setup, a protection wallet short of fees on the agent’s-wallet route shows its card at once: Add fees, nothing sent',async()=>{
 const {readSetupStatus}=await import('./useSetupStatus');
 vi.mocked(readSetupStatus).mockImplementation(async()=>({protection:{ready:false,status:'needs_funding',chain:'base'}}) as never);
 const enable=vi.fn(async()=>{});
 await mountAfterSetup({plan:vi.fn(async()=>shortFromAgent),enable});
 await step(PROTECTION_RECHECK_MS);
 expect(text()).not.toContain('Finishing your setup.');
 expect(text()).toContain('Your protection wallet needs fees.');
 const add=view!.root.findAllByType('button').find(b=>b.children.join('')==='Add fees');
 expect(add).toBeDefined();
 expect(text()).toContain('Check again');
 expect(enable).not.toHaveBeenCalled();
 await act(async()=>{add!.props.onClick();});
 await step(10);
 expect(enable).toHaveBeenCalledTimes(1);
});

it('after setup, an unread protection balance shows its Check again card at once, nothing sent',async()=>{
 const {readSetupStatus}=await import('./useSetupStatus');
 vi.mocked(readSetupStatus).mockImplementation(async()=>({protection:{ready:false,status:'unknown',chain:'base'}}) as never);
 const enable=vi.fn(async()=>{});
 await mountAfterSetup({plan:vi.fn(async()=>shortOfFees),enable});
 await step(PROTECTION_RECHECK_MS);
 expect(text()).not.toContain('Finishing your setup.');
 expect(text()).toContain('Check again');
 expect(enable).not.toHaveBeenCalled();
});

it('first setup keeps its words: Turn on protection, not the fees card',()=>{
 view=create(<GuardianPlanView plan={{...shortOfFees,lastEnable:'none'} as GuardianFundingPlan} busy={false} pending={false} protectionStatus="needs_funding" onEnable={()=>{}} onCheck={()=>{}}/>);
 expect(text()).toContain('Turn on protection.');
 expect(text()).toContain('Approve and turn on protection');
 expect(text()).not.toContain('Add fees');
});

it('adding a network: after a confirmed enable, a protection wallet short of fees on the agent’s-wallet route shows the card at once, nothing sent',async()=>{
 const {SetupProtection}=await import('./SetupFunding');
 const enable=vi.fn(async()=>{});
 await act(async()=>{view=create(<SetupProtection context={{chain:'base',chainId:8453,destination:scope}} live={{status:{protection:{ready:false,status:'needs_funding',chain:'base'}},recheck:vi.fn()} as unknown as LiveSetupContext} protection={{plan:vi.fn(async()=>shortFromAgent),enable} as never} navigate={()=>{}}/>);});
 await step(PROTECTION_RECHECK_MS);
 expect(text()).not.toContain('Finishing your setup.');
 expect(text()).toContain('Your protection wallet needs fees.');
 expect(enable).not.toHaveBeenCalled();
});

// The third way: a protection wallet that ran short after protection was on gets one top-up from the Safe under the setup's own
// Gas Top Up permission, as 0.1.16 did, once per shortage (never once per plan revision); then the fees card.

/** The plan before and after this page's request: afterwards it names the request it answered (lastEnableRevision). */
const answered=()=>{let sent=false;return {plan:vi.fn(async()=>(sent?{...shortOfFees,lastEnableRevision:'r1'}:shortOfFees) as GuardianFundingPlan),mark:()=>{sent=true;}};};
const shortStatus=async(status:()=>string)=>{
 const {readSetupStatus}=await import('./useSetupStatus');
 vi.mocked(readSetupStatus).mockImplementation(async()=>({protection:{ready:false,status:status(),chain:'base'}}) as never);
};

it('a short protection wallet on the setup’s own top-up route is topped up by itself once, though the plan revision keeps moving; still short a minute later, the fees card',async()=>{
 await shortStatus(()=>'needs_funding');
 let reads=0,sent=false;
 // Once the top-up is answered, every read is a new revision (gas moves), and the plan names the request it answered.
 const plan=vi.fn(async()=>(sent?{...shortOfFees,revision:`r${++reads+1}`,lastEnableRevision:'r1'}:{...shortOfFees,revision:'r1'}) as GuardianFundingPlan);
 const enable=vi.fn(async()=>{sent=true;});
 await mountAfterSetup({plan,enable});
 expect(enable).toHaveBeenCalledTimes(1);
 for(let t=0;t<180_000;t+=PROTECTION_RECHECK_MS)await step(PROTECTION_RECHECK_MS);
 expect(enable).toHaveBeenCalledTimes(1);
 // It didn't cure the shortage: the owner's card, never Finishing for good.
 expect(text()).not.toContain('Finishing your setup.');
 expect(text()).toContain('Your protection wallet needs fees.');
});

it('a top-up that cured it ends as ready; a later, separate shortage gets its own one top-up',async()=>{
 let status='needs_funding';
 await shortStatus(()=>status);
 let a=answered();
 const enable=vi.fn(async()=>{a.mark();status='healthy';});
 await mountAfterSetup({plan:a.plan,enable});
 expect(enable).toHaveBeenCalledTimes(1);
 for(let i=0;i<3;i++)await step(PROTECTION_RECHECK_MS);
 expect(kept.size).toBe(0);
 await act(async()=>view?.unmount());view=undefined;resetFinishingWaits();store.clear();
 // Weeks later, short again (a new revision; the earlier request long answered).
 status='needs_funding';
 a=answered();
 const later=vi.fn(async()=>({...shortOfFees,revision:'r9',lastEnableRevision:'r1'}) as GuardianFundingPlan);
 await mountAfterSetup({plan:later,enable});
 expect(enable).toHaveBeenCalledTimes(2);
});

it('a reload during the same shortage sends nothing more: the fees card',async()=>{
 await shortStatus(()=>'needs_funding');
 const a=answered();
 const enable=vi.fn(async()=>{a.mark();});
 await mountAfterSetup({plan:a.plan,enable});
 expect(enable).toHaveBeenCalledTimes(1);
 await act(async()=>view?.unmount());view=undefined;resetFinishingWaits();
 await mountAfterSetup({plan:a.plan,enable});
 for(let i=0;i<3;i++)await step(PROTECTION_RECHECK_MS);
 expect(enable).toHaveBeenCalledTimes(1);
 expect(text()).toContain('Your protection wallet needs fees.');
});

it('a refused automatic top-up is not sent again: the fees card',async()=>{
 await shortStatus(()=>'needs_funding');
 let refused=false;
 const plan=vi.fn(async()=>({...shortOfFees,...(refused?{lastEnable:'refused',lastEnableRevision:'r1'}:{})}) as GuardianFundingPlan);
 const enable=vi.fn(async()=>{refused=true;});
 await mountAfterSetup({plan,enable});
 for(let t=0;t<120_000;t+=PROTECTION_RECHECK_MS)await step(PROTECTION_RECHECK_MS);
 expect(enable).toHaveBeenCalledTimes(1);
 expect(text()).not.toContain('Finishing your setup.');
});

it('nothing is topped up by itself on the agent’s-wallet route, with a conversion, or during first setup',async()=>{
 await shortStatus(()=>'needs_funding');
 for(const plan of [shortFromAgent,{...shortOfFees,already_approved_by:null,conversion:{amount:'1',asset:'USDC'}} as unknown as GuardianFundingPlan]){
  const enable=vi.fn(async()=>{});
  await mountAfterSetup({plan:vi.fn(async()=>plan),enable});
  for(let i=0;i<3;i++)await step(PROTECTION_RECHECK_MS);
  expect(enable).not.toHaveBeenCalled();
  await act(async()=>view?.unmount());view=undefined;resetFinishingWaits();
 }
 // First setup (not yet seen ready): Finishing, nothing sent, as before.
 const enable=vi.fn(async()=>{});
 await mount({plan:vi.fn(async()=>shortOfFees),enable});
 for(let i=0;i<3;i++)await step(PROTECTION_RECHECK_MS);
 expect(enable).not.toHaveBeenCalled();
});

it('adding a network (the protection settings page): one top-up by itself on the setup’s own route',async()=>{
 const {SetupProtection}=await import('./SetupFunding');
 let reads=0,sent=false;
 const enable=vi.fn(async()=>{sent=true;});
 const plan=vi.fn(async()=>(sent?{...shortOfFees,revision:`r${++reads+1}`,lastEnableRevision:'r1'}:{...shortOfFees,revision:'r1'}));
 await act(async()=>{view=create(<SetupProtection context={{chain:'base',chainId:8453,destination:scope}} live={{status:{protection:{ready:false,status:'needs_funding',chain:'base'}},recheck:vi.fn()} as unknown as LiveSetupContext} protection={{plan,enable} as never} navigate={()=>{}}/>);});
 for(let t=0;t<TOP_UP_SETTLE_MS*3;t+=PROTECTION_RECHECK_MS)await step(PROTECTION_RECHECK_MS);
 expect(enable).toHaveBeenCalledTimes(1);
 expect(text()).toContain('Your protection wallet needs fees.');
});

// Orbit's once-a-day safeguard: the page's own step says it is automatic; the owner's press never does.
it('the automatic top-up is sent as automatic; the owner’s Add fees press is not',async()=>{
 await shortStatus(()=>'needs_funding');
 const a=answered();
 const enable=vi.fn(async()=>{a.mark();});
 await mountAfterSetup({plan:a.plan,enable});
 expect(enable).toHaveBeenCalledTimes(1);
 expect((enable.mock.calls[0] as unknown[])[2]).toBe(true);
 for(let i=0;i<3;i++)await step(PROTECTION_RECHECK_MS);
 await step(TOP_UP_SETTLE_MS);
 const add=view!.root.findAllByType('button').find(b=>b.children.join('')==='Add fees');
 expect(add).toBeDefined();
 await act(async()=>{add!.props.onClick();});
 await step(10);
 expect(enable).toHaveBeenCalledTimes(2);
 expect((enable.mock.calls[1] as unknown[])[2]).toBe(false);
});

it('while the safeguard holds, the fees card says why and nothing is sent by itself',async()=>{
 await shortStatus(()=>'needs_funding');
 const note='Orbit already topped up your protection wallet automatically in the last 24 hours. As its own safeguard, Orbit doesn’t do that more than once a day, so this one needs your approval.';
 const held={...shortOfFees,already_approved_by:null,held_note:note} as unknown as GuardianFundingPlan;
 const enable=vi.fn(async()=>{});
 await mountAfterSetup({plan:vi.fn(async()=>held),enable});
 for(let i=0;i<3;i++)await step(PROTECTION_RECHECK_MS);
 expect(enable).not.toHaveBeenCalled();
 expect(text()).toContain('Your protection wallet needs fees.');
 expect(text()).toContain(note);
});
