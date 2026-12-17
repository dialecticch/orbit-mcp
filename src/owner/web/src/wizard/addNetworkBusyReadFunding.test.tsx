import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import type {LiveSetupContext,GuardianFundingPlan} from './setupIntegration';
// Adding a network, after the approval ran (the screen after execution): while Orbit waits on the watchdog's first report it
// answers a plan read with "busy". That failed re-read keeps "Finishing your setup." and its re-checks; only the page limit
// brings the protection card with Check again, and a later failed read does not bring Finishing back.
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(async()=>({local_root_active:true})),consoleCall:vi.fn(async()=>({})),refusalData:()=>null}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn(async()=>({protection:{ready:false,status:'watchdog_unverified',chain:'base'}}))}));
vi.mock('./setupIntegration',()=>({exactExecution:()=>true}));
vi.mock('./setupReads',()=>({readSafeFunding:async()=>({balances:[]}),readProtection:async()=>({}),guardianPlanMatches:()=>true,setupReady:()=>false,initialPrompts:[],bridgePrompt:()=>null}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
vi.mock('./RecoveryBackup',()=>({RecoveryBackup:()=>null}));
const {SetupFunding,FINISHING_LONG_MS,PROTECTION_RECHECK_MS,resetFinishingWaits}=await import('./SetupFunding');
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;resetFinishingWaits();vi.unstubAllGlobals();vi.useRealTimers();});
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const confirmed={scope,revision:'r1',available:false,lastEnable:'confirmed',route:'already_funded',already_approved_by:'nothing_to_send',sourceAddress:'0x'+'2'.repeat(40),guardianAddress:'0x'+'3'.repeat(40),nativeSymbol:'ETH',amountBaseUnits:'0',operatorBalanceBaseUnits:'5000',operatorReserveBaseUnits:'100',estimatedFeeBaseUnits:'10',reason:'ready'} as unknown as GuardianFundingPlan;
const step=async(ms:number)=>{await act(async()=>{await vi.advanceTimersByTimeAsync(ms);for(let j=0;j<8;j++)await Promise.resolve();});};
const text=()=>JSON.stringify(view!.toJSON());
const buttons=()=>view!.root.findAllByType('button').map(b=>b.children.join(''));
it('a busy plan read during the wait keeps Finishing until the limit, then the card with Check again',async()=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval','Date']});
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 let busy=false;
 const plan=vi.fn(async()=>{if(busy)throw new Error('Another protection operation is running; check its saved status');return confirmed;});
 const recheck=vi.fn();
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck} as unknown as LiveSetupContext} protection={{plan,enable:vi.fn()} as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 await step(10);
 expect(text()).toContain('Finishing your setup.');
 busy=true;
 for(let i=0;i<10;i++){await step(PROTECTION_RECHECK_MS);
  expect(text()).toContain('Finishing your setup.');expect(text()).not.toContain('hasn’t reported yet');}
 expect(plan.mock.calls.length).toBeGreaterThan(5);
 expect(recheck.mock.calls.length).toBeGreaterThan(5);
 await step(FINISHING_LONG_MS);
 expect(text()).not.toContain('Finishing your setup.');
 expect(text()).toContain('Protection is running but hasn’t reported yet.');
 expect(buttons()).toContain('Check again');
 await step(60_000);
 expect(text()).not.toContain('Finishing your setup.');
});
// A read that lands between busy ones must not count as a failed enable: Finishing holds until the limit, then the card stays.
it('an occasional plan read that lands during the wait keeps Finishing until the limit, then the card stays',async()=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval','Date']});
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 let n=0;
 const plan=vi.fn(async()=>{n++;if(n>1&&n%5!==0)throw new Error('Another protection operation is running; check its saved status');return confirmed;});
 const recheck=vi.fn();
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck} as unknown as LiveSetupContext} protection={{plan,enable:vi.fn()} as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 await step(10);
 const seen:string[]=[];
 const total=FINISHING_LONG_MS+120_000;
 for(let t=0;t<total;t+=1000){await step(1000);const s=text().includes('Finishing your setup.')?'F':text().includes('hasn’t reported yet')?'C':'?';if(seen[seen.length-1]?.[0]!==s)seen.push(s+'@'+t);}
 expect(seen).toEqual(['F@0',`C@${FINISHING_LONG_MS-1000}`]);
 expect(text()).toContain('Protection is running but hasn’t reported yet.');
 expect(buttons()).toContain('Check again');
});
// The approval's transaction lands and the identity changes on the same network: what the last plan said about the enable
// carries over, so a busy read right after still keeps Finishing (bounded) instead of the card.
it('a changed transaction on the same network with a busy read keeps Finishing until the limit',async()=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval','Date']});
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 let busy=false;
 const plan=vi.fn(async()=>{if(busy)throw new Error('Another protection operation is running; check its saved status');return confirmed;});
 const recheck=vi.fn();
 const page=(hash:string)=><SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:hash}} live={{recheck} as unknown as LiveSetupContext} protection={{plan,enable:vi.fn()} as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>;
 await act(async()=>{view=create(page('0x'+'4'.repeat(64)));});
 await step(10);
 expect(text()).toContain('Finishing your setup.');
 busy=true;
 await act(async()=>{view!.update(page('0x'+'5'.repeat(64)));});
 for(let i=0;i<10;i++){await step(PROTECTION_RECHECK_MS);
  expect(text()).toContain('Finishing your setup.');expect(text()).not.toContain('hasn’t reported yet');}
 await step(FINISHING_LONG_MS);
 expect(text()).toContain('Protection is running but hasn’t reported yet.');
 expect(buttons()).toContain('Check again');
});
// The page above mounts this screen again when the approval lands (seen in a real browser): the new mount starts with no
// plan, and a busy read must still keep the wait, not bring the card at once.
it('a new mount after the transaction lands with a busy read keeps the wait until the limit',async()=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval','Date']});
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 let busy=false;
 const plan=vi.fn(async()=>{if(busy)throw new Error('Another protection operation is running; check its saved status');return confirmed;});
 const recheck=vi.fn();
 const page=(hash:string)=><SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:hash}} live={{recheck} as unknown as LiveSetupContext} protection={{plan,enable:vi.fn()} as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>;
 await act(async()=>{view=create(page('0x'+'6'.repeat(64)));});
 await step(10);
 expect(text()).toContain('Finishing your setup.');
 busy=true;
 await act(async()=>view!.unmount());
 await act(async()=>{view=create(page('0x'+'7'.repeat(64)));});
 for(let i=0;i<10;i++){await step(PROTECTION_RECHECK_MS);
  expect(text()).toContain('Finishing your setup.');expect(text()).not.toContain('hasn’t reported yet');}
 await step(FINISHING_LONG_MS);
 expect(text()).toContain('Protection is running but hasn’t reported yet.');
 expect(buttons()).toContain('Check again');
});
// The page above can mount this screen again while it waits (seen in a real browser): the limit counts from when Finishing
// first showed for this network, so a new mount neither restarts the wait nor takes the card away once it showed.
it('a new mount during the wait keeps counting from the first Finishing, and a new mount after the limit keeps the card',async()=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval','Date']});
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 let busy=false;
 const plan=vi.fn(async()=>{if(busy)throw new Error('Another protection operation is running; check its saved status');return confirmed;});
 const recheck=vi.fn();
 const page=(hash:string)=><SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:hash}} live={{recheck} as unknown as LiveSetupContext} protection={{plan,enable:vi.fn()} as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>;
 await act(async()=>{view=create(page('0x'+'8'.repeat(64)));});
 await step(10);
 expect(text()).toContain('Finishing your setup.');
 busy=true;
 await step(FINISHING_LONG_MS/2);
 await act(async()=>view!.unmount());
 await act(async()=>{view=create(page('0x'+'8'.repeat(64)));});
 await step(10);
 expect(text()).toContain('Finishing your setup.');
 await step(FINISHING_LONG_MS/2+PROTECTION_RECHECK_MS);
 expect(text()).toContain('Protection is running but hasn’t reported yet.');
 expect(buttons()).toContain('Check again');
 await act(async()=>view!.unmount());
 await act(async()=>{view=create(page('0x'+'8'.repeat(64)));});
 for(let i=0;i<5;i++){await step(PROTECTION_RECHECK_MS);
  expect(text()).not.toContain('Finishing your setup.');expect(text()).toContain('hasn’t reported yet');}
 expect(buttons()).toContain('Check again');
});
