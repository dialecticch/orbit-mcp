import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {renderToStaticMarkup} from 'react-dom/server';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import type {LiveSetupContext,GuardianFundingPlan} from './setupIntegration';
import {getReviewedBatchStatus,consoleCall} from '../api';
import {readSetupStatus} from './useSetupStatus';
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(async()=>({local_root_active:true})),consoleCall:vi.fn(async()=>({})),refusalData:(e:{body?:{data?:unknown}}|null)=>(e?.body?.data as object|undefined)??null}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn(async()=>({protection:{status:'watchdog_unverified'}}))}));
vi.mock('./setupIntegration',()=>({exactExecution:()=>true}));
vi.mock('./setupReads',()=>({readSafeFunding:async()=>({}),readProtection:async()=>({}),guardianPlanMatches:()=>true,setupReady:()=>false,initialPrompts:[],bridgePrompt:()=>null}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
vi.mock('./RecoveryBackup',()=>({RecoveryBackup:()=>null}));
const {SetupFunding,GuardianPlanView,PROTECTION_RECHECK_MS,START_FAILED_TITLE,START_FAILED_LINE,START_FAILED_RETRY}=await import('./SetupFunding');
// #209: the protection wallet was funded but its watchdog didn't start. Nothing is on its way, so the page must not
// hold "Finishing your setup." or re-check every 4 s; it says so in plain words and offers one Try again, which asks
// Orbit once to start the watchdog (same revision) and then reads again.
let view:ReactTestRenderer;
const store=new Map<string,string>();
beforeEach(()=>{store.clear();vi.stubGlobal('sessionStorage',{getItem:(k:string)=>store.get(k)??null,setItem:(k:string,v:string)=>void store.set(k,v),removeItem:(k:string)=>void store.delete(k)});
 vi.mocked(consoleCall).mockReset().mockImplementation(async()=>({}));vi.mocked(getReviewedBatchStatus).mockImplementation(async()=>({local_root_active:true}) as never);});
afterEach(async()=>{await act(async()=>view?.unmount());vi.useRealTimers();vi.unstubAllGlobals();vi.clearAllMocks();});
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const failed={scope,revision:'r1',available:false,lastEnable:'confirmed',watchdog_start_failed:true,route:'already_funded',already_approved_by:'nothing_to_send',sourceAddress:'0x'+'2'.repeat(40),guardianAddress:'0x'+'3'.repeat(40),nativeSymbol:'ETH',amountBaseUnits:'100',operatorReserveBaseUnits:'100',estimatedFeeBaseUnits:'10',reason:'ready'} as GuardianFundingPlan;
type Transport={plan:()=>Promise<GuardianFundingPlan>;enable:(...a:unknown[])=>Promise<unknown>;startAgain?:(...a:unknown[])=>Promise<void>};
const flush=async()=>{for(let i=0;i<8;i++)await act(async()=>{await Promise.resolve();});};
const mount=async(protection:Transport)=>{
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:()=>{}} as LiveSetupContext} protection={protection as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 await flush();
};
const text=()=>JSON.stringify(view.toJSON());
const button=(label:string)=>view.root.findAllByType('button').find(b=>b.children.join('')===label);

it('shows plain words and one Try again, before any status card',()=>{
 const onStartAgain=vi.fn();
 const html=renderToStaticMarkup(<GuardianPlanView plan={failed} busy={false} pending={false} onEnable={()=>{}} onCheck={()=>{}} onStartAgain={onStartAgain} protectionStatus="watchdog_unverified"/>);
 expect(html).toContain(START_FAILED_TITLE);
 expect(html).toContain(START_FAILED_LINE);
 expect(html).toContain(`>${START_FAILED_RETRY}</button>`);
 // Settled wording: "Nothing was sent." after "Setup is done" could read as the funding not being sent.
 expect([START_FAILED_TITLE,START_FAILED_LINE,START_FAILED_RETRY]).toEqual(['Setup is done, but protection didn’t start.','Try again to start it.','Try again']);
 expect(html).not.toContain('Nothing was sent');
 expect(html).toContain('data-enable="start-failed"');
 expect(html.match(/<button/g)).toHaveLength(1);
 expect(html).not.toMatch(/watchdog_|guardian|revision/i);
});

it('leaves “Finishing your setup.”, stops the 4 s re-checks, and Try again starts the watchdog once',async()=>{
 vi.useFakeTimers({toFake:['setInterval','clearInterval','setTimeout','clearTimeout','Date']});
 const plan=vi.fn(async()=>failed);
 let release!:()=>void;
 const startAgain=vi.fn(()=>new Promise<void>(r=>{release=r;}));
 const enable=vi.fn(async()=>{});
 await mount({plan,enable,startAgain});
 expect(text()).not.toContain('Finishing your setup.');
 expect(text()).toContain(START_FAILED_TITLE);
 expect(text()).not.toMatch(/watchdog_|guardian|revision/i);
 const reads=plan.mock.calls.length;
 // Two 4 s periods pass without a read. The slower checks are separate and stay: the 10 s plan freshness read
 // (an already-funded plan can go stale) and the 15 s "not on yet" check.
 await act(async()=>{vi.advanceTimersByTime(PROTECTION_RECHECK_MS*2);});
 await flush();
 expect(plan.mock.calls.length).toBe(reads);
 // A double click while the first is on its way asks once.
 await act(async()=>{button(START_FAILED_RETRY)!.props.onClick();button(START_FAILED_RETRY)!.props.onClick();});
 expect(startAgain).toHaveBeenCalledOnce();
 expect((startAgain.mock.calls[0] as unknown[])[1]).toMatchObject({revision:'r1'});
 expect(button(START_FAILED_RETRY)!.props.disabled).toBe(true);
 await act(async()=>{release();});
 await flush();
 expect(plan.mock.calls.length).toBeGreaterThan(reads);
 expect(enable).not.toHaveBeenCalled();
});

it('a Try again that Orbit refuses shows its sentence until the next try starts',async()=>{
 let release!:()=>void;
 const startAgain=vi.fn().mockRejectedValueOnce(Object.assign(new Error('boom'),{body:{data:{owner_words:'Orbit’s own sentence.'}}})).mockImplementationOnce(()=>new Promise<void>(r=>{release=r;}));
 await mount({plan:vi.fn(async()=>failed),enable:vi.fn(async()=>{}),startAgain});
 await act(async()=>{await button(START_FAILED_RETRY)!.props.onClick();});await flush();
 expect(text()).toContain('Orbit’s own sentence.');expect(text()).not.toContain('boom');
 await act(async()=>{void button(START_FAILED_RETRY)!.props.onClick();});
 expect(text()).not.toContain('Orbit’s own sentence.');expect(text()).toContain(START_FAILED_LINE);
 await act(async()=>release());await flush();
});

it('a Try again that fails stays quiet and shows the card again',async()=>{
 const startAgain=vi.fn(async()=>{throw new Error('boom');});
 await mount({plan:vi.fn(async()=>failed),enable:vi.fn(async()=>{}),startAgain});
 await act(async()=>{await button(START_FAILED_RETRY)!.props.onClick();});
 await flush();
 expect(startAgain).toHaveBeenCalledOnce();
 expect(text()).toContain(START_FAILED_TITLE);
 expect(text()).not.toContain('boom');
 expect(button(START_FAILED_RETRY)!.props.disabled).toBe(false);
});

it('the tab that sent the enable clears its pending marker on lastEnable watchdog_start_failed and shows the card',async()=>{
 // Security recheck of orbit-mcp 8668435: plan reads now report lastEnable 'watchdog_start_failed'. The sending tab
 // must not keep pending and show "Turning on protection." in place of the card.
 store.set('orbit:setup-enable:base-safe:8453:'+scope.address,JSON.stringify({revision:'r1'}));
 const reported={...failed,lastEnable:'watchdog_start_failed',lastEnableRevision:'r1'} as GuardianFundingPlan;
 await mount({plan:vi.fn(async()=>reported),enable:vi.fn(async()=>{}),startAgain:vi.fn(async()=>{})});
 expect(text()).toContain(START_FAILED_TITLE);
 expect(text()).not.toContain('Turning on protection');
 expect(store.has('orbit:setup-enable:base-safe:8453:'+scope.address)).toBe(false);
});

it('an automatic enable that answers watchdog_start_failed is not sent again when the revision changes',async()=>{
 // Browser run on orbit-mcp 8668435: each failed start writes a new revision, and the page sent Enable again on every
 // new revision (5 watchdog starts, no click). After a failed start only Try again may start it again.
 const ready={...failed,available:true,lastEnable:'none',watchdog_start_failed:false,revision:'r0',amountBaseUnits:'0',operatorBalanceBaseUnits:'5000'} as unknown as GuardianFundingPlan;
 // Orbit reports the watchdog as not running yet (not "unverified"), as in the browser run.
 vi.mocked(readSetupStatus).mockImplementation(async()=>({protection:{status:'needs_watchdog'}}) as never);
 let sent=0;
 const plan=vi.fn(async()=>(sent===0?ready:{...ready,revision:`r${sent}`,lastEnable:'watchdog_start_failed',lastEnableRevision:`r${sent-1}`,watchdog_start_failed:true}) as GuardianFundingPlan);
 const enable=vi.fn(async()=>{sent++;});
 const startAgain=vi.fn(async()=>{});
 await mount({plan,enable,startAgain});
 for(let i=0;i<4;i++)await flush();
 expect(enable).toHaveBeenCalledOnce();
 expect(text()).toContain(START_FAILED_TITLE);
 expect(startAgain).not.toHaveBeenCalled();
});
