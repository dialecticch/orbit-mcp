import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {describe,it,expect,vi} from 'vitest';
import {consoleCall,consoleCallRaw,getReviewedBatchStatus,type ReviewedBatchStatus,recordOwnerExport} from '../api';
import {SetupReview,rememberArtifact,SETUP_ROUTE_WAIT_MS,UPDATE_WAITING} from './SetupReview';
import actual from '../console/fixtures/setup-review18.json';
import emitted from '../console/fixtures/setup-review19-effects.json';
import type {ScopedSetupTransport,SetupArtifact} from './setupIntegration';
import type {LiveSetupContext} from './setupIntegration';
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:false}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:vi.fn()})}));
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),getReviewedBatchStatus:vi.fn(),consoleCall:vi.fn(),consoleCallRaw:vi.fn(),recordOwnerExport:vi.fn(async()=>({recorded:true}))}));
const address='0x'+'1'.repeat(40),hash='0x'+'a'.repeat(64);
const scope={safe:'example',chain:'mainnet',chainId:1,address};
const identity={safe:scope.safe,expected_safe:address,expected_chain_id:1,safe_tx_hash:hash};
const confirmed:ReviewedBatchStatus={safe:scope.safe,safe_address:address,chain:'mainnet',chain_id:1,module:address,safe_tx_hash:hash,reviewed_nonce:1,reviewed_root:hash,execution_status:'confirmed',execution:{transaction_hash:hash,block_number:1,block_hash:hash},postconditions:{root_matches:false,module_enabled:true,operator_active:true},execution_postconditions_met:false,local_root_active:false,next:'This batch executed, but required current state is absent.'};
describe('executed setup history',()=>{
 it('removes signing guidance and CTAs while retaining truthful current-state recovery',async()=>{
  vi.stubGlobal('sessionStorage',{getItem:()=>null});
  vi.mocked(getReviewedBatchStatus).mockResolvedValue(confirmed);
  const live={readiness:{proposal_transport:'owner_export'},recheck:vi.fn()} as unknown as LiveSetupContext;
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'mainnet',chainId:1,destination:scope}} identity={identity} live={live} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   const text=JSON.stringify(view.toJSON());
   expect(text).toContain('Setup transaction history');
   expect(text).not.toContain(confirmed.next); // the agent's next step is not owner copy
   expect(text).toContain('Check the current setup in the console.');
   expect(text).toContain('Check current state');
   // Recovering the saved file shows only after an error.
   expect(text).not.toContain('Recover reviewed transaction');
   for(const stale of ['Review and approve','Download wallet batch','Propose to the Safe app','Open this Safe for owner approval','Collect the required owner signatures','execute once','Activate reviewed instructions','Continue to Safe funding'])expect(text).not.toContain(stale);
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
});

describe('actual saved setup review',()=>{
 const artifact={identity:actual.body.reviewed_batch,json:JSON.stringify(actual.body.tx_builder_json),body:{...actual.body,effect_review:emitted}} as unknown as SetupArtifact;
 const destination={safe:artifact.identity.safe,chain:'base',chainId:8453,address:artifact.identity.expected_safe};
 const pendingStatus={...confirmed,safe:destination.safe,safe_address:destination.address,chain:'base',chain_id:8453,safe_tx_hash:artifact.identity.safe_tx_hash,execution_status:'pending',execution:null,nonce_matches:true} as ReviewedBatchStatus;
 const buttons=(view:ReactTestRenderer)=>view.root.findAllByType('button');
 const label=(node:{children:unknown[]})=>node.children.join('');
 it.each(['safe_service','owner_export'])('blocks incomplete selected requirements through %s',async proposal_transport=>{
  vi.stubGlobal('sessionStorage',{getItem:()=>null});
  const incompleteId={...artifact.identity,safe_tx_hash:'0x'+'d'.repeat(64)};
  const incomplete={...artifact,identity:incompleteId,body:{...artifact.body,reviewed_batch:incompleteId,requirements_dropped:['Selected recipient is missing']}};
  rememberArtifact(incomplete);
  vi.mocked(getReviewedBatchStatus).mockResolvedValue({...pendingStatus,safe_tx_hash:incomplete.identity.safe_tx_hash});
  vi.mocked(consoleCall).mockClear();
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={incomplete.identity} live={{readiness:{proposal_transport},recheck:vi.fn()} as unknown as LiveSetupContext} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   expect(JSON.stringify(view.toJSON())).toContain('Not included in this approval');
   const action=buttons(view).find(n=>n.props.className==='wz-primary')!;
   expect(action.props.disabled).toBe(true);
   await act(async()=>{await action.props.onClick();});
   expect(vi.mocked(consoleCall)).not.toHaveBeenCalled();
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
 // A check the network didn't answer is a retry, not a refusal: the owner gets the reason and "Prepare again" in plain
 // view, and still no way to approve a setup with something missing.
 const unread={label:'x',reason:'chain_did_not_answer',code:'chain_did_not_answer',detail:'raw planner words'};
 const theirs={label:'y',reason:'not_the_safe_owners',code:'not_the_safe_owners',owned_by:'makina',detail:'raw planner words'};
 const withDrops=async(drops:unknown[],seen:(view:ReactTestRenderer,discardBatch:ReturnType<typeof vi.fn>,runAuto:ReturnType<typeof vi.fn>)=>Promise<void>)=>{
  vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
  const id={...artifact.identity,safe_tx_hash:'0x'+'e'.repeat(64)};
  const dropped={...artifact,identity:id,body:{...artifact.body,reviewed_batch:id,requirements_dropped:drops}} as unknown as SetupArtifact;
  rememberArtifact(dropped);
  vi.mocked(getReviewedBatchStatus).mockResolvedValue({...pendingStatus,safe_tx_hash:id.safe_tx_hash});
  const discardBatch=vi.fn(async()=>{}),runAuto=vi.fn();
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={id} transport={{discardBatch} as never} live={{readiness:{proposal_transport:'owner_export'},runAuto,recheck:vi.fn()} as unknown as LiveSetupContext} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   await seen(view,discardBatch,runAuto);
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 };
 const inPlainView=(view:ReactTestRenderer,words:string)=>view.root.findAll(n=>n.type==='p'&&n.children.join('').includes(words)).filter(n=>{for(let at=n.parent;at;at=at.parent)if(at.type==='details')return false;return true;}).length;
 it('offers Prepare again, and nothing to approve, when the network left checks unanswered',async()=>{
  await withDrops([unread,unread],async(view,discardBatch,runAuto)=>{
   expect(inPlainView(view,'The network didn’t answer some checks')).toBe(1);
   const names=buttons(view).map(label);
   expect(names).toContain('Prepare again');
   expect(names.filter(n=>/Download|Approve|Send to/.test(n))).toEqual([]);
   expect(JSON.stringify(view.toJSON())).not.toContain('raw planner words');
   await act(async()=>{buttons(view).find(n=>label(n)==='Prepare again')!.props.onClick();});
   expect(discardBatch).toHaveBeenCalledTimes(1);
   expect(runAuto).toHaveBeenCalledTimes(1);
  });
 });
 it.each([['someone else’s setup',[theirs]],['a mix of both',[unread,theirs]],['an untyped entry',[unread,'Selected recipient is missing']]])('keeps approval blocked without Prepare again for %s',async(_name,drops)=>{
  await withDrops(drops,async view=>{
   expect(buttons(view).map(label)).not.toContain('Prepare again');
   expect(buttons(view).find(n=>label(n)==='Download for your Safe app')!.props.disabled).toBe(true);
  });
 });
 // Before the readiness read lands, the plan's route is unknown. The review must not offer the Safe-service send in that
 // window (an owner-export plan has no proposer), and it swaps straight to the right action once known.
 it('offers no Safe-service send until the plan route is known',async()=>{
  vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
  vi.mocked(getReviewedBatchStatus).mockResolvedValue(pendingStatus);
  vi.mocked(consoleCall).mockClear();
  rememberArtifact(artifact);
  const render=(readiness:unknown)=><SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={{readiness,recheck:vi.fn()} as unknown as LiveSetupContext} onIdentity={vi.fn()} onVerified={vi.fn()}/>;
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(render(null));});
   const text=JSON.stringify(view.toJSON());
   expect(text).not.toContain('Send to your Safe app instead');
   expect(buttons(view).filter(n=>n.props.className==='wz-primary')).toHaveLength(0);
   for(const b of buttons(view).filter(n=>['wz-primary','wz-ghost'].includes(n.props.className)))await act(async()=>{await b.props.onClick?.();});
   expect(vi.mocked(consoleCall).mock.calls.map(c=>c[0])).not.toContain('propose_onboarding_batch');
   expect(vi.mocked(consoleCall).mock.calls.map(c=>c[0])).not.toContain('propose_reviewed_batch');
   await act(async()=>{view.update(render({proposal_transport:'owner_export'}));});
   expect(buttons(view).filter(n=>n.props.className==='wz-primary').map(label)).toEqual(['Download for your Safe app']);
   expect(JSON.stringify(view.toJSON())).not.toContain('Send to your Safe app instead');
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
 // If the route never arrives, the review does not wait silently.
 it('after a bound without a known route, says so plainly and offers a way forward',async()=>{
  vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
  vi.mocked(getReviewedBatchStatus).mockResolvedValue(pendingStatus);
  vi.mocked(consoleCall).mockClear();
  rememberArtifact(artifact);
  vi.useFakeTimers();
  const recheck=vi.fn();
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={{readiness:null,recheck} as unknown as LiveSetupContext} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   expect(JSON.stringify(view.toJSON())).not.toContain('We couldn’t confirm how you approve.');
   await act(async()=>{vi.advanceTimersByTime(SETUP_ROUTE_WAIT_MS+1);});
   expect(JSON.stringify(view.toJSON())).toContain('We couldn’t confirm how you approve.');
   expect(buttons(view).filter(n=>n.props.className==='wz-primary').map(label)).toEqual(['Check again']);
   await act(async()=>{buttons(view).find(n=>n.props.className==='wz-primary')!.props.onClick();});
   expect(recheck).toHaveBeenCalled();
   // The download works whatever the route; it never uses the Safe service.
   expect(buttons(view).map(label)).toContain('Download for your Safe app instead');
   expect(JSON.stringify(view.toJSON())).not.toContain('Send to your Safe app instead');
   expect(vi.mocked(consoleCall).mock.calls.map(c=>c[0])).not.toContain('propose_onboarding_batch');
   expect(vi.mocked(consoleCall).mock.calls.map(c=>c[0])).not.toContain('propose_reviewed_batch');
  }finally{vi.useRealTimers();await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
 // After a reload the route read can answer before the batch's status read. Until the status read answers, the page
 // can't tell whether the batch already ran or was rejected, so it offers no wallet approval in that window.
 it('offers no wallet approval until the batch status read has answered, even when the route is already known',async()=>{
  vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
  let answer!:(s:ReviewedBatchStatus)=>void;
  vi.mocked(getReviewedBatchStatus).mockImplementation(()=>new Promise(r=>{answer=r;}));
  rememberArtifact(artifact);
  const live={readiness:{proposal_transport:'safe_service'},recheck:vi.fn()} as unknown as LiveSetupContext;
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={live} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   expect(buttons(view).map(label)).not.toContain('Approve with your wallet');
   await act(async()=>{answer(pendingStatus);});
   expect(buttons(view).map(label)).toContain('Approve with your wallet');
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();vi.mocked(getReviewedBatchStatus).mockReset();}
 });
 it('shows emitted packages and exact effects, then separates proposal from owner approval and execution',async()=>{
  const storage=new Map<string,string>();
  vi.stubGlobal('sessionStorage',{getItem:(key:string)=>storage.get(key)??null,setItem:(key:string,value:string)=>storage.set(key,value),removeItem:(key:string)=>storage.delete(key)});
  vi.mocked(getReviewedBatchStatus).mockResolvedValue(pendingStatus);
  vi.mocked(consoleCall).mockResolvedValue({outcome:'proposed',safe_tx_hash:artifact.identity.safe_tx_hash});
  rememberArtifact(artifact);
  const onVerified=vi.fn();
  const live={readiness:{proposal_transport:'safe_service'},recheck:vi.fn()} as unknown as LiveSetupContext;
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={live} onIdentity={vi.fn()} onVerified={onVerified}/>);});
   let text=JSON.stringify(view.toJSON());
   for(const value of ['Starter Kit','0.9.4','Gas Top Up','0.1.3','Configure a swap router','Circle CCTP v2 loss cap','Instruction permissions','Any amount per call','Orbit couldn’t test-run this transaction just now.'])expect(text).toContain(value);
   expect(view.root.findAllByType('a').filter(n=>n.props.className==='wz-primary')).toHaveLength(0);
   // Approving with the owner's wallet is the one main action; the Safe app routes sit under "Other ways to approve".
   expect(buttons(view).filter(n=>String(n.props.className).startsWith('wz-primary')).map(label)).toEqual(['Approve with your wallet']);
   expect(view.root.findAll(n=>n.type==='summary').map(n=>n.children.join(''))).toContain('Other ways to approve');
   await act(async()=>{buttons(view).find(n=>label(n)==='Send to your Safe app instead')!.props.onClick();});
   expect(vi.mocked(consoleCall).mock.calls[vi.mocked(consoleCall).mock.calls.length-1]?.[1]).toEqual({safe:destination.safe,safe_tx_hash:artifact.identity.safe_tx_hash});
   expect(buttons(view).filter(n=>n.props.className==='wz-primary')).toHaveLength(0);
   expect(view.root.findAllByType('a').filter(n=>n.props.className==='wz-primary')).toHaveLength(1);
   expect(JSON.stringify(view.toJSON())).not.toContain('Send to your Safe app instead');expect(JSON.stringify(view.toJSON())).toContain('Waiting for you.');
   // No file while a proposal is pending.
   expect(buttons(view).map(label)).not.toContain('Download for your Safe app instead');
   expect(onVerified).not.toHaveBeenCalled();
   vi.mocked(getReviewedBatchStatus).mockResolvedValue({...pendingStatus,execution_status:'confirmed',execution:confirmed.execution,postconditions:{root_matches:true,module_enabled:true,operator_active:true},execution_postconditions_met:true,local_root_active:true});
   await act(async()=>{buttons(view).find(n=>label(n)==='Check again')!.props.onClick();});
   expect(onVerified).toHaveBeenCalledOnce();
   text=JSON.stringify(view.toJSON());expect(text).toContain('Your setup is active.');expect(text).not.toContain('Continue to Safe funding');expect(text).not.toContain('Open your wallet');
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
 it('shows the engine’s owner_summary and offers the file only when export is allowed',async()=>{
  for(const [code,summary,exportAllowed] of [['queue_occupied','Another change is already waiting in your Safe app. Approve or reject it first.',false],['proposer_missing','Orbit isn’t approved to send changes to your Safe app yet.',true]] as [string,string,boolean][]){
   const storage=new Map<string,string>();
   vi.stubGlobal('sessionStorage',{getItem:(key:string)=>storage.get(key)??null,setItem:(key:string,value:string)=>storage.set(key,value),removeItem:(key:string)=>storage.delete(key)});
   vi.mocked(getReviewedBatchStatus).mockResolvedValue(pendingStatus);
   vi.mocked(consoleCall).mockResolvedValue({outcome:'refused',reason_code:code,owner_summary:summary,export_allowed:exportAllowed,safe_tx_hash:artifact.identity.safe_tx_hash});
   rememberArtifact(artifact);
   const live={readiness:{proposal_transport:'safe_service'},recheck:vi.fn()} as unknown as LiveSetupContext;
   let view!:ReactTestRenderer;
   try{
    await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={live} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
    await act(async()=>{buttons(view).find(n=>label(n)==='Send to your Safe app instead')!.props.onClick();});
    expect(JSON.stringify(view.toJSON()),code).toContain(summary);
    expect(buttons(view).map(label).includes('Download for your Safe app'),code).toBe(exportAllowed);
   }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
  }
 });
 it('advances owner export only after downloading the saved bytes',async()=>{
  vi.stubGlobal('sessionStorage',{getItem:()=>null});
  const click=vi.fn();vi.stubGlobal('document',{createElement:()=>({click,href:'',download:''})});
  const objectUrl=vi.spyOn(URL,'createObjectURL').mockReturnValue('blob:test');
  vi.mocked(getReviewedBatchStatus).mockResolvedValue(pendingStatus);rememberArtifact(artifact);
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={{readiness:{proposal_transport:'owner_export'},recheck:vi.fn()} as unknown as LiveSetupContext} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   expect(buttons(view).filter(n=>n.props.className==='wz-primary').map(label)).toEqual(['Download for your Safe app']);
   expect(view.root.findAllByType('a').filter(n=>n.props.className==='wz-primary')).toHaveLength(0);
   await act(async()=>{buttons(view).find(n=>label(n)==='Download for your Safe app')!.props.onClick();});
   expect(click).toHaveBeenCalledOnce();
   const builder=view.root.findAllByType('a').find(n=>n.props.className==='wz-primary')!;
   expect(new URL(builder.props.href).pathname).toBe('/apps/open');
   expect(new URL(builder.props.href).searchParams.get('appUrl')).toBe('https://apps-portal.safe.global/tx-builder');
   expect(await (objectUrl.mock.calls[0][0] as Blob).text()).toBe(artifact.json);
   expect(buttons(view).filter(n=>n.props.className==='wz-primary')).toHaveLength(0);
   expect(view.root.findAllByType('a').filter(n=>n.props.className==='wz-primary')).toHaveLength(1);
  }finally{await act(async()=>view?.unmount());objectUrl.mockRestore();vi.unstubAllGlobals();}
 });
 // A downloaded file is remembered server-side, so a reloaded page does not offer the Safe-app route for that change again.
 it('records the download and, after a reload, no longer offers the Safe-app route',async()=>{
  vi.stubGlobal('sessionStorage',{getItem:()=>null});
  const click=vi.fn();vi.stubGlobal('document',{createElement:()=>({click,href:'',download:''})});
  const objectUrl=vi.spyOn(URL,'createObjectURL').mockReturnValue('blob:test');
  vi.mocked(getReviewedBatchStatus).mockResolvedValue(pendingStatus);rememberArtifact(artifact);
  vi.mocked(consoleCall).mockReset().mockResolvedValue({recorded:true});
  const live={readiness:{proposal_transport:'owner_export'},recheck:vi.fn()} as unknown as LiveSetupContext;
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={live} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   expect(JSON.stringify(view.toJSON())).toContain('Approve Orbit’s proposal key once with your approval key');
   // Plain owner words; the queue first, the file as the fallback.
   const offer=JSON.stringify(view.toJSON());
   expect(offer).toContain('a Safe smart wallet that you control');
   expect(offer).toContain('the file stays available');
   for(const gone of ['agent once','operator','co-owner','delegate'])expect(offer).not.toContain(gone);
   await act(async()=>{buttons(view).find(n=>label(n)==='Download for your Safe app')!.props.onClick();});
   expect(vi.mocked(recordOwnerExport)).toHaveBeenCalledWith({safe:destination.safe,safe_tx_hash:artifact.identity.safe_tx_hash});
   expect(vi.mocked(consoleCall).mock.calls.map(c=>c[0])).not.toContain('record_owner_export');
  }finally{await act(async()=>view?.unmount());}
  vi.mocked(getReviewedBatchStatus).mockResolvedValue({...pendingStatus,owner_exported:true});
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={live} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   expect(JSON.stringify(view.toJSON())).not.toContain('Approve Orbit’s proposal key once with your approval key');
  }finally{await act(async()=>view?.unmount());objectUrl.mockRestore();vi.unstubAllGlobals();}
 });
 it('does not carry an export choice into another Safe',async()=>{
  vi.stubGlobal('sessionStorage',{getItem:()=>null});
  vi.mocked(getReviewedBatchStatus).mockResolvedValue(pendingStatus);rememberArtifact(artifact);
  const live={readiness:{proposal_transport:'safe_service'},recheck:vi.fn()} as unknown as LiveSetupContext;
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={live} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   await act(async()=>{buttons(view).find(n=>label(n)==='Download for your Safe app')!.props.onClick();});
   // Export mode is on for this Safe: the Transaction Builder instructions show.
   expect(JSON.stringify(view.toJSON())).toContain('Transaction Builder');
   const other={safe:'other-safe',chain:'base',chainId:8453,address:'0x'+'9'.repeat(40)};
   const otherId={...artifact.identity,safe:other.safe,expected_safe:other.address};
   vi.mocked(getReviewedBatchStatus).mockResolvedValue({...pendingStatus,safe:other.safe,safe_address:other.address});
   await act(async()=>{view.update(<SetupReview context={{chain:'base',chainId:8453,destination:other}} identity={otherId} live={live} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   // …and is not carried into another Safe.
   expect(JSON.stringify(view.toJSON())).not.toContain('Transaction Builder');
   expect(buttons(view).find(n=>label(n)==='Send to your Safe app instead')?.props.disabled).toBe(true);
   expect(JSON.stringify(view.toJSON())).toContain('Orbit couldn’t open your saved setup. It wasn’t prepared again.');
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
 it.each(['verified','unverified','wrong_hash'] as const)('retries only the saved simulation and labels historical evidence: %s',async outcome=>{
  vi.stubGlobal('sessionStorage',{getItem:()=>null});
  const original=JSON.stringify(artifact);
  const evidence={status:outcome==='unverified'?'unverified':'verified',safe:destination.safe,safe_address:destination.address,chain_id:8453,safe_tx_hash:outcome==='wrong_hash'?'0x'+'8'.repeat(64):artifact.identity.safe_tx_hash,historical:true,block_number:123456,reason:outcome==='unverified'?'Simulator unavailable':null};
  vi.mocked(getReviewedBatchStatus).mockResolvedValue(pendingStatus);
  vi.mocked(consoleCall).mockResolvedValue(evidence);rememberArtifact(artifact);
  const onVerified=vi.fn();let view!:ReactTestRenderer;
  const before=vi.mocked(consoleCall).mock.calls.length;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={{readiness:{proposal_transport:'safe_service'},recheck:vi.fn()} as unknown as LiveSetupContext} onIdentity={vi.fn()} onVerified={onVerified}/>);});
   vi.mocked(getReviewedBatchStatus).mockResolvedValue({...pendingStatus,simulation:evidence} as ReviewedBatchStatus);
   await act(async()=>{buttons(view).find(n=>label(n)==='Test-run again')!.props.onClick();});
   expect(vi.mocked(consoleCall).mock.calls.slice(before)).toEqual([['simulate_reviewed_setup',artifact.identity]]);
   expect(JSON.stringify(artifact)).toBe(original);expect(onVerified).not.toHaveBeenCalled();
   const text=JSON.stringify(view.toJSON());
   // A passed test-run needs no line; only an unverified one says so, with a way to check again.
   if(outcome==='verified'){expect(text).not.toContain('Historical simulation');expect(text).not.toContain('Orbit couldn’t test-run this transaction just now.');}
   else {expect(text).not.toContain('Historical simulation');expect(text).toContain(outcome==='wrong_hash'?'That step did not complete. Nothing was sent twice.':'Orbit couldn’t test-run this transaction just now.');}
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
 // A proposal whose outcome is unknown may already be in the Safe queue, so the file is not offered at all; nothing is sent.
 it('preserves an unknown submission and offers no file while it is unknown',async()=>{
  const marker=JSON.stringify({outcome:'unknown'});
  const getItem=vi.fn(()=>marker);vi.stubGlobal('sessionStorage',{getItem});
  vi.mocked(getReviewedBatchStatus).mockResolvedValue(pendingStatus);rememberArtifact(artifact);
  const priorRequests=vi.mocked(consoleCall).mock.calls.length;
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={{readiness:{proposal_transport:'safe_service'},recheck:vi.fn()} as unknown as LiveSetupContext} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   expect(JSON.stringify(view.toJSON())).toContain('proposal outcome is unknown');
   expect(buttons(view).some(n=>label(n)==='Send to your Safe app instead')).toBe(false);
   expect(buttons(view).map(label)).not.toContain('Download for your Safe app instead');
   expect(vi.mocked(consoleCall).mock.calls.length).toBe(priorRequests);
   expect(getItem()).toBe(marker);
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
 // An unknown send can be checked again from the page. The engine checks by hash first and never sends at another nonce;
 // its answer (owner_summary) replaces the unknown state.
 it('checks an unknown send again with the SAVED hash and shows the answer',async()=>{
  // The saved hash differs from the review on screen: the recheck must use the one the unknown send was made with.
  const saved='0x'+'c'.repeat(64);
  const storage=new Map<string,string>([[`makinax:onboarding-proposal:base:${destination.address.toLowerCase()}`,JSON.stringify({outcome:'unknown',safe_tx_hash:saved})]]);
  vi.stubGlobal('sessionStorage',{getItem:(k:string)=>storage.get(k)??null,setItem:(k:string,v:string)=>storage.set(k,v),removeItem:(k:string)=>storage.delete(k)});
  vi.mocked(getReviewedBatchStatus).mockResolvedValue(pendingStatus);rememberArtifact(artifact);
  vi.mocked(consoleCall).mockReset().mockResolvedValue({outcome:'proposed',reason_code:'already_proposed',owner_summary:'Your change is waiting in your Safe app for you to approve.',export_allowed:false,safe_tx_hash:saved});
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={{readiness:{proposal_transport:'safe_service'},recheck:vi.fn()} as unknown as LiveSetupContext} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   expect(JSON.stringify(view.toJSON())).toContain('proposal outcome is unknown');
   await act(async()=>{buttons(view).find(n=>label(n)==='Check and finish sending')!.props.onClick();});
   expect(vi.mocked(consoleCall).mock.calls[vi.mocked(consoleCall).mock.calls.length-1]).toEqual(['propose_reviewed_batch',{safe:destination.safe,safe_tx_hash:saved}]);
   const text=JSON.stringify(view.toJSON());
   expect(text).toContain('Your change is waiting in your Safe app for you to approve.');
   expect(text).not.toContain('proposal outcome is unknown');
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
 it('refuses to recheck an unknown send whose hash was not saved',async()=>{
  const storage=new Map<string,string>([[`makinax:onboarding-proposal:base:${destination.address.toLowerCase()}`,JSON.stringify({outcome:'unknown'})]]);
  vi.stubGlobal('sessionStorage',{getItem:(k:string)=>storage.get(k)??null,setItem:(k:string,v:string)=>storage.set(k,v),removeItem:(k:string)=>storage.delete(k)});
  vi.mocked(getReviewedBatchStatus).mockResolvedValue(pendingStatus);rememberArtifact(artifact);
  vi.mocked(consoleCall).mockReset();
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={{readiness:{proposal_transport:'safe_service'},recheck:vi.fn()} as unknown as LiveSetupContext} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   await act(async()=>{buttons(view).find(n=>label(n)==='Check and finish sending')!.props.onClick();});
   expect(vi.mocked(consoleCall)).not.toHaveBeenCalled();
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
 // The download guards (exact Safe, exact transaction, the Safe still waiting at this nonce), pinned on a route that offers the file.
 it.each(['pending','nonce_unknown','nonce_changed','advanced','wrong_safe','wrong_hash'] as const)('guards the exact file on the owner-export route: %s',async outcome=>{
  vi.stubGlobal('sessionStorage',{getItem:()=>null});
  const click=vi.fn();vi.stubGlobal('document',{createElement:()=>({click,href:'',download:''})});
  const objectUrl=vi.spyOn(URL,'createObjectURL').mockReturnValue('blob:test');
  vi.mocked(getReviewedBatchStatus).mockResolvedValue(pendingStatus);rememberArtifact(artifact);
  const priorRequests=vi.mocked(consoleCall).mock.calls.length;
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={{readiness:{proposal_transport:'owner_export'},recheck:vi.fn()} as unknown as LiveSetupContext} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   const observed={...pendingStatus};
   if(outcome==='nonce_unknown')delete observed.nonce_matches;
   if(outcome==='nonce_changed')observed.nonce_matches=false;
   if(outcome==='advanced'){observed.execution_status='not_observed';observed.nonce_matches=false;}
   if(outcome==='wrong_safe')observed.safe_address='0x'+'9'.repeat(40);
   if(outcome==='wrong_hash')observed.safe_tx_hash='0x'+'9'.repeat(64);
   vi.mocked(getReviewedBatchStatus).mockResolvedValue(observed);
   await act(async()=>{buttons(view).find(n=>label(n)==='Download for your Safe app')!.props.onClick();});
   // Nothing is sent; only the download itself is remembered.
   expect(vi.mocked(consoleCall).mock.calls.length).toBe(priorRequests);
   if(outcome==='pending'){
    expect(click).toHaveBeenCalledOnce();
    expect(await (objectUrl.mock.calls[0][0] as Blob).text()).toBe(artifact.json);
   }else expect(click).not.toHaveBeenCalled();
  }finally{await act(async()=>view?.unmount());objectUrl.mockRestore();vi.unstubAllGlobals();}
 });
 // A new review never inherits the last review's answer.
 it('forgets the last answer when the review changes',async()=>{
  const storage=new Map<string,string>();
  vi.stubGlobal('sessionStorage',{getItem:(key:string)=>storage.get(key)??null,setItem:(key:string,value:string)=>storage.set(key,value),removeItem:(key:string)=>storage.delete(key)});
  vi.mocked(getReviewedBatchStatus).mockImplementation(async(id:{safe_tx_hash:string})=>({...pendingStatus,safe_tx_hash:id.safe_tx_hash}));
  vi.mocked(consoleCall).mockResolvedValue({outcome:'refused',reason_code:'stale_nonce',owner_summary:'Your Safe has moved on, so this change can no longer go through.',export_allowed:false,safe_tx_hash:artifact.identity.safe_tx_hash});
  rememberArtifact(artifact);
  const next={...artifact,identity:{...artifact.identity,safe_tx_hash:'0x'+'c'.repeat(64)}} as SetupArtifact;
  rememberArtifact(next);
  const live={readiness:{proposal_transport:'safe_service'},recheck:vi.fn()} as unknown as LiveSetupContext;
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={live} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   await act(async()=>{buttons(view).find(n=>label(n)==='Send to your Safe app instead')!.props.onClick();});
   expect(JSON.stringify(view.toJSON())).toContain('can no longer go through');
   await act(async()=>{view.update(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={next.identity} live={live} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   expect(JSON.stringify(view.toJSON())).not.toContain('can no longer go through');
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
 // After a reload the engine's last answer still rules: the saved answer is shown; only an attempt that may be
 // pending (file_blocked) keeps the file hidden, so a stale refusal never does.
 it('shows the saved answer after a reload and hides the file only while an attempt may be pending',async()=>{
  vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
  vi.mocked(getReviewedBatchStatus).mockResolvedValue({...pendingStatus,proposal_answer:{outcome:'refused',reason_code:'queue_occupied',owner_summary:'Another change is already waiting in your Safe app. Approve or reject it first.',export_allowed:false,file_blocked:false}});
  rememberArtifact(artifact);
  let first!:ReactTestRenderer;
  try{
   await act(async()=>{first=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={{readiness:{proposal_transport:'safe_service'},recheck:vi.fn()} as unknown as LiveSetupContext} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   expect(JSON.stringify(first.toJSON())).toContain('Another change is already waiting in your Safe app.');
   expect(buttons(first).map(label)).toContain('Download for your Safe app');
  }finally{await act(async()=>first?.unmount());}
  vi.mocked(getReviewedBatchStatus).mockResolvedValue({...pendingStatus,proposal_answer:{outcome:'unknown',reason_code:'outcome_unknown',owner_summary:'Orbit can’t tell yet whether your change reached your Safe app.',export_allowed:false,file_blocked:true}});
  rememberArtifact(artifact);
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={{readiness:{proposal_transport:'safe_service'},recheck:vi.fn()} as unknown as LiveSetupContext} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   expect(JSON.stringify(view.toJSON())).toContain('Orbit can’t tell yet whether your change reached your Safe app.');
   expect(buttons(view).map(label)).not.toContain('Download for your Safe app instead');
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
});

describe('review saved while generation is in flight',()=>{
 it.each(['valid','missing','wrong-safe','wrong-reference','failed'])('recovers once or preserves the original refusal: %s',async(mode)=>{
  vi.stubGlobal('sessionStorage',{getItem:()=>null});
  const id=actual.body.reviewed_batch;
  const destination={safe:id.safe,chain:'base',chainId:8453,address:id.expected_safe};
  const saved={identity:id,json:JSON.stringify(actual.body.tx_builder_json),body:{...actual.body,sim:'NOT verified: fork unavailable'}} as unknown as SetupArtifact;
  const original='This exact review already exists; recover its original artifact instead of regenerating it';
  vi.mocked(consoleCallRaw).mockReset().mockRejectedValue(new Error(original));
  const recoverBatch=vi.fn().mockResolvedValueOnce(null).mockResolvedValueOnce(null);
  if(mode==='failed')recoverBatch.mockRejectedValueOnce(new Error('recovery unavailable'));
  else recoverBatch.mockResolvedValueOnce(mode==='missing'?null:mode==='wrong-safe'?{...saved,identity:{...id,expected_safe:address}}:mode==='wrong-reference'?{...saved,identity:{...id,safe_tx_hash:hash}}:saved);
  const onIdentity=vi.fn(),onVerified=vi.fn();
  const transport={recoverBatch} as unknown as import('./setupIntegration').ScopedSetupTransport;
  const live={readiness:{can_generate:true},backToPackages:vi.fn(),recheck:vi.fn()} as unknown as LiveSetupContext;
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={null} live={live} transport={transport} onIdentity={onIdentity} onVerified={onVerified}/>);});
   // Generation runs by itself once the existing-review check has answered.
   expect(consoleCallRaw).toHaveBeenCalledExactlyOnceWith('generate_onboarding_batch',{safe:id.safe});
   expect(recoverBatch).toHaveBeenCalledTimes(3);
   expect(onVerified).not.toHaveBeenCalled();
   const text=JSON.stringify(view.toJSON());
   if(mode==='valid'){
    expect(onIdentity).toHaveBeenCalledExactlyOnceWith(id);
    expect(text).toContain('Orbit couldn’t test-run this transaction just now.');
    expect(text).not.toContain(original);
   }else{
    expect(onIdentity).not.toHaveBeenCalled();
    expect(text).toContain('That step did not complete. Nothing was sent twice.');expect(text).not.toContain(original);
   }
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
});

it('says why a step was refused in Orbit’s words',async()=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null});
 vi.mocked(getReviewedBatchStatus).mockResolvedValue({...confirmed,postconditions:{root_matches:true,module_enabled:true,operator_active:true},execution_postconditions_met:true});
 const finalize=vi.fn().mockRejectedValue(Object.assign(new Error('raw detail'),{data:{owner_words:'Orbit’s own sentence.'}}));
 const transport={finalize,recoverBatch:vi.fn().mockResolvedValue(null)} as unknown as ScopedSetupTransport;let view!:ReactTestRenderer;
 try{
  await act(async()=>{view=create(<SetupReview context={{chain:'mainnet',chainId:1,destination:scope}} identity={identity} live={{readiness:{proposal_transport:'owner_export'},recheck:vi.fn()} as unknown as LiveSetupContext} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
  const text=JSON.stringify(view.toJSON());
  expect(text).toContain('Orbit’s own sentence.');expect(text).not.toContain('raw detail');expect(text).not.toContain('That step did not complete');
 }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
});

it('retains exact review and activation retry after local activation fails',async()=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null});
 vi.mocked(getReviewedBatchStatus).mockResolvedValue({...confirmed,postconditions:{root_matches:true,module_enabled:true,operator_active:true},execution_postconditions_met:true});
 const finalize=vi.fn().mockRejectedValue(new Error('Local activation failed'));
 const transport={finalize,recoverBatch:vi.fn().mockResolvedValue(null)} as unknown as ScopedSetupTransport;
 const onVerified=vi.fn();let view!:ReactTestRenderer;
 try{
  await act(async()=>{view=create(<SetupReview context={{chain:'mainnet',chainId:1,destination:scope}} identity={identity} live={{readiness:{proposal_transport:'owner_export'},recheck:vi.fn()} as unknown as LiveSetupContext} transport={transport} onIdentity={vi.fn()} onVerified={onVerified}/>);});
  // Activation ran by itself on arrival and failed; Finish is the explicit retry.
  expect(finalize).toHaveBeenCalledExactlyOnceWith({chain:'mainnet',chainId:1,destination:scope},identity);
  expect(JSON.stringify(view.toJSON())).toContain('That step did not complete. Nothing was sent twice.');
  expect(JSON.stringify(view.toJSON())).toContain('Approved. Finishing up.');
  await act(async()=>{view.root.findAllByType('button').find(n=>n.children.join('')==='Finish')!.props.onClick();});
  expect(finalize).toHaveBeenCalledTimes(2);
  expect(JSON.stringify(view.toJSON())).toContain('Finish');
  expect(JSON.stringify(view.toJSON())).not.toContain('Continue to Safe funding');
  expect(onVerified).not.toHaveBeenCalled();
 }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
});

it.each([false,true])('offers explicit pre-artifact owner-export repair and preserves refusal (%s)',async fail=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null});
 const selectTransport=fail?vi.fn().mockRejectedValue(new Error('Pending packages differ')):vi.fn().mockResolvedValue(undefined);
 const transport={selectTransport,recoverBatch:vi.fn().mockResolvedValue(null)} as unknown as ScopedSetupTransport;
 const recheck=vi.fn(),onVerified=vi.fn(),prepare=vi.fn();let view!:ReactTestRenderer;
 const context={chain:'mainnet',chainId:1,destination:scope};
 try{
  await act(async()=>{view=create(<SetupReview context={context} identity={null} live={{readiness:{proposal_transport:'owner_export',can_generate:false},registrationUnknown:false,recheck,run:prepare} as unknown as LiveSetupContext} transport={transport} onIdentity={vi.fn()} onVerified={onVerified}/>);});
  expect(selectTransport).not.toHaveBeenCalled();
  await act(async()=>{view.root.findAllByType('button').find(n=>n.children.join('')==='Refresh owner-export setup')!.props.onClick();});
  expect(selectTransport).toHaveBeenCalledExactlyOnceWith(context,'owner_export');
  expect(recheck).toHaveBeenCalledTimes(fail?0:1);expect(onVerified).not.toHaveBeenCalled();expect(prepare).not.toHaveBeenCalled();
  if(fail)expect(JSON.stringify(view.toJSON())).toContain('That step did not complete. Nothing was sent twice.');
 }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
});

// A network with no Safe transaction service skips the proposer stage with one sentence; the review, in export mode,
// says it once. In service mode a skipped stage is not the review's business.
describe('proposer stage skipped for a network without a Safe service',()=>{
 const reason='Owner export required: this network has no Safe transaction service, so the owners execute the exported setup batch.';
 it.each([['owner_export',true],['safe_service',false]] as const)('shows the skipped reason once in %s mode: %s',async(transport,shown)=>{
  vi.stubGlobal('sessionStorage',{getItem:()=>null});
  vi.mocked(getReviewedBatchStatus).mockResolvedValue(null as never);
  const live={readiness:{proposal_transport:transport,can_generate:false},registrationUnknown:false,rail:{stages:[{id:'proposer_set',label:'Register proposer',authority:'auto',status:{kind:'skipped',reason}}]},recheck:vi.fn(),run:vi.fn()} as unknown as LiveSetupContext;
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'hyperevm',chainId:999,destination:{...scope,chain:'hyperevm',chainId:999}}} identity={null} live={live} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   const text=JSON.stringify(view.toJSON());
   expect(text.split(reason)).toHaveLength(shown?2:1);
   expect(text).not.toContain('tx-service slug');
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
});

// Setup stops at one plain question until the owner chooses the wait between actions, then prepares again with it.
describe('wait between actions',()=>{
 it('stops on the question, saves the pick through the owner route, then prepares again',async()=>{
  vi.stubGlobal('sessionStorage',{getItem:()=>null});
  const fetchMock=vi.fn().mockResolvedValue({ok:true,status:200,json:async()=>({saved:true,seconds:600})});
  vi.stubGlobal('fetch',fetchMock);
  const id=actual.body.reviewed_batch;
  const destination={safe:id.safe,chain:'base',chainId:8453,address:id.expected_safe};
  const saved={identity:id,json:JSON.stringify(actual.body.tx_builder_json),body:{...actual.body}} as unknown as SetupArtifact;
  const stop=Object.assign(new Error('How long should your agent wait between actions of the same kind?'),{status:400,data:{code:'module_cooldown_choice_needed'}});
  vi.mocked(consoleCallRaw).mockReset().mockRejectedValueOnce(stop).mockRejectedValueOnce(new Error('unreachable'));
  const recoverBatch=vi.fn().mockResolvedValue(null);
  const transport={recoverBatch} as unknown as import('./setupIntegration').ScopedSetupTransport;
  const live={readiness:{can_generate:true},backToPackages:vi.fn(),recheck:vi.fn()} as unknown as LiveSetupContext;
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={null} live={live} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   const text=JSON.stringify(view.toJSON());
   expect(text).toContain('One choice before you approve.');
   expect(text).not.toContain('That step did not complete');
   const radios=view.root.findAllByType('input');
   expect(radios.every(r=>r.props.checked===false)).toBe(true);
   expect(consoleCallRaw).toHaveBeenCalledTimes(1);
   // The page never prepares again on its own while the question is open.
   vi.mocked(consoleCallRaw).mockReset().mockResolvedValue({text:'{}',body:{}});
   await act(async()=>radios[2].props.onChange());
   const use=view.root.findAllByType('button').find(b=>b.children.join('').includes('Use this wait'))!;
   recoverBatch.mockResolvedValue(saved);
   await act(async()=>{await use.props.onClick();for(let i=0;i<6;i++)await Promise.resolve();});
   expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({chain_id:8453,seconds:600});
   expect(JSON.stringify(view.toJSON())).not.toContain('One choice before you approve.');
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
});

// A reviewed update already waits for approval, so the review says so in plain words and offers
// nothing to prepare again; any other not-ready state keeps its own line and buttons.
it('a prepared update waiting for approval says so plainly, with no Prepare review',async()=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null});
 const transport={selectTransport:vi.fn(),recoverBatch:vi.fn().mockResolvedValue(null)} as unknown as ScopedSetupTransport;
 const checkRequestStatus=vi.fn(),run=vi.fn();let view!:ReactTestRenderer;
 const context={chain:'mainnet',chainId:1,destination:scope};
 const render=(owner_batch_ready:boolean)=>create(<SetupReview context={context} identity={null} live={{readiness:{can_generate:false,owner_batch_ready},registrationUnknown:false,recheck:vi.fn(),run,checkRequestStatus,canRun:true} as unknown as LiveSetupContext} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>);
 try{
  await act(async()=>{view=render(true);});
  const json=JSON.stringify(view.toJSON()),labels=view.root.findAllByType('button').map(b=>b.children.join(''));
  expect(json).toContain(UPDATE_WAITING);
  expect(UPDATE_WAITING).toMatch(/^Your update is ready and waiting for your approval in your Safe app\./);
  expect(json).not.toContain('Checking the required setup preparation');
  expect(labels).not.toContain('Prepare review');
  await act(async()=>{view.root.findAllByType('button').find(b=>b.children.join('')==='Check again')!.props.onClick();});
  expect(checkRequestStatus).toHaveBeenCalledTimes(1);expect(run).not.toHaveBeenCalled();
  await act(async()=>view.unmount());
  await act(async()=>{view=render(false);});
  // Nothing waiting and a run that can start: preparing runs by itself as a list.
  expect(JSON.stringify(view.toJSON())).toContain('Preparing your setup.');expect(run).toHaveBeenCalledOnce();
  expect(JSON.stringify(view.toJSON())).not.toContain(UPDATE_WAITING);
 }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
});

// Under a flaky connection Orbit answers module_creation_unverified with retry:true. The page tries again by itself (a few times,
// then leaves Try again), and once a stopped run clears it prepares again rather than showing "Running…" with nothing running.
describe('an unchecked setup is tried again',()=>{
 const id=actual.body.reviewed_batch;
 const destination={safe:id.safe,chain:'base',chainId:8453,address:id.expected_safe};
 const saved={identity:id,json:JSON.stringify(actual.body.tx_builder_json),body:{...actual.body}} as unknown as SetupArtifact;
 const unchecked=(retry:boolean)=>Object.assign(new Error('could not check'),{status:400,data:{code:'module_creation_unverified',retry}});
 const mount=async(live:LiveSetupContext,recoverBatch:ReturnType<typeof vi.fn>)=>{let view!:ReactTestRenderer;await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={null} live={live} transport={{recoverBatch} as unknown as ScopedSetupTransport} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});return view;};
 const generates=()=>vi.mocked(consoleCallRaw).mock.calls.filter(c=>c[0]==='generate_onboarding_batch').length;
 it('retries a retry:true refusal by itself, and stops after a few tries',async()=>{
  vi.useFakeTimers();vi.stubGlobal('sessionStorage',{getItem:()=>null});
  vi.mocked(consoleCallRaw).mockReset().mockRejectedValue(unchecked(true));
  const recoverBatch=vi.fn().mockResolvedValue(null);
  const live={readiness:{can_generate:true},backToPackages:vi.fn(),recheck:vi.fn()} as unknown as LiveSetupContext;
  let view!:ReactTestRenderer;
  try{
   view=await mount(live,recoverBatch);
   expect(generates()).toBe(1);
   expect(JSON.stringify(view.toJSON())).toContain('Orbit couldn’t check your setup just now and is trying again. Nothing is lost.');
   for(let i=0;i<20;i++)await act(async()=>{await vi.advanceTimersByTimeAsync(10_000);});
   const tries=generates();
   expect(tries).toBe(5);
   expect(view.root.findAllByType('button').some(b=>b.children.join('')==='Check again')).toBe(true);
  }finally{await act(async()=>view?.unmount());vi.useRealTimers();vi.unstubAllGlobals();}
 });
 it('does not retry by itself when Orbit says retrying can’t help',async()=>{
  vi.useFakeTimers();vi.stubGlobal('sessionStorage',{getItem:()=>null});
  vi.mocked(consoleCallRaw).mockReset().mockRejectedValue(unchecked(false));
  const live={readiness:{can_generate:true},backToPackages:vi.fn(),recheck:vi.fn()} as unknown as LiveSetupContext;
  let view!:ReactTestRenderer;
  try{
   view=await mount(live,vi.fn().mockResolvedValue(null));
   for(let i=0;i<10;i++)await act(async()=>{await vi.advanceTimersByTimeAsync(10_000);});
   expect(generates()).toBe(1);
  }finally{await act(async()=>view?.unmount());vi.useRealTimers();vi.unstubAllGlobals();}
 });
 it('prepares again once a stopped run clears',async()=>{
  vi.stubGlobal('sessionStorage',{getItem:()=>null});
  vi.mocked(consoleCallRaw).mockReset().mockRejectedValue(unchecked(false));
  const recoverBatch=vi.fn().mockResolvedValue(null);
  const base={readiness:{can_generate:true},backToPackages:vi.fn(),recheck:vi.fn()};
  let view!:ReactTestRenderer;
  try{
   view=await mount(base as unknown as LiveSetupContext,recoverBatch);
   expect(generates()).toBe(1);
   const rerender=async(live:object)=>act(async()=>{view.update(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={null} live={live as unknown as LiveSetupContext} transport={{recoverBatch} as unknown as ScopedSetupTransport} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   await rerender({...base,stopped:true});
   await rerender({...base,stopped:false});
   for(let i=0;i<6;i++)await act(async()=>{await Promise.resolve();});
   // A fresh try runs, so "Preparing your setup." is never shown with nothing running.
   expect(generates()).toBe(2);
   // Saved setup found on the next clear: the page moves on.
   recoverBatch.mockResolvedValue(saved);
   await rerender({...base,stopped:true});
   await rerender({...base,stopped:false});
   for(let i=0;i<6;i++)await act(async()=>{await Promise.resolve();});
   expect(JSON.stringify(view.toJSON())).not.toContain('Preparing your setup.');
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
});

// The signer step (and any setting) this approval also approves is shown before the approve button, never only
// inside the closed "Technical details".
describe('what the setup also approves',()=>{
 const steps={kind:'activation_steps',title:'Also approved with this transaction',rows:[{text:'Orbit’s signer on your Hyperliquid account',status:'added' as const,detail:'Lets Orbit set stop-loss and take-profit orders for you.'}]};
 const settings_review={digest:hash,root:hash,entries:[{kind:'activation_steps',chain:'base',revision:'0xr',approval:'with_this_batch',position_ids:['1'],removed_position_ids:[],leaf_digest:hash}],owner_text:{heading:'Settings you approve with this transaction',lead:'You also approve the settings below.',sections:[steps]}};
 const artifact={identity:actual.body.reviewed_batch,json:JSON.stringify(actual.body.tx_builder_json),body:{...actual.body,effect_review:emitted,settings_review}} as unknown as SetupArtifact;
 const destination={safe:artifact.identity.safe,chain:'base',chainId:8453,address:artifact.identity.expected_safe};
 const pendingStatus={...confirmed,safe:destination.safe,safe_address:destination.address,chain:'base',chain_id:8453,safe_tx_hash:artifact.identity.safe_tx_hash,execution_status:'pending',execution:null,nonce_matches:true} as ReviewedBatchStatus;
 const inside=(node:{type:unknown;parent:unknown}):boolean=>{let n=node as {type:unknown;parent:unknown}|null;while(n){if(n.type==='details')return true;n=n.parent as typeof n;}return false;};
 const shown=async(sections:object[],check:(view:ReactTestRenderer,placed:(words:string)=>string[])=>void)=>{
  const a={...artifact,body:{...artifact.body,settings_review:{...settings_review,owner_text:{...settings_review.owner_text,sections}}}} as unknown as SetupArtifact;
  vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});vi.mocked(getReviewedBatchStatus).mockResolvedValue(pendingStatus);rememberArtifact(a);
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={a.identity} live={{readiness:{proposal_transport:'safe_service'},recheck:vi.fn()} as unknown as LiveSetupContext} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   check(view,words=>view.root.findAll(n=>n.children.some(c=>typeof c==='string'&&c.includes(words))).map(n=>inside(n as never)?'folded':'plain'));
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 };
 it('folds only the fee top-ups and the wait, complete, and keeps markets, signer and anything unknown in plain view',async()=>{
  const row=(text:string,detail?:string)=>({text,status:'added',detail});
  await shown([{kind:'gas_top_up',title:'Gas top-ups on Base',rows:[row('0.0005 ETH each time')],note:'It is not a total.'},{kind:'perp_markets',title:'Trading markets on Base',rows:[row('BTC perpetual, USDC margin')],note:'About leverage.'},steps,
   {kind:'module_cooldowns',title:'Wait between actions',rows:[row('At most one swap every 2 minutes')],note:'You chose this wait.'},{kind:'something_new',title:'A new setting',rows:[row('A new row')]}],(_view,placed)=>{
   for(const words of ['Gas top-ups on Base','0.0005 ETH each time','It is not a total.','Wait between actions','At most one swap every 2 minutes','You chose this wait.'])expect(placed(words),words).toEqual(['folded']);
   for(const words of ['Trading markets on Base','BTC perpetual, USDC margin','About leverage.','Orbit’s signer on your Hyperliquid account','A new setting','A new row'])expect(placed(words),words).toEqual(['plain']);
   expect(placed('You also approve the settings below.')).toEqual(['plain','folded']);
  });
 });
 it('says a copied wait once in plain view, in Orbit’s words, and nothing about a wait the owner chose',async()=>{
  const line='Wait between actions of the same kind: 2 minutes, copied from your wallet on Base.';
  const wait=(more:object)=>({kind:'module_cooldowns',title:'Wait between actions',rows:[{text:'At most one swap every 2 minutes',status:'added'}],...more});
  const top={kind:'gas_top_up',title:'Gas top-ups on Base',rows:[{text:'0.0005 ETH each time',status:'added'}]};
  const copied=wait({note:`${line}\nYour signature turns this on.`});
  await shown([top,steps,copied],(_view,placed)=>{
   expect(placed(line)).toEqual(['plain']);
   for(const words of ['At most one swap every 2 minutes','Your signature turns this on.'])expect(placed(words),words).toEqual(['folded']);
  });
  await shown([top,steps,wait({note:'You chose this wait. Your signature turns it on.'})],(view,placed)=>{
   expect(placed('copied from')).toEqual([]);expect(view.root.findAll(n=>n.props['data-wait-copied']!==undefined)).toHaveLength(0);
   expect(placed('You chose this wait.')).toEqual(['folded']);
  });
 });
 it('folds nothing without the summary that names the top-ups, also once the approval has started',async()=>{
  const sections=[{kind:'gas_top_up',title:'Gas top-ups on Base',rows:[{text:'0.0005 ETH each time to a wallet',status:'added'}]},steps];
  const a={...artifact,body:{...artifact.body,effect_review:{...emitted,packages:[]},settings_review:{...settings_review,owner_text:{...settings_review.owner_text,sections}}}} as unknown as SetupArtifact;
  vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});vi.stubGlobal('document',{createElement:()=>({click:vi.fn(),href:'',download:''})});
  const url=vi.spyOn(URL,'createObjectURL').mockReturnValue('blob:test');
  vi.mocked(getReviewedBatchStatus).mockResolvedValue(pendingStatus);vi.mocked(consoleCall).mockReset().mockResolvedValue({recorded:true});rememberArtifact(a);
  let view!:ReactTestRenderer;const press=(name:string)=>view.root.findAllByType('button').find(b=>b.children.join('')===name);
  const where=()=>view.root.findAll(n=>n.children.some(c=>typeof c==='string'&&c.includes('0.0005 ETH each time to a wallet'))).map(n=>inside(n as never)?'folded':'plain');
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={a.identity} live={{readiness:{proposal_transport:'owner_export'},recheck:vi.fn()} as unknown as LiveSetupContext} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   expect(where()).toEqual(['plain']);
   await act(async()=>{press('Download for your Safe app')!.props.onClick();});for(let i=0;i<6;i++)await act(async()=>{await Promise.resolve();});
   expect(press('Download again')).toBeTruthy();expect(where()).toEqual(['plain']);
  }finally{await act(async()=>view?.unmount());url.mockRestore();vi.unstubAllGlobals();}
 });
 it('shows settings that can’t be read as one warning in plain view',async()=>{
  await shown([{kind:'activation_steps',title:'t',rows:[{text:'',status:'added'}]}],(_view,placed)=>expect(placed('couldn\'t be shown')).toEqual(['plain']));
 });
 it('shows it once, in plain view, with the summary',async()=>{
  vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
  vi.mocked(getReviewedBatchStatus).mockResolvedValue(pendingStatus);
  rememberArtifact(artifact);
  let view!:ReactTestRenderer;
  try{
   await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:8453,destination}} identity={artifact.identity} live={{readiness:{proposal_transport:'safe_service'},recheck:vi.fn()} as unknown as LiveSetupContext} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
   const text=JSON.stringify(view.toJSON());
   // The plain summary shows, so the technical list is folded away.
   expect(view.root.findAll(n=>n.type==='summary').map(n=>n.children.join(''))).toContain('Technical details');
   for(const words of ['Also approved with this transaction','Orbit’s signer on your Hyperliquid account','Lets Orbit set stop-loss and take-profit orders for you.']){
    expect(text.split(words).length-1,words).toBe(1);
    const at=view.root.findAll(n=>n.children.some(c=>typeof c==='string'&&c.includes(words)));
    expect(at.length,words).toBeGreaterThan(0);
    for(const node of at)expect(inside(node as never),words).toBe(false);
   }
  }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
 });
});

// After the limits signature, preparing found the packages not installed and started the install run; Orbit's next read
// (can_generate false) then started a second identical run 20 ms later. The first automatic run starts once per setup.
it('starts the first automatic preparation run once, from either path',async()=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null});
 vi.mocked(consoleCallRaw).mockReset().mockRejectedValue(Object.assign(new Error('not installed'),{status:400,data:{code:'packages_not_installed'}}));
 const id=actual.body.reviewed_batch,destination={safe:id.safe,chain:'base',chainId:8453,address:id.expected_safe};
 const transport={recoverBatch:vi.fn().mockResolvedValue(null)} as unknown as ScopedSetupTransport;
 const runAuto=vi.fn(async()=>undefined);
 const live=(can_generate:boolean)=>({readiness:{can_generate},registrationUnknown:false,canRun:true,running:false,backToPackages:vi.fn(),recheck:vi.fn(),run:vi.fn(),runAuto}) as unknown as LiveSetupContext;
 const page=(l:LiveSetupContext)=><SetupReview context={{chain:'base',chainId:8453,destination}} identity={null} live={l} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>;
 let view!:ReactTestRenderer;
 try{
  await act(async()=>{view=create(page(live(true)));});
  expect(runAuto).toHaveBeenCalledTimes(1);
  // Orbit's next read: still not ready to generate, so the page shows the install as running.
  await act(async()=>{view.update(page(live(false)));});
  expect(runAuto).toHaveBeenCalledTimes(1);
 }finally{await act(async()=>view?.unmount());vi.unstubAllGlobals();}
});
