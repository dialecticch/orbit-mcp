import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {describe,it,expect,vi} from 'vitest';
import {consoleCall,getReviewedBatchStatus,type ReviewedBatchStatus} from '../api';
import {SetupReview,rememberArtifact,proposerKeyApproved,queuedInSafeApp,joinInFlight} from './SetupReview';
import actual from '../console/fixtures/setup-review18.json';
import emitted from '../console/fixtures/setup-review19-effects.json';
import type {LiveSetupContext,ScopedSetupTransport,SetupArtifact} from './setupIntegration';
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:false}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:vi.fn()})}));
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),getReviewedBatchStatus:vi.fn(),consoleCall:vi.fn(),consoleCallRaw:vi.fn(),recordOwnerExport:vi.fn(async()=>({recorded:true}))}));

const artifact={identity:actual.body.reviewed_batch,json:JSON.stringify(actual.body.tx_builder_json),body:{...actual.body,effect_review:emitted}} as unknown as SetupArtifact;
const destination={safe:artifact.identity.safe,chain:'base',chainId:8453,address:artifact.identity.expected_safe};
const base={safe:destination.safe,safe_address:destination.address,module:destination.address,chain:'base',chain_id:8453,safe_tx_hash:artifact.identity.safe_tx_hash,reviewed_nonce:0,reviewed_root:artifact.identity.safe_tx_hash,execution:null,postconditions:{root_matches:false,module_enabled:false,operator_active:false},local_root_active:false,execution_postconditions_met:false,next:'x'};
const buttons=(view:ReactTestRenderer)=>view.root.findAllByType('button');
const label=(node:{children:unknown[]})=>node.children.join('');
const text=(view:ReactTestRenderer)=>JSON.stringify(view.toJSON());
const storage=()=>{const m=new Map<string,string>();vi.stubGlobal('sessionStorage',{getItem:(k:string)=>m.get(k)??null,setItem:(k:string,v:string)=>m.set(k,v),removeItem:(k:string)=>m.delete(k)});};

describe('sf-e2e F1 (run 11): a setup batch rejected in the Safe app',()=>{
 it('offers Prepare again, not Approve, and sets the old one aside',async()=>{
  storage();rememberArtifact(artifact);
  vi.mocked(getReviewedBatchStatus).mockResolvedValue({...base,execution_status:'not_observed',nonce_matches:false} as ReviewedBatchStatus);
  const discardBatch=vi.fn(async()=>{}),runAuto=vi.fn(async()=>{});
  const transport={recoverBatch:vi.fn(async()=>null),discardBatch} as unknown as ScopedSetupTransport;
  const live={readiness:{proposal_transport:'owner_export'},recheck:vi.fn(),runAuto,running:false} as unknown as LiveSetupContext;
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={live} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   expect(text(view)).toContain('Your setup didn’t go through.');
   expect(text(view)).not.toContain('Approve your setup.');
   expect(buttons(view).map(label)).not.toContain('Approve with your wallet');
   expect(buttons(view).map(label)).not.toContain('Download for your Safe app');
   expect(text(view)).not.toContain('That step did not complete');
   const again=buttons(view).find(n=>label(n)==='Prepare again')!;
   await act(async()=>{again.props.onClick();});
   expect(discardBatch).toHaveBeenCalledOnce();
   expect(runAuto).toHaveBeenCalledOnce();
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
});

describe('sf-e2e F2/F3 (M8): the Safe app route at first setup',()=>{
 it('a skipped proposal-key stage is not an approval; done is, and no stage at all is',()=>{
  const rail=(kind:string)=>({stages:[{id:'proposer_set',status:{kind}}]});
  expect(proposerKeyApproved(rail('skipped'))).toBe(false);
  expect(proposerKeyApproved(rail('waiting'))).toBe(false);
  expect(proposerKeyApproved(rail('done'))).toBe(true);
  expect(proposerKeyApproved({stages:[]})).toBe(true);
  expect(proposerKeyApproved(null)).toBe(true);
 });
 it('"Send to your Safe app instead" asks for the key, never sends a refused proposal',async()=>{
  storage();rememberArtifact(artifact);
  vi.mocked(getReviewedBatchStatus).mockResolvedValue({...base,execution_status:'pending',nonce_matches:true} as ReviewedBatchStatus);
  vi.mocked(consoleCall).mockClear();
  const live={readiness:{proposal_transport:'safe_service'},rail:{stages:[{id:'proposer_set',status:{kind:'skipped',reason:'later'}}]},recheck:vi.fn()} as unknown as LiveSetupContext;
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={live} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   const send=buttons(view).find(n=>label(n)==='Send to your Safe app instead')!;
   await act(async()=>{send.props.onClick();});
   expect(vi.mocked(consoleCall).mock.calls.map(c=>c[0])).not.toContain('propose_reviewed_batch');
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
 it('once Orbit queued it, the page waits for the owner in the Safe app',async()=>{
  expect(queuedInSafeApp({outcome:'proposed'})).toBe(true);
  expect(queuedInSafeApp({outcome:'refused'})).toBe(false);
  storage();rememberArtifact(artifact);
  vi.mocked(getReviewedBatchStatus).mockResolvedValue({...base,execution_status:'pending',nonce_matches:true,proposal_answer:{outcome:'proposed',file_blocked:true,owner_summary:'Your setup is waiting in your Safe app for you to approve.'}} as ReviewedBatchStatus);
  const live={readiness:{proposal_transport:'safe_service'},rail:{stages:[{id:'proposer_set',status:{kind:'done'}}]},recheck:vi.fn()} as unknown as LiveSetupContext;
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={live} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   expect(text(view)).toContain('Waiting for you.');
   expect(text(view)).toContain('Sign and execute it in your Safe app.');
   expect(buttons(view).map(label)).not.toContain('Approve with your wallet');
   expect(buttons(view).map(label)).not.toContain('Send to your Safe app instead');
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
});

describe('sf-e2e F9: one wallet prompt however many clicks',()=>{
 it('a repeat while the first is open joins it',async()=>{
  const slot={current:null as Promise<boolean>|null};
  let release!:(v:boolean)=>void;
  const prompt=vi.fn(()=>new Promise<boolean>(r=>{release=r;}));
  const a=joinInFlight(slot,prompt),b=joinInFlight(slot,prompt),c=joinInFlight(slot,prompt);
  expect(prompt).toHaveBeenCalledOnce();
  release(true);
  expect(await Promise.all([a,b,c])).toEqual([true,true,true]);
  await joinInFlight(slot,async()=>false);
  expect(slot.current).toBeNull();
 });
});

describe('sf-e2e F7: the wait for funds follows the owner’s RPC usage setting',()=>{
 it('uses Orbit’s own pace (low, medium, high) and the page’s short one only when Orbit says none',async()=>{
  const {fundsRecheckMs,FUNDS_RECHECK_MS}=await import('./SetupFunding');
  expect(fundsRecheckMs({rpc_usage:{checks_every_s:300}})).toBe(300_000);
  expect(fundsRecheckMs({rpc_usage:{checks_every_s:60}})).toBe(60_000);
  expect(fundsRecheckMs({rpc_usage:{checks_every_s:20}})).toBe(20_000);
  expect(fundsRecheckMs(null)).toBe(FUNDS_RECHECK_MS);
  expect(fundsRecheckMs({rpc_usage:{checks_every_s:0}})).toBe(FUNDS_RECHECK_MS);
 });
});

describe('sf-e2e F7: protection re-checks reuse a fresh balance observation',()=>{
 it('reuses a complete one for the same wallet within Orbit’s pace, never an incomplete or older one',async()=>{
  const {reusableFunding}=await import('./SetupFunding');
  const ok={available:true},partial={available:false};
  expect(reusableFunding({key:'a',at:1000,value:ok},'a',30_000,60_000)).toBe(ok);
  expect(reusableFunding({key:'a',at:1000,value:ok},'a',61_001,60_000)).toBeNull();
  expect(reusableFunding({key:'a',at:1000,value:ok},'b',2_000,60_000)).toBeNull();
  expect(reusableFunding({key:'a',at:1000,value:partial},'a',2_000,60_000)).toBeNull();
  expect(reusableFunding(null,'a',2_000,60_000)).toBeNull();
 });
});
