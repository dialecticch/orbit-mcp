// DIA-4130 (option 3): a page-only first setup signs its limits and its setup from one "Approve with your wallet" button.
// Step 1 of 2 signs the limits; once Orbit has prepared the setup, step 2 asks the wallet without another click. A cancel
// or a refusal at step 1 sends nothing, and the next click starts at step 1 again; limits already signed skip step 1.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {SetupReview,STEP_ONE,STEP_TWO_PREPARING,resetStepTwoOwed} from './SetupReview';
import {WalletApproveSetup,STEP_TWO,SENT_UNCONFIRMED,SUBMIT_UNKNOWN,SUBMIT_UNKNOWN_KEPT,SENT_CONFIRM_MAX_MS} from './WalletApproveSetup';
import {approve,consoleCall,consoleCallRaw,getPending,getProposal,type Proposal} from '../api';
import type {LiveSetupContext,ScopedSetupTransport} from './setupIntegration';

const wallet=vi.hoisted(()=>({sign:vi.fn()}));
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:wallet.sign}),useAccount:()=>({isConnected:true,chainId:8453}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:vi.fn()})}));
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),getReviewedBatchStatus:vi.fn(),consoleCall:vi.fn(),consoleCallRaw:vi.fn(),getPending:vi.fn(),getProposal:vi.fn(),approve:vi.fn()}));

const address='0x'+'2'.repeat(40);
const digest='0x'+'ab'.repeat(32);
let view:ReactTestRenderer|undefined;
let clicks=0;
beforeEach(()=>{
 clicks=0;resetStepTwoOwed();
 const m=new Map<string,string>();
 const store={getItem:(k:string)=>m.get(k)??null,setItem:(k:string,v:string)=>{m.set(k,v);},removeItem:(k:string)=>{m.delete(k);}};
 vi.stubGlobal('sessionStorage',store);vi.stubGlobal('localStorage',store);
});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.resetAllMocks();});
const flush=()=>act(async()=>{for(let i=0;i<6;i++)await Promise.resolve();});
const words=():string=>{const walk=(n:unknown):string=>typeof n==='string'?n:Array.isArray(n)?n.map(walk).join(''):n&&typeof n==='object'?walk((n as {children?:unknown}).children??[]):'';return walk(view!.toJSON());};
const labels=()=>view!.root.findAllByType('button').map(b=>b.children.join(''));
/** The owner's click, counted. */
const click=async(label:string)=>{const b=view!.root.findAllByType('button').find(x=>x.children.join('')===label);expect(b,`a "${label}" button`).toBeTruthy();clicks++;await act(async()=>{await b!.props.onClick();});for(let i=0;i<4;i++)await flush();};
const limitsSigns=()=>wallet.sign.mock.calls.filter(c=>(c[0] as {message:unknown}).message==='m').length;
const batchSigns=()=>wallet.sign.mock.calls.filter(c=>typeof (c[0] as {message:unknown}).message==='object').length;

const proposal={id:'p1',rows:[{label:'Per-action cap',value:'$500.00'}],scope_matches:true,message_to_sign:'m'} as unknown as Proposal;
/** First setup on Base: Orbit refuses to prepare the setup until the limits are signed (mandate_required). */
async function firstSetupLimitsFirst(){
 vi.mocked(consoleCallRaw).mockRejectedValue(Object.assign(new Error('Sign the limits first.'),{body:{data:{code:'mandate_required'}}}));
 vi.mocked(getPending).mockResolvedValue({proposals:[{id:'p1',machine:'*global*',status:'pending',origin:'owner_console'}]} as never);
 vi.mocked(getProposal).mockResolvedValue({proposal} as never);
 const live={readiness:{chain:'base',machine:'base-safe',safe_address:address,credential_saved:true,can_generate:true,packages_ready:true,owner_batch_ready:false,
  mandate:{required:true,drafted:true,pending_proposal:true,answers_needed:false},module_wait:{chosen_seconds:120,question:'q',options_seconds:[120]}},
  limitsFirst:true,canRun:true,running:false,awaitingConfirmation:false,runError:null,registrationUnknown:false,run:vi.fn(),runAuto:vi.fn(),recheck:vi.fn(),checkRequestStatus:vi.fn(),backToPackages:vi.fn()} as unknown as LiveSetupContext;
 const transport={recoverBatch:vi.fn(async()=>null)} as unknown as ScopedSetupTransport;
 await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination:{safe:'base-safe',chain:'base',chainId:8453,address}}} identity={null} live={live} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
 for(let i=0;i<4;i++)await flush();
 expect(words()).toContain('Sign your limits first.');
}

describe('step 1 of 2: the limits, from "Approve with your wallet"',()=>{
 it('is the only button: no separate "Sign your limits"',async()=>{
  await firstSetupLimitsFirst();
  expect(labels()).toContain('Approve with your wallet');
  expect(labels()).not.toContain('Sign your limits');
  expect(words()).toContain('Your wallet asks you to sign them, then to approve the setup.');
 });

 it('one click signs the limits, then Orbit prepares the setup and says step 2 comes next',async()=>{
  wallet.sign.mockResolvedValue('0xsig');
  vi.mocked(approve).mockResolvedValue({approved:true,outcome:'activated'} as never);
  await firstSetupLimitsFirst();
  const before=vi.mocked(consoleCallRaw).mock.calls.length;
  // With the limits signed, Orbit is preparing (still working when the page looks).
  vi.mocked(approve).mockImplementation(async()=>{vi.mocked(consoleCallRaw).mockImplementation(()=>new Promise(()=>{}));return {approved:true,outcome:'activated'} as never;});
  await click('Approve with your wallet');
  expect(limitsSigns()).toBe(1);
  expect(vi.mocked(consoleCallRaw).mock.calls.length).toBeGreaterThan(before);
  expect(words()).toContain(STEP_TWO_PREPARING);
  expect(words()).not.toContain('Sign your limits first.');
 });

 it('a cancel sends nothing, prepares nothing, and the next click starts at step 1 again',async()=>{
  wallet.sign.mockRejectedValueOnce(Object.assign(new Error('User rejected the request.'),{code:4001})).mockResolvedValue('0xsig');
  vi.mocked(approve).mockResolvedValue({approved:true,outcome:'activated'} as never);
  await firstSetupLimitsFirst();
  const before=vi.mocked(consoleCallRaw).mock.calls.length;
  await click('Approve with your wallet');
  expect(vi.mocked(approve)).not.toHaveBeenCalled();
  expect(vi.mocked(consoleCallRaw).mock.calls.length).toBe(before);
  expect(words()).toContain('You cancelled in your wallet. Nothing was signed.');
  expect(words()).not.toContain(STEP_ONE);
  // No dead end: the same button, step 1 again.
  vi.mocked(approve).mockImplementation(async()=>{vi.mocked(consoleCallRaw).mockImplementation(()=>new Promise(()=>{}));return {approved:true,outcome:'activated'} as never;});
  await click('Approve with your wallet');
  expect(limitsSigns()).toBe(2);
  expect(vi.mocked(approve)).toHaveBeenCalledTimes(1);
  expect(words()).toContain(STEP_TWO_PREPARING);
 });

 it('a refused limits signature sends nothing and keeps step 1',async()=>{
  wallet.sign.mockResolvedValue('0xsig');
  vi.mocked(approve).mockResolvedValue({approved:false,error:'owner_signature_invalid'} as never);
  await firstSetupLimitsFirst();
  const before=vi.mocked(consoleCallRaw).mock.calls.length;
  await click('Approve with your wallet');
  expect(vi.mocked(consoleCallRaw).mock.calls.length).toBe(before);
  expect(words()).toContain('Sign your limits first.');
  expect(labels()).toContain('Approve with your wallet');
  expect(words()).not.toContain(STEP_TWO_PREPARING);
 });
});

describe('step 2 of 2: the setup, without another click',()=>{
 const batch=()=>vi.mocked(consoleCall).mockImplementation(async(action:string)=>action==='present_batch_for_signing'?{presentation_id:'p1',digest}:{stage:'executed',status_ok:true});
 it('asks the wallet once as soon as the reviewed setup is on screen',async()=>{
  batch();wallet.sign.mockResolvedValue('0x'+'11'.repeat(65));
  const done=vi.fn();
  await act(async()=>{view=create(<WalletApproveSetup autoStart safe="base-safe" chainId={8453} onDone={done} expectedSafeTxHash={digest}/>);});
  await flush();
  expect(batchSigns()).toBe(1);
  expect(vi.mocked(consoleCall)).toHaveBeenCalledWith('submit_batch_signature',{presentation_id:'p1',signature:'0x'+'11'.repeat(65)});
  expect(done).toHaveBeenCalledOnce();
  // Re-rendering never asks again.
  await act(async()=>{view!.update(<WalletApproveSetup autoStart safe="base-safe" chainId={8453} onDone={done} expectedSafeTxHash={digest}/>);});
  await flush();
  expect(batchSigns()).toBe(1);
 });

 it('says step 2 of 2 while the wallet asks',async()=>{
  batch();let release:(s:string)=>void=()=>{};
  wallet.sign.mockImplementation(()=>new Promise<string>(r=>{release=r;}));
  await act(async()=>{view=create(<WalletApproveSetup autoStart safe="base-safe" chainId={8453} onDone={()=>{}} expectedSafeTxHash={digest}/>);});
  await flush();
  expect(words()).toContain(STEP_TWO);
  await act(async()=>{release('0x'+'11'.repeat(65));});
 });

 it('a cancel at step 2 leaves Try again, which asks for the setup only (the limits are signed)',async()=>{
  batch();
  wallet.sign.mockRejectedValueOnce(Object.assign(new Error('User rejected the request.'),{code:4001})).mockResolvedValue('0x'+'11'.repeat(65));
  await act(async()=>{view=create(<WalletApproveSetup autoStart safe="base-safe" chainId={8453} onDone={()=>{}} expectedSafeTxHash={digest}/>);});
  await flush();
  expect(words()).toContain('You declined in your wallet. Nothing was sent.');
  expect(vi.mocked(consoleCall)).not.toHaveBeenCalledWith('submit_batch_signature',expect.anything());
  await click('Try again');
  expect(batchSigns()).toBe(2);
  expect(limitsSigns()).toBe(0);
 });

 it('a sent setup no endpoint has confirmed yet never offers to sign again (#248)',async()=>{
  vi.mocked(consoleCall).mockImplementation(async(action:string)=>action==='present_batch_for_signing'?{presentation_id:'p1',digest}:{stage:'sent',confirmed:false,tx_hash:'0x'+'48'.repeat(32)});
  wallet.sign.mockResolvedValue('0x'+'11'.repeat(65));
  const done=vi.fn();
  await act(async()=>{view=create(<WalletApproveSetup autoStart safe="base-safe" chainId={8453} onDone={done} expectedSafeTxHash={digest}/>);});
  await flush();
  expect(words()).toContain(SENT_UNCONFIRMED);
  expect(words()).not.toContain('Nothing was sent');
  expect(labels()).not.toContain('Try again');
  expect(view!.root.findAllByType('button').every(b=>b.props.disabled)).toBe(true);
  expect(done).not.toHaveBeenCalled();
  expect(batchSigns()).toBe(1);
 });

 it('a send still unconfirmed after the bound offers Try again with the uncertain sentence, and never sends by itself (#248)',async()=>{
  vi.useFakeTimers({toFake:['setTimeout','clearTimeout']});
  try{
   vi.mocked(consoleCall).mockImplementation(async(action:string)=>action==='present_batch_for_signing'?{presentation_id:'p1',digest}:{stage:'sent',confirmed:false,tx_hash:'0x'+'48'.repeat(32)});
   wallet.sign.mockResolvedValue('0x'+'11'.repeat(65));
   await act(async()=>{view=create(<WalletApproveSetup autoStart safe="base-safe" chainId={8453} onDone={()=>{}} expectedSafeTxHash={digest}/>);});
   await flush();
   expect(words()).toContain(SENT_UNCONFIRMED);
   const sends=vi.mocked(consoleCall).mock.calls.filter(c=>c[0]==='submit_batch_signature').length;
   await act(async()=>{vi.advanceTimersByTime(SENT_CONFIRM_MAX_MS-1);});
   expect(labels()).not.toContain('Try again');
   await act(async()=>{vi.advanceTimersByTime(1);});
   expect(words()).toContain(SUBMIT_UNKNOWN);
   expect(words()).not.toContain('Nothing was sent');
   expect(labels()).toContain('Try again');
   expect(vi.mocked(consoleCall).mock.calls.filter(c=>c[0]==='submit_batch_signature').length).toBe(sends);
   expect(batchSigns()).toBe(1);
  }finally{vi.useRealTimers();}
 });

 it('an error after Orbit was asked to send never says nothing was sent (#248)',async()=>{
  vi.mocked(consoleCall).mockImplementation(async(action:string)=>{if(action==='present_batch_for_signing')return {presentation_id:'p1',digest};throw new Error('network');});
  wallet.sign.mockResolvedValue('0x'+'11'.repeat(65));
  await act(async()=>{view=create(<WalletApproveSetup autoStart safe="base-safe" chainId={8453} onDone={()=>{}} expectedSafeTxHash={digest}/>);});
  await flush();
  expect(words()).toContain(SUBMIT_UNKNOWN_KEPT);
  expect(words()).not.toContain('Your wallet will');
  // The uncertain case keeps a way to retry; it never claims nothing was sent.
  expect(labels()).toContain('Try again');
  expect(words()).not.toContain('Nothing was sent');
 });

 it('without the one-button start it waits for a click, as before (a reload with the limits signed)',async()=>{
  batch();wallet.sign.mockResolvedValue('0x'+'11'.repeat(65));
  await act(async()=>{view=create(<WalletApproveSetup safe="base-safe" chainId={8453} onDone={()=>{}} expectedSafeTxHash={digest}/>);});
  await flush();
  expect(wallet.sign).not.toHaveBeenCalled();
  await click('Approve with your wallet');
  expect(batchSigns()).toBe(1);
  expect(words()).not.toContain(STEP_ONE);
 });
});

// The page-only first setup's approval: one owner click, two wallet signatures (limits, then the setup). With the nine
// clicks before it (Terms, Connect wallet, the wallet, Continue with this wallet, Create my agent's wallet, Download
// backup, I've saved it, Start Orbit setup, Continue to approve) that is 10 clicks, pinned end to end in
// e2e/tests/a-first-setup.spec.ts.
it('approving a first setup takes one click and two signatures, never a third',async()=>{
 wallet.sign.mockImplementation(async(a:{message:unknown})=>a.message==='m'?'0xsig':'0x'+'11'.repeat(65));
 vi.mocked(approve).mockResolvedValue({approved:true,outcome:'activated'} as never);
 await firstSetupLimitsFirst();
 await click('Approve with your wallet');
 // Orbit has prepared the setup; the review mounts the approval with step 2 already under way.
 await act(async()=>{view!.unmount();});
 vi.mocked(consoleCall).mockImplementation(async(action:string)=>action==='present_batch_for_signing'?{presentation_id:'p1',digest}:{stage:'executed',status_ok:true});
 await act(async()=>{view=create(<WalletApproveSetup autoStart safe="base-safe" chainId={8453} onDone={()=>{}} expectedSafeTxHash={digest}/>);});
 await flush();
 expect(clicks).toBe(1);
 expect(limitsSigns()).toBe(1);
 expect(batchSigns()).toBe(1);
 expect(wallet.sign).toHaveBeenCalledTimes(2);
 // Nothing left to click for the approval.
 expect(labels()).not.toContain('Try again');
});

it('the review hands step 2 to the wallet approval it mounts',async()=>{
 const fs=await import('node:fs');
 const review=fs.readFileSync(new URL('./SetupReview.tsx',import.meta.url),'utf8');
 expect(review).toContain('<WalletApproveSetup key={currentId.safe_tx_hash} autoStart={secondStep}');
 // The separate "Sign your limits" button is gone from the limits-first screen (the Safe-app route keeps its own).
 expect(review.match(/>Sign your limits</g)?.length??0).toBe(1);
});

// Issue 234: a recheck can swap the review out and back in while Orbit prepares the setup. Step 2 must survive that.
describe('step 2 after the review is mounted again',()=>{
 const remount=async()=>{
  const props=view!.root.findByType(SetupReview).props;
  await act(async()=>{view!.unmount();});
  await act(async()=>{view=create(<SetupReview {...(props as React.ComponentProps<typeof SetupReview>)}/>);});
  for(let i=0;i<4;i++)await flush();
 };
 it('still says step 2 comes next once the limits are signed',async()=>{
  wallet.sign.mockResolvedValue('0xsig');
  await firstSetupLimitsFirst();
  vi.mocked(approve).mockImplementation(async()=>{vi.mocked(consoleCallRaw).mockImplementation(()=>new Promise(()=>{}));return {approved:true,outcome:'activated'} as never;});
  await click('Approve with your wallet');
  expect(words()).toContain(STEP_TWO_PREPARING);
  await remount();
  expect(words()).toContain(STEP_TWO_PREPARING);
  expect(limitsSigns()).toBe(1);
 });
 it('does not claim step 2 when the limits were never signed',async()=>{
  await firstSetupLimitsFirst();
  await remount();
  expect(words()).not.toContain(STEP_TWO_PREPARING);
  expect(words()).toContain('Sign your limits first.');
 });
});
