import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {renderToStaticMarkup} from 'react-dom/server';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import type {LiveSetupContext,GuardianFundingPlan} from './setupIntegration';
import {getReviewedBatchStatus,consoleCall} from '../api';
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(async()=>({local_root_active:true})),consoleCall:vi.fn(async()=>({})),refusalData:(e:{body?:{data?:unknown}}|null)=>(e?.body?.data as object|undefined)??null}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn(async()=>({protection:{status:'needs_funding'}}))}));
vi.mock('./setupIntegration',()=>({exactExecution:()=>true}));
vi.mock('./setupReads',()=>({readSafeFunding:async()=>({}),readProtection:async()=>({}),guardianPlanMatches:()=>true,setupReady:()=>false,initialPrompts:[],bridgePrompt:()=>null}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
vi.mock('./RecoveryBackup',()=>({RecoveryBackup:()=>null}));
const {SetupFunding,GuardianPlanView,PENDING_PATIENCE_MS}=await import('./SetupFunding');
const {PENDING_TRANSFER_LINE,SEE_TRANSFER,RESEND_HINT}=await import('./openTransfer');
// The transfer that pays the protection wallet's fees can sit unconfirmed (priced out). The page says it is on its way,
// links it, and its Check again asks Orbit to send it again at today's fee (same plan revision); it never spins
// "Turn on protection: Running…" for good, and a reload doesn't restart the wait.
let view:ReactTestRenderer;
const store=new Map<string,string>();
beforeEach(()=>{store.clear();vi.stubGlobal('sessionStorage',{getItem:(k:string)=>store.get(k)??null,setItem:(k:string,v:string)=>void store.set(k,v),removeItem:(k:string)=>void store.delete(k)});
 vi.mocked(consoleCall).mockReset().mockImplementation(async()=>({}));vi.mocked(getReviewedBatchStatus).mockImplementation(async()=>({local_root_active:true}) as never);});
afterEach(async()=>{await act(async()=>view?.unmount());vi.unstubAllGlobals();vi.clearAllMocks();});
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const hash='0x'+'a'.repeat(64);
const plan={scope,revision:'r1',available:true,lastEnable:'none',route:'already_funded',already_approved_by:'nothing_to_send',sourceAddress:'0x'+'2'.repeat(40),guardianAddress:'0x'+'3'.repeat(40),nativeSymbol:'ETH',amountBaseUnits:'100',operatorReserveBaseUnits:'100',estimatedFeeBaseUnits:'10',reason:'ready'} as GuardianFundingPlan;
// As Orbit answers: a plan with an open transfer is never `available`.
const onItsWay={...plan,available:false,lastEnable:'pending',transactionHash:hash,transfer_state:'on_network'} as GuardianFundingPlan;
const mount=async(protection:{plan:()=>Promise<GuardianFundingPlan>;enable:(...a:unknown[])=>Promise<unknown>;resend?:(...a:unknown[])=>Promise<unknown>})=>{
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:()=>{}} as LiveSetupContext} protection={protection as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 for(let i=0;i<8;i++)await act(async()=>{await Promise.resolve();});
};
const text=()=>JSON.stringify(view.toJSON());
const button=(label:string)=>view.root.findAllByType('button').find(b=>b.children.join('')===label);

it('says the transfer is on its way, links it, and Check again sends it again',()=>{
 const onResend=vi.fn(),onCheck=vi.fn();
 const html=renderToStaticMarkup(<GuardianPlanView plan={onItsWay} busy={false} pending onEnable={()=>{}} onCheck={onCheck} onResend={onResend}/>);
 expect(html).toContain(PENDING_TRANSFER_LINE);
 expect(html).toContain(`href="https://basescan.org/tx/${hash}"`);
 expect(html).toContain(SEE_TRANSFER);
 expect(html).toContain(RESEND_HINT);
 expect(html).toContain('If it’s stuck, Check again can send it again with a higher network fee. Only one of the two can go through, so nothing is paid twice.');
 expect(html).toContain('The network fees for your protection wallet are on their way. This usually takes a minute or two.');
 expect(html).not.toContain('still being confirmed');
});

it('stops claiming “Running” once the transfer has waited too long, also after a reload',async()=>{
 store.set(`orbit:protection-pending-seen:${hash}`,String(Date.now()-PENDING_PATIENCE_MS-1000));
 const enable=vi.fn(async()=>{}),resend=vi.fn(async()=>{});
 await mount({plan:vi.fn(async()=>onItsWay),enable,resend});
 expect(text()).not.toContain('Finishing your setup.');
 expect(text()).toContain(PENDING_TRANSFER_LINE);
 expect(resend).not.toHaveBeenCalled();
 await act(async()=>{await button('Check again')!.props.onClick();});
 for(let i=0;i<8;i++)await act(async()=>{await Promise.resolve();});
 expect(resend).toHaveBeenCalledOnce();expect(enable).not.toHaveBeenCalled();
 expect((resend.mock.calls[0] as unknown[])[1]).toMatchObject({revision:'r1'});
});

it('keeps the finishing list while a fresh transfer is on its way',async()=>{
 await mount({plan:vi.fn(async()=>onItsWay),enable:vi.fn(async()=>{})});
 expect(text()).toContain('Finishing your setup.');
 expect(store.get(`orbit:protection-pending-seen:${hash}`)).toMatch(/^\d+$/);
});

it('a changed plan goes back to the plan with Approve, in Orbit’s words',async()=>{
 const owner='The protection plan changed since you approved it. Approve it again.';
 const refused={...plan,route:'operator_native',already_approved_by:null,lastEnable:'none'} as unknown as GuardianFundingPlan;
 const changed={...refused,revision:'r2'} as GuardianFundingPlan;
 const enable=vi.fn(async()=>{throw Object.assign(new Error(owner),{status:409,data:{code:'protection_plan_changed',owner_words:owner}});});
 // Orbit's plan moves on once the request reaches it.
 const reads=vi.fn(async()=>enable.mock.calls.length?changed:refused);
 await mount({plan:reads,enable});
 await act(async()=>{await button('Approve and turn on protection')!.props.onClick();});
 for(let i=0;i<8;i++)await act(async()=>{await Promise.resolve();});
 expect(text()).toContain(owner);
 expect(button('Approve and turn on protection')).toBeDefined();
 // The plan's own card, not the refusal card with that heading.
 expect(view.root.findAllByType('h2').map(h=>h.children.join(''))).toEqual(['Turn on protection.']);
 expect(text()).not.toContain('That step did not complete.');
 // The plan was read again after the refusal.
 expect(reads.mock.calls.length).toBeGreaterThan(2);
});
