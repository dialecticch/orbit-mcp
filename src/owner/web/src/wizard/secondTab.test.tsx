import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import {parseEther} from 'viem';
import type {LiveSetupContext,GuardianFundingPlan} from './setupIntegration';
// Seen in a real browser on 19 Dec (issues 322 and 323), with tabs of one browser sharing localStorage but each with its
// own sessionStorage: three tabs sent the same funding figure three times while the first transfer waited, and two
// setup tabs reloaded with the watchdog stopped sent four protection starts (one tab sent two). Every tab and mount of a
// browser now waits on the one send or start already made.
const w=vi.hoisted(()=>({connected:true,chainId:8453,send:vi.fn(),switch:vi.fn(),open:vi.fn()}));
vi.mock('wagmi',async()=>{const {createContext}=await import('react');return {
 WagmiContext:createContext({}),
 useAccount:()=>({isConnected:w.connected,chainId:w.chainId,connector:{id:'injected'}}),
 useSendTransaction:()=>({sendTransactionAsync:(...a:unknown[])=>w.send(...a)}),
 useSwitchChain:()=>({switchChainAsync:(...a:unknown[])=>w.switch(...a)})};});
vi.mock('@rainbow-me/rainbowkit',()=>({useConnectModal:()=>({openConnectModal:w.open})}));
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(async()=>({local_root_active:true})),consoleCall:vi.fn(async()=>({})),refusalData:()=>null}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn(async()=>({protection:{ready:false,status:'needs_watchdog',chain:'base'}}))}));
vi.mock('./setupIntegration',()=>({exactExecution:()=>true}));
vi.mock('./setupReads',()=>({readSafeFunding:async()=>({balances:[]}),readProtection:async()=>({}),guardianPlanMatches:()=>true,protectionReady:()=>false,setupReady:()=>false,initialPrompts:[],bridgePrompt:()=>null}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
vi.mock('./RecoveryBackup',()=>({RecoveryBackup:()=>null}));
const {FundFromWallet,FUND_HOLD_MS}=await import('./FundFromWallet');
const {SetupFunding,GuardianPlanView,PROTECTION_RECHECK_MS,FINISHING_LONG_MS,resetFinishingWaits,readAutoStart}=await import('./SetupFunding');
const {readSetupStatus}=await import('./useSetupStatus');

/** One browser: localStorage shared by every tab; each tab its own sessionStorage. */
const shared=new Map<string,string>();
const storage=(m:Map<string,string>)=>({getItem:(k:string)=>m.get(k)??null,setItem:(k:string,v:string)=>{m.set(k,v);},removeItem:(k:string)=>{m.delete(k);}});
let win:EventTarget;
/** Another tab's write reaches this one as a storage event, as browsers send it. */
const storageEvent=(key:string)=>act(async()=>{win.dispatchEvent(Object.assign(new Event('storage'),{key}));});
const newTab=()=>vi.stubGlobal('sessionStorage',storage(new Map()));
const views:ReactTestRenderer[]=[];
beforeEach(()=>{shared.clear();win=new EventTarget();
 vi.stubGlobal('localStorage',storage(shared));vi.stubGlobal('window',win);newTab();
 w.connected=true;w.chainId=8453;w.send=vi.fn(async()=>'0x'+'ab'.repeat(32));w.switch=vi.fn();w.open=vi.fn();});
afterEach(async()=>{for(const v of views.splice(0))await act(async()=>v.unmount());resetFinishingWaits();vi.unstubAllGlobals();vi.useRealTimers();vi.mocked(readSetupStatus).mockReset();});
const json=(v:ReactTestRenderer)=>JSON.stringify(v.toJSON());
const sendButton=(v:ReactTestRenderer)=>v.root.findAllByType('button').find(b=>[b.props.children].flat().join('').endsWith('from your wallet'));

// 322: the funding button.
const TO='0x'+'2'.repeat(40);
const fundTab=async(balance='0')=>{newTab();let v!:ReactTestRenderer;await act(async()=>{v=create(<FundFromWallet chain="base" to={TO} amount="0.007 ETH" balance={balance}/>);});views.push(v);return v;};
const fundKey=`orbit:fund-sent:base:${TO.toLowerCase()}`;

it('322: three tabs, one send: the tab open before and the tab opened after offer nothing',async()=>{
 const a=await fundTab(),b=await fundTab();
 expect(sendButton(b)).toBeDefined();
 await act(async()=>{await sendButton(a)!.props.onClick();});
 expect(w.send).toHaveBeenCalledTimes(1);
 expect(w.send).toHaveBeenCalledWith({to:TO,value:parseEther('0.007'),chainId:8453});
 await storageEvent(fundKey);
 expect(sendButton(b)).toBeUndefined();
 expect(json(b)).toContain('Sent, waiting for it to arrive.');
 const c=await fundTab();
 expect(sendButton(c)).toBeUndefined();
 expect(json(c)).toContain('Sent, waiting for it to arrive.');
 expect(w.send).toHaveBeenCalledTimes(1);
});

it('322: a tab that still shows the button (no event yet) reads the hold again on click and sends nothing',async()=>{
 const a=await fundTab(),b=await fundTab();
 await act(async()=>{await sendButton(a)!.props.onClick();});
 await act(async()=>{await sendButton(b)!.props.onClick();});
 expect(w.send).toHaveBeenCalledTimes(1);
 expect(json(b)).toContain('Sent, waiting for it to arrive.');
});

it('322: a rejected wallet request, or one refused before sending, sets no hold in any tab',async()=>{
 const a=await fundTab();
 w.send=vi.fn(async()=>{throw Object.assign(new Error('User rejected the request.'),{name:'UserRejectedRequestError'});});
 await act(async()=>{await sendButton(a)!.props.onClick();});
 w.send=vi.fn(async()=>{throw Object.assign(new Error('x'),{name:'SendTransactionError',cause:Object.assign(new Error('y'),{name:'ChainMismatchError'})});});
 await act(async()=>{await sendButton(a)!.props.onClick();});
 expect(shared.has(fundKey)).toBe(false);
 const b=await fundTab();
 expect(sendButton(b)).toBeDefined();
 expect(sendButton(a)).toBeDefined();
});

it('322: released when the balance rises, or after the hold window: a tab opened then offers the send again',async()=>{
 const a=await fundTab();
 await act(async()=>{await sendButton(a)!.props.onClick();});
 expect(sendButton(await fundTab())).toBeUndefined();
 expect(sendButton(await fundTab('7000000000000000'))).toBeDefined();
 expect(shared.has(fundKey)).toBe(false);
 vi.useFakeTimers({toFake:['Date']});
 const c=await fundTab();
 await act(async()=>{await sendButton(c)!.props.onClick();});
 expect(sendButton(await fundTab())).toBeUndefined();
 vi.setSystemTime(Date.now()+FUND_HOLD_MS);
 expect(sendButton(await fundTab())).toBeDefined();
});

it('322: the shared hold holds exactly the fields the tab-only one held: figure, transfer hash, time, balance',async()=>{
 const a=await fundTab();
 await act(async()=>{await sendButton(a)!.props.onClick();});
 expect([...shared.keys()]).toEqual([fundKey]);
 expect(Object.keys(JSON.parse(shared.get(fundKey)!)).sort()).toEqual(['at','balance','hash','value']);
});

// 323: the automatic protection start.
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const key=`${scope.safe}:${scope.chainId}:${scope.address}`;
const base={scope,revision:'r1',available:true,lastEnable:'confirmed',lastEnableRevision:'r0',route:'already_funded',already_approved_by:'nothing_to_send',sourceAddress:'0x'+'2'.repeat(40),guardianAddress:'0x'+'3'.repeat(40),nativeSymbol:'ETH',amountBaseUnits:'0',operatorBalanceBaseUnits:'5000',operatorReserveBaseUnits:'100',estimatedFeeBaseUnits:'10',reason:'ready'} as unknown as GuardianFundingPlan;
const step=async(ms:number)=>{await act(async()=>{await vi.advanceTimersByTimeAsync(ms);for(let j=0;j<8;j++)await Promise.resolve();});};
/** A setup tab (or a reload of one): its own sessionStorage, the browser's localStorage. */
const setupTab=async(protection:unknown)=>{
 newTab();let v!:ReactTestRenderer;
 await act(async()=>{v=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:vi.fn()} as unknown as LiveSetupContext} protection={protection as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 views.push(v);await step(10);return v;
};
/** The watchdog stopped after protection was on; a start moves the plan to a new revision, as Orbit gave (19 Dec
 *  harness: r1 -> r2 after the start, then r2 on every read). */
const stopped=()=>{
 let started=false;
 vi.mocked(readSetupStatus).mockImplementation(async()=>({protection:{ready:false,status:'needs_watchdog',chain:'base'}}) as never);
 const plan=vi.fn(async()=>({...base,revision:started?'r2':'r1'}) as GuardianFundingPlan);
 const enable=vi.fn(async()=>{started=true;});
 return {plan,enable};
};
beforeEach(()=>{vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval','Date']});});

it('323: two setup tabs reloaded with the watchdog stopped send one start in total',async()=>{
 const p=stopped();
 await setupTab(p);await setupTab(p);
 for(let i=0;i<6;i++)await step(PROTECTION_RECHECK_MS);
 expect(p.enable).toHaveBeenCalledTimes(1);
 expect(readAutoStart(key)?.revision).toBe('r1');
});

it('323: one tab sends one start, though the page mounts again after it was accepted',async()=>{
 const p=stopped();
 const a=await setupTab(p);
 await act(async()=>a.unmount());views.splice(views.indexOf(a),1);
 await setupTab(p);
 for(let i=0;i<6;i++)await step(PROTECTION_RECHECK_MS);
 expect(p.enable).toHaveBeenCalledTimes(1);
});

it('323: a start that answers an error leaves no record: the next mount sends',async()=>{
 const p=stopped();
 p.enable.mockImplementationOnce(async()=>{throw new Error('Protection request outcome is unverified. Check the saved request.');});
 const a=await setupTab(p);
 expect(p.enable).toHaveBeenCalledTimes(1);
 expect(readAutoStart(key)).toBeNull();
 await act(async()=>a.unmount());views.splice(views.indexOf(a),1);
 await setupTab(p);
 expect(p.enable).toHaveBeenCalledTimes(2);
 expect(readAutoStart(key)).not.toBeNull();
});

it('323: the record counts for FINISHING_LONG_MS, and protection reading on clears it',async()=>{
 const p=stopped();
 const a=await setupTab(p);
 await act(async()=>a.unmount());views.splice(views.indexOf(a),1);
 await step(FINISHING_LONG_MS);
 await setupTab(p);
 expect(p.enable).toHaveBeenCalledTimes(2);
 vi.mocked(readSetupStatus).mockImplementation(async()=>({protection:{ready:false,status:'healthy',chain:'base'}}) as never);
 await setupTab(p);
 expect(readAutoStart(key)).toBeNull();
});

it('323: the owner’s own buttons send as before with a record present, and write none',async()=>{
 shared.set(`orbit:protection-auto:${key}`,JSON.stringify({revision:'r9',at:Date.now()}));
 // Turn on (first-setup words) and Add fees call onEnable; Start again calls onStartAgain; Check again is a read.
 const calls={enable:0,start:0,check:0};
 const shortOfFees={...base,route:'safe_permission',already_approved_by:'setup_permission',amountBaseUnits:'1000'} as unknown as GuardianFundingPlan;
 for(const [plan,status,label,count] of [
  [{...shortOfFees,lastEnable:'none'},'needs_funding','Approve and turn on protection','enable'],
  [shortOfFees,'needs_funding','Add fees','enable'],
  [{...base,lastEnable:'watchdog_start_failed',watchdog_start_failed:true},'needs_watchdog','Try again','start'],
  [shortOfFees,'needs_funding','Check again','check']] as const){
  const v=create(<GuardianPlanView plan={plan as GuardianFundingPlan} busy={false} pending={false} protectionStatus={status} onEnable={()=>{calls.enable++;}} onStartAgain={()=>{calls.start++;}} onCheck={()=>{calls.check++;}}/>);
  const b=v.root.findAllByType('button').find(x=>[x.props.children].flat().join('')===label);
  expect(b,label).toBeDefined();
  expect(b!.props.disabled,label).toBeFalsy();
  act(()=>{b!.props.onClick();});
  expect(calls[count],label).toBeGreaterThan(0);
  v.unmount();
 }
 expect(calls).toEqual({enable:2,start:1,check:1});
 // The owner's click through the page's guard sends and leaves the record as it was.
 vi.mocked(readSetupStatus).mockImplementation(async()=>({protection:{ready:false,status:'needs_funding',chain:'base'}}) as never);
 const enable=vi.fn(async()=>{});
 const v=await setupTab({plan:vi.fn(async()=>shortOfFees),enable});
 await step(PROTECTION_RECHECK_MS);
 const add=v.root.findAllByType('button').find(x=>[x.props.children].flat().join('')==='Add fees');
 expect(add).toBeDefined();
 await act(async()=>{add!.props.onClick();});await step(10);
 expect(enable).toHaveBeenCalledTimes(1);
 expect(JSON.parse(shared.get(`orbit:protection-auto:${key}`)!).revision).toBe('r9');
});
