import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import type {LiveSetupContext,GuardianFundingPlan} from './setupIntegration';
const status=vi.hoisted(()=>({now:'needs_funding',more:{} as object}));
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(async()=>({local_root_active:true})),consoleCall:vi.fn(async()=>({})),refusalData:()=>null}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn(async()=>({protection:{status:status.now,...status.more}}))}));
vi.mock('./setupIntegration',()=>({exactExecution:()=>true}));
vi.mock('./setupReads',()=>({readSafeFunding:async()=>({}),readProtection:async()=>({}),guardianPlanMatches:()=>true,setupReady:()=>status.now==='healthy',protectionReady:()=>status.now==='healthy',initialPrompts:[],bridgePrompt:()=>null}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
vi.mock('./ProtectionRestartCard',async original=>({...await original<typeof import('./ProtectionRestartCard')>(),ProtectionRestartCard:()=>'restart card'}));
vi.mock('./RecoveryBackup',()=>({RecoveryBackup:()=>null,backupHoldsSetup:()=>false,backupAskedAfterSetup:()=>false}));
const {SetupFunding,WAITING_GAS_RECHECK_MS,FINISHING_LONG_MS}=await import('./SetupFunding');
const {readSetupStatus}=await import('./useSetupStatus');

// The owner's press paid the protection wallet's fees, and the one status read after it couldn't reach the network. The
// step asks for the status again by itself; what it may send stays the same: one start, for a plan with nothing to send.
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const toPay={scope,revision:'r1',available:true,lastEnable:'none',route:'operator_native',already_approved_by:null,sourceAddress:'0x'+'2'.repeat(40),guardianAddress:'0x'+'3'.repeat(40),nativeSymbol:'ETH',amountBaseUnits:'100',operatorBalanceBaseUnits:'1000',operatorReserveBaseUnits:'100',estimatedFeeBaseUnits:'10',reason:'ready'} as unknown as GuardianFundingPlan;
const paid={...toPay,revision:'r2',route:'already_funded',already_approved_by:'nothing_to_send',amountBaseUnits:'0',lastEnable:'confirmed',lastEnableRevision:'r1'} as unknown as GuardianFundingPlan;
const live={recheck:()=>{},status:null} as unknown as LiveSetupContext;
let view:ReactTestRenderer,now:GuardianFundingPlan,enable:ReturnType<typeof vi.fn>,resend:ReturnType<typeof vi.fn>;
const flush=async()=>{for(let i=0;i<10;i++)await act(async()=>{await Promise.resolve();});};
const wait=async(ms:number)=>{for(let t=0;t<ms;t+=1_000){await act(async()=>{vi.advanceTimersByTime(1_000);});await flush();}};
const text=()=>JSON.stringify(view.toJSON());
const reads=()=>vi.mocked(readSetupStatus).mock.calls.length;
const sent=()=>enable.mock.calls.map(c=>(c[1] as GuardianFundingPlan).revision);
const open=async(plan:()=>Promise<GuardianFundingPlan>=async()=>now)=>{
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={live} protection={{plan,enable,resend} as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});await flush();
};
const press=async(label:string)=>{const button=view.root.findAllByType('button').find(b=>b.children.join('')===label)!;await act(async()=>{button.props.onClick();});await flush();};
/** The owner approves; the payment goes out, and Orbit can't read the status right after it. */
const paidButUnread=async(after:GuardianFundingPlan=paid)=>{
 await open();
 enable.mockImplementationOnce(async()=>{now=after;status.now='unknown';});
 await press('Approve and turn on protection');
 expect(sent()).toEqual(['r1']);
};
beforeEach(()=>{
 vi.useFakeTimers();const kept=()=>{const m=new Map<string,string>();return {getItem:(k:string)=>m.get(k)??null,setItem:(k:string,v:string)=>void m.set(k,v),removeItem:(k:string)=>void m.delete(k)};};
 vi.stubGlobal('sessionStorage',kept());vi.stubGlobal('localStorage',kept());
 status.now='needs_funding';status.more={};now=toPay;enable=vi.fn(async()=>{});resend=vi.fn(async()=>{});vi.mocked(readSetupStatus).mockClear();
});
afterEach(async()=>{await act(async()=>view?.unmount());vi.useRealTimers();vi.unstubAllGlobals();});

it('asks for the status again, and turns protection on once when it can be read',async()=>{
 await paidButUnread();expect(text()).toContain('Finishing your setup.');status.now='needs_watchdog';
 await wait(WAITING_GAS_RECHECK_MS+1_000);expect(sent()).toEqual(['r1','r2']);
 // Still waiting for the first check: nothing is sent a second time.
 status.now='watchdog_unverified';await wait(120_000);expect(sent()).toEqual(['r1','r2']);
});
it('moves on without sending anything when protection is on already',async()=>{
 await paidButUnread();expect(text()).toContain('Finishing your setup.');status.now='healthy';
 await wait(WAITING_GAS_RECHECK_MS+1_000);
 expect(text()).not.toContain('Finishing your setup.');expect(sent()).toEqual(['r1']);
});
it('keeps asking at that pace while the status can’t be read, and sends nothing',async()=>{
 await paidButUnread();expect(text()).toContain('Finishing your setup.');const before=reads();
 await wait(4*WAITING_GAS_RECHECK_MS+1_000);
 expect(reads()-before).toBe(4);expect(sent()).toEqual(['r1']);
 // The list still ends after its limit.
 await wait(FINISHING_LONG_MS);expect(text()).not.toContain('Finishing your setup.');expect(sent()).toEqual(['r1']);
});
it('shows the card with its button when that start fails, and starts nothing again by itself',async()=>{
 await paidButUnread();status.now='needs_watchdog';
 enable.mockImplementationOnce(async()=>{now={...paid,revision:'r3',watchdog_start_failed:true};});
 await wait(WAITING_GAS_RECHECK_MS+1_000);expect(sent()).toEqual(['r1','r2']);
 expect(text()).toContain('Setup is done, but protection didn’t start.');
 status.now='unknown';await wait(300_000);
 expect(sent()).toEqual(['r1','r2']);expect(text()).toContain('Setup is done, but protection didn’t start.');
});
it('never reads the status twice at once, however slow the answer is',async()=>{
 await paidButUnread();const before=reads();let going=0,most=0;
 vi.mocked(readSetupStatus).mockImplementation((async()=>{going++;most=Math.max(most,going);await new Promise(done=>setTimeout(done,40_000));going--;return {protection:{status:'unknown'}};}) as never);
 await wait(300_000);
 vi.mocked(readSetupStatus).mockImplementation((async()=>({protection:{status:status.now,...status.more}})) as never);
 expect(most).toBe(1);expect(reads()-before).toBeGreaterThan(3);expect(sent()).toEqual(['r1']);
});
it.each([['turned off by the person','needs_watchdog',{turned_off:true}],['turned off, and not readable','unknown',{turned_off:true}],['stuck','watchdog_stuck',{}]])('starts nothing by itself when protection is %s',async(_what,next,more)=>{
 await paidButUnread();status.now=next;status.more=more;
 await wait(300_000);expect(sent()).toEqual(['r1']);expect(resend).not.toHaveBeenCalled();
});
const pending={...toPay,available:false,lastEnable:'pending',lastEnableRevision:'r1',transactionHash:'0x'+'a'.repeat(64),transfer_state:'not_on_network'} as unknown as GuardianFundingPlan;
it('leaves an open payment to the owner’s Check again',async()=>{
 await paidButUnread(pending);
 await wait(300_000);expect(sent()).toEqual(['r1']);expect(resend).not.toHaveBeenCalled();
 // While the status can't be read, the button only reads. Once it can, the payment's card is back, with its own button.
 await press('Check again');expect(resend).not.toHaveBeenCalled();
 status.now='needs_funding';await wait(WAITING_GAS_RECHECK_MS+1_000);expect(resend).not.toHaveBeenCalled();
 await press('Check again');expect(resend).toHaveBeenCalledOnce();expect(resend.mock.calls[0][1]).toMatchObject({revision:'r1'});expect(sent()).toEqual(['r1']);
});
it('sends nothing while the outcome of the payment is unknown',async()=>{
 await paidButUnread({...pending,lastEnable:'unknown',transactionHash:undefined} as unknown as GuardianFundingPlan);
 await wait(300_000);expect(sent()).toEqual(['r1']);expect(resend).not.toHaveBeenCalled();
});
it('a start that Orbit answered with an error isn’t repeated for the same plan',async()=>{
 now={...paid,lastEnable:'none',lastEnableRevision:undefined} as unknown as GuardianFundingPlan;status.now='unknown';
 enable.mockImplementation(async()=>{throw new Error('no');});
 await open();await wait(300_000);expect(sent()).toEqual(['r2']);
});
// Paid from the Orbit wallet under the setup permission, the one start here that moves money: after it, a new plan
// revision on every read never makes the page start again.
it.each([['confirmed'],['pending']])('asks once under the setup permission when each read after it brings a new revision (%s)',async answered=>{
 let read=0;status.now='unknown';
 const plan=vi.fn(async()=>({...toPay,route:'safe_permission',already_approved_by:'setup_permission',...(enable.mock.calls.length?{revision:`s${++read}`,lastEnable:answered,lastEnableRevision:'r1'}:{})}) as unknown as GuardianFundingPlan);
 await open(plan);expect(sent()).toEqual(['r1']);
 const before=read;await wait(300_000);
 expect(read-before).toBeGreaterThan(10);expect(sent()).toEqual(['r1']);expect(resend).not.toHaveBeenCalled();
});
