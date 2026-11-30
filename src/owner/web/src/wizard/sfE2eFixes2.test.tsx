import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {describe,it,expect,vi} from 'vitest';
import {getReviewedBatchStatus,type ReviewedBatchStatus} from '../api';
import {SetupReview,rememberArtifact,routeAnswerShown} from './SetupReview';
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
const refusal=(message:string,data:object)=>Object.assign(new Error(message),{body:{error:message,data},data});

describe('G1 (run 11): after a rejection in the Safe app',()=>{
 it('the dead screen keeps no stale "waiting in your Safe app" line',async()=>{
  storage();rememberArtifact(artifact);
  vi.mocked(getReviewedBatchStatus).mockResolvedValue({...base,execution_status:'not_observed',nonce_matches:false,proposal_answer:{outcome:'proposed',owner_summary:'Your change is waiting in your Safe app for you to approve.'}} as unknown as ReviewedBatchStatus);
  const transport={recoverBatch:vi.fn(async()=>null),discardBatch:vi.fn(async()=>{})} as unknown as ScopedSetupTransport;
  const live={readiness:{proposal_transport:'safe_service'},rail:{stages:[{id:'proposer_set',status:{kind:'done'}}]},recheck:vi.fn(),runAuto:vi.fn(async()=>{}),running:false} as unknown as LiveSetupContext;
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={live} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   expect(text(view)).toContain('Your setup didn’t go through.');
   expect(text(view)).not.toContain('waiting in your Safe app');
   expect(text(view)).not.toContain('Proposal submitted');
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
 it('a refused set-aside never tells the owner to reject again; Orbit’s own words show',async()=>{
  storage();rememberArtifact(artifact);
  vi.mocked(getReviewedBatchStatus).mockResolvedValue({...base,execution_status:'not_observed',nonce_matches:false} as ReviewedBatchStatus);
  const words='Your Safe has approved a transaction since this setup batch was prepared, and Orbit can’t confirm it wasn’t this one. Check your Safe app, then try again. Nothing was changed.';
  const discardBatch=vi.fn().mockRejectedValueOnce(refusal(words,{code:'setup_batch_may_have_run',nothing_changed:true})).mockRejectedValueOnce(new Error('network'));
  const transport={recoverBatch:vi.fn(async()=>null),discardBatch} as unknown as ScopedSetupTransport;
  const live={readiness:{proposal_transport:'owner_export'},recheck:vi.fn(),runAuto:vi.fn(async()=>{}),running:false} as unknown as LiveSetupContext;
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={live} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   await act(async()=>{buttons(view).find(n=>label(n)==='Prepare again')!.props.onClick();});
   expect(text(view)).toContain(words);
   expect(text(view)).not.toContain('reject it there first');
   await act(async()=>{buttons(view).find(n=>label(n)==='Prepare again')!.props.onClick();});
   expect(text(view)).toContain('Orbit couldn’t set this approval aside just now. Nothing was changed. Try again in a moment.');
   expect(text(view)).not.toContain('reject it there first');
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
 it('while the outcome can’t be told yet, the page waits quietly instead of saying a step failed',async()=>{
  storage();rememberArtifact(artifact);
  vi.mocked(getReviewedBatchStatus).mockRejectedValue(refusal('Setup finalization: Orbit cannot confirm yet what became of this review.',{code:'review_outcome_unknown',retry:true}));
  const transport={recoverBatch:vi.fn(async()=>null),discardBatch:vi.fn(async()=>{})} as unknown as ScopedSetupTransport;
  const live={readiness:{proposal_transport:'safe_service'},rail:{stages:[{id:'proposer_set',status:{kind:'done'}}]},recheck:vi.fn(),running:false} as unknown as LiveSetupContext;
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={live} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   expect(text(view)).not.toContain('That step did not complete');
   expect(buttons(view).map(label)).not.toContain('Recover reviewed transaction');
   expect(text(view)).toContain('Orbit is checking what happened to your setup in your Safe app. This page updates by itself.');
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
});

describe('G8 (c11): the wallet route never shows the Safe app route’s refusal',()=>{
 const refused={outcome:'refused',reason_code:'proposer_missing',owner_summary:'Orbit isn’t approved to send changes to your Safe app yet. Approve it once in your wallet, or download the file to approve it in your Safe app.'};
 it('a saved "not approved for the Safe app" answer stays off the wallet route',()=>{
  expect(routeAnswerShown(refused,{walletRoute:true,thisSession:false})).toBe(false);
  // The user just chose the Safe app here: they read why.
  expect(routeAnswerShown(refused,{walletRoute:true,thisSession:true})).toBe(true);
  expect(routeAnswerShown(refused,{walletRoute:false,thisSession:false})).toBe(true);
  expect(routeAnswerShown({outcome:'proposed',owner_summary:'Waiting in your Safe app.'},{walletRoute:true,thisSession:false})).toBe(true);
  expect(routeAnswerShown(null,{walletRoute:false,thisSession:false})).toBe(false);
 });
});
