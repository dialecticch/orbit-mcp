import {callOrbit} from '../transport';
import {useCallback,useMemo,useRef,useState} from 'react';
import {QuietChecking} from './QuietChecking';
import {consoleCall,type OnboardingStatus,type ReviewedBatchIdentity} from '../api';
import {addChainContextArgs,exactAddChainContext} from '../console/ownerShellModel';
import type {SafeScope} from '../console/ownerNavigation';
import {sameScope} from '../console/ownerNavigation';
import {LiveWizard} from './Wizard';
import {AddNetworkPhases} from './Stepper';
import {AccessCodeGate} from './AccessCodeGate';
import {GatherForm} from './GatherForm';
import {fetchRail,recordInputs,recordRpcProfile,runSetup,type Envelope} from './envelope';
import {SetupReview} from './SetupReview';
import {SetupProposer} from './SetupProposer';
import {SetupCredential} from './SetupCredential';
import {RpcRecovery,type RpcProfile} from './RpcRecovery';
import {SafeKeyRecovery} from './SafeKeyRecovery';
import {useSetupBusy} from './setupActivity';
import {SetupFunding,SetupProtection} from './SetupFunding';
import {addNetworkStartKey} from './AddNetworkPlan';
import type {ProductionSetupProps,SetupContext,WizardIntegration,LastSetupRequest,SetupReviewReceipts} from './setupIntegration';
import {fundingChainName} from './FundingDestination';
import {chainName} from '../console/ChainIcon';
import type {AddChainContext} from '../console/ownerShellAdapters';
/** Distinct, non-zero addresses and a threshold that fits them. */
function validOwners(owners:string[],threshold:number|null):threshold is number{
 return !!owners.length&&!!threshold&&threshold<=owners.length&&new Set(owners.map(a=>a.toLowerCase())).size===owners.length&&!owners.some(a=>!/^0x[0-9a-f]{40}$/i.test(a)||/^0x0{40}$/i.test(a));
}
/** The context is supplied by the real read-only add-chain API; saved receipts need human review. */
/** Orbit already has a connection for the network being added, so the form asks for none. */
export function connectionSaved(context:AddChainContext|null):boolean {return !!context?.destination.rpc_status&&context.destination.rpc_status!=='missing';}
export function inheritedInputs(context:AddChainContext|null):{owners:string[];threshold:number;provenance:string;copied?:boolean}|undefined {
 if(!context)return undefined;
 // Owners Orbit read from the source wallet on chain are copied, with no review step.
 const read=context.copied_owners;
 if(read?.read_from_chain&&context.inheritance_requires_review===false&&validOwners(read.owners,read.threshold))
  return {owners:read.owners,threshold:read.threshold,provenance:`These owner addresses come from your Orbit wallet on ${chainName(read.from_chain)}.`,copied:true};
 const saved=(context.destination as AddChainContext['destination']&{recorded_inputs?:{signers:string[];threshold:number}|null}).recorded_inputs;
 const owners=saved?.signers??context.source.owners,threshold=saved?.threshold??context.source.threshold;
 if(!validOwners(owners,threshold))return undefined;
 // Where the prefilled owners came from, in plain words, on the owners question only.
 return {owners,threshold,provenance:saved?'These are the owner addresses you saved for this network. Check them before continuing.':`These owner addresses come from your Orbit wallet on ${chainName(context.source.chain)}. Check them before continuing.`};
}
/** The destination a setup may adopt from a status read.
 * Without a source: only the Safe being set up (`setup_target`). Adding a network: only the destination the network's
 * add-chain record names, for this source (name, address and chain id), whatever its own address.
 * A chain-only guess or an address match never is. */
export function adoptedDestination(status:OnboardingStatus|null,network:{chain:string;chain_id:number},source?:SafeScope):SafeScope|null {
 const p=status?.batch_prerequisites as (OnboardingStatus['batch_prerequisites']&{machine_source?:string;add_chain_source?:{safe?:string|null;address?:string|null;chain_id?:number|null}|null})|undefined;
 if(!p||p.chain!==network.chain||!p.machine||!/^0x[0-9a-f]{40}$/i.test(p.safe_address)||/^0x0{40}$/i.test(p.safe_address))return null;
 const candidate={safe:p.machine,chain:p.chain,chainId:network.chain_id,address:p.safe_address.toLowerCase()};
 if(source){
  const from=p.add_chain_source;
  return p.machine_source==='add_chain_destination'&&from?.safe===source.safe&&from.address?.toLowerCase()===source.address.toLowerCase()&&from.chain_id===source.chainId?candidate:null;
 }
 return p.machine_source==='setup_target'?candidate:null;
}
export function ProductionSetupAdapter(props:ProductionSetupProps) {
 const {route,context:sourceContext,network,token,presets,navigate,onAddChain,transport,protection,configuredOnNetwork}=props;
 const setupBusy=useSetupBusy();
 const callbacks=useRef({navigate,onAddChain,route,onExisting:props.onExisting});callbacks.current={navigate,onAddChain,route,onExisting:props.onExisting};
 const [refreshedContext,setRefreshedContext]=useState<{base:string;value:AddChainContext}|null>(null);
 const currentContext=refreshedContext?.base===sourceContext?.revision?refreshedContext?.value:sourceContext;
 const localReviewReceipts=useRef<SetupReviewReceipts>({gas:null,allowlist:null});
 const reviewReceipts=props.reviewReceipts??localReviewReceipts.current;
 const [observed,setObserved]=useState<SafeScope|null>(null);
 // The utilities the current screen can use; none until it says so.
 const [utilities,setUtilities]=useState({rpc:false,safeKey:false});
 const onUtilities=useCallback((need:{rpc:boolean;safeKey:boolean})=>setUtilities(old=>old.rpc===need.rpc&&old.safeKey===need.safeKey?old:need),[]);
 const source=route.journey?.kind==='add-chain'?route.journey.source:undefined;
 const destination=route.scope??route.journey?.destination?.scope??(observed?.chain===network.chain?observed:undefined);
 const onStatus=useCallback((status:OnboardingStatus|null)=>{
  const candidate=adoptedDestination(status,network,source);
  if(!candidate)return;
  setObserved(old=>old&&sameScope(old,candidate)?old:candidate);
 },[network.chain,network.chain_id,source?.address]); // eslint-disable-line react-hooks/exhaustive-deps
 // The copy embedded in Overview never moves the page. It keeps the reviewed batch it reads to itself;
 // only the owner's own Continue opens the setup page.
 const embedded=props.embedded===true;
 const [embeddedReview,setEmbeddedReview]=useState<string|null>(null);
 const reviewHash=embedded?embeddedReview:route.review?.kind==='batch'?route.review.safeTxHash:null;
 const identity:ReviewedBatchIdentity|null=destination&&reviewHash?{safe:destination.safe,expected_safe:destination.address,expected_chain_id:destination.chainId,safe_tx_hash:reviewHash}:null;
 const setupContext=useMemo<SetupContext>(()=>({chain:network.chain,chainId:network.chain_id,...(destination?{destination}:{}),...(source?{source,contextRevision:currentContext?.revision,returnTo:route.journey?.kind==='add-chain'?route.journey.returnTo:undefined}:{})}),[network.chain,network.chain_id,destination?.safe,destination?.address,source?.safe,source?.address,currentContext?.revision,route.journey?.kind==='add-chain'?route.journey.returnTo:null]);
 // The wallet Orbit adopts while setup runs re-keys setup on purpose: the gas and transfer reviews are re-read for it.
 // (The view in between keeps the running list on screen; see LiveWizard's shownRail.)
 const contextKey=JSON.stringify({...setupContext,contextRevision:undefined});
 const contextReadKey=JSON.stringify(setupContext);
 const currentRead=useRef(contextReadKey);currentRead.current=contextReadKey;
 const refreshSource=useCallback(async(signal:AbortSignal)=>{
  const currentRoute=callbacks.current.route;
  if(!source||currentRoute.journey?.kind!=='add-chain')return setupContext;
  const scopedRoute={...currentRoute,journey:{...currentRoute.journey,destination:{chain:network.chain,chainId:network.chain_id,...(destination?{scope:destination}:{})}}};
  const args=addChainContextArgs(scopedRoute);if(!args)throw new Error('Source context cannot be refreshed.');
  const fresh=await consoleCall<AddChainContext>('get_add_chain_context',args);
  if(signal.aborted||currentRead.current!==contextReadKey)throw new Error('Setup context changed while refreshing.');
  if(!exactAddChainContext(scopedRoute,fresh))throw new Error('Updated setup context belongs to another source or destination.');
  setRefreshedContext(old=>old&&old.base===sourceContext?.revision&&old.value.revision===fresh.revision?old:{base:sourceContext?.revision??'',value:fresh});
  return {...setupContext,contextRevision:fresh.revision};
 },[contextReadKey,sourceContext?.revision]);
 const [rpcReadVersion,setRpcReadVersion]=useState(0);
 const readRail=useCallback(async(signal:AbortSignal)=>{
  try{
   // Refresh provenance even when an old revision makes the guarded rail refuse.
   const readContext=source?await refreshSource(signal):setupContext;
   if(transport){const answer=await transport.readRail(readContext,signal);if(answer.chain!==network.chain)throw new Error('Scoped rail returned another chain.');return answer;}
   if(source||destination)throw new Error('The scoped setup reader is unavailable. The selected wallet will not be replaced with a default.');
   return await fetchRail(network.chain,token,signal);
  }catch(e){return {outcome:'could_not_observe',chain:network.chain,actor:'kit',why:(e as Error).message} as Envelope;}
 },[rpcReadVersion,contextReadKey,transport,token,refreshSource]);
 const changeRpc=async(profile:RpcProfile)=>{
  const requestedKey=currentRead.current;
  if(transport?.recordRpc)await transport.recordRpc(setupContext,profile);
  else if(source||destination)throw new Error('Changing the network connection is unavailable here.');
  else await recordRpcProfile(network.chain,profile,token);
  if(currentRead.current!==requestedKey)return;
  if(source)await refreshSource(new AbortController().signal);
  setRpcReadVersion(v=>v+1);
 };
 const onIdentity=(id:ReviewedBatchIdentity)=>{
  if(!destination)return;
  if(embedded){setEmbeddedReview(old=>old===id.safe_tx_hash?old:id.safe_tx_hash);return;}
  const route=callbacks.current.route;callbacks.current.navigate({...route,scope:destination,section:'approval',review:{kind:'batch',safeTxHash:id.safe_tx_hash},...(route.journey?{journey:{...route.journey,destination:{chain:destination.chain,chainId:destination.chainId,scope:destination}}}:{})},true);
 };
 // After Prepare again, the old review is forgotten (the route no longer names it).
 const onForgetIdentity=()=>{if(embedded){setEmbeddedReview(null);return;}const {review:_review,...route}=callbacks.current.route;callbacks.current.navigate({...route,section:'progress'},true);};
 const onVerified=()=>{if(destination&&!embedded)callbacks.current.navigate({...callbacks.current.route,scope:destination,section:'funding'},true);};
 const inherited=useMemo(()=>inheritedInputs(currentContext??null),[currentContext?.revision]);
 const integration=useMemo<WizardIntegration>(()=>({
  key:contextKey,scope:destination,onStatus,onUtilities,reviewReceipts,addedNetwork:source?network.chain:undefined,sourceSafe:source?.safe,startConsentKey:source?addNetworkStartKey(network.chain,source.address):undefined,
  readRail,
  readLastRun:async signal=>{
   // No destination yet, and the target chain already has a configured Safe (add-chain's own source, or configuredOnNetwork
   // on the initial path): a chain-only scope answers ambiguously (409), so no Safe named means no call.
   if(!destination&&(source||configuredOnNetwork))return {chain:'',exists:false};
   if(transport){const current=source?await refreshSource(signal??new AbortController().signal):setupContext;return transport.readLastRun(current,signal);}
   if(source||destination)throw new Error('Scoped request recovery is unavailable.');
   const response=await callOrbit(`/api/onboarding/last-run?chain=${encodeURIComponent(network.chain)}`,{signal,headers:{Authorization:`Bearer ${token}`}});
   if(!response.ok)throw new Error('The last setup request could not be checked.');return response.json() as Promise<LastSetupRequest>;
  },
  run:async revisions=>{
   if(transport)return transport.run(setupContext,revisions);
   if(source||destination)throw new Error('The exact scoped runner is not connected. No setup request was sent.');
   return runSetup(network.chain,token,revisions);
  },
  recordInputs:async input=>{
   if(transport){await transport.recordInputs(setupContext,input);if(source)await refreshSource(new AbortController().signal);return;}
   if(source||destination)throw new Error('Scoped destination input recording is unavailable. Saved source settings were preserved.');
   await recordRpcProfile(network.chain,{kind:input.rpcProfile,url:input.rpcProfile==='private'?input.rpcUrl:undefined},token);
   await recordInputs(network.chain,{signers:input.signers,threshold:input.threshold,tier:input.tier,preset:input.preset,balanceAnchor:input.balanceAnchor,packageIds:input.packageIds,proposalTransport:input.proposalTransport},token);
  },
  ...(Array.isArray(currentContext?.copied_packages)&&currentContext!.copied_packages!.length?{copiedPackages:currentContext!.copied_packages!}:{}),
  selectPackages:async ids=>{
   if(!transport)throw new Error('Exact scoped package selection is not connected.');
   await transport.selectPackages(setupContext,ids);if(source)await refreshSource(new AbortController().signal);
  },
  // No "I already have a Safe wallet" here: connecting a Safe Orbit did not set up can't finish yet (it
  // ends on a start screen with no way to the console), so the setup form never offers it.
  gather:submit=><GatherForm key={contextKey} chain={network.chain} paymentModes={network.requires_setup_plan?[]:['operator_pays']} presets={presets} requiresSetupPlan={network.requires_setup_plan} inherited={inherited} connectionSaved={connectionSaved(currentContext??null)} preselect={source&&Array.isArray(currentContext?.copied_packages)?currentContext!.copied_packages!:undefined} onSubmit={submit} onSaveConnection={url=>changeRpc({kind:'private',url})}/>,
  credential:live=><SetupCredential context={setupContext} live={live}/>,
  addChain:live=>{const r=live.readiness;if(!r?.safe_address||/^0x0{40}$/i.test(r.safe_address))return;callbacks.current.onAddChain({safe:r.machine,chain:network.chain,chainId:network.chain_id,address:r.safe_address},'onboarding_completion');},
  proposer:live=><SetupProposer key={contextReadKey} context={setupContext} live={live} transport={transport}/>,
  // Once the setup is active the finishing list follows, so this shows it instead of a passing heading.
  review:live=><SetupReview context={setupContext} live={live} identity={identity} onIdentity={onIdentity} onForgetIdentity={onForgetIdentity} transport={transport} onVerified={onVerified} finishingNext/>,
  protect:live=><SetupProtection context={setupContext} live={live} protection={protection} navigate={(...args)=>callbacks.current.navigate(...args)}/>,
  afterExecution:live=><SetupFunding context={setupContext} identity={identity} live={live} transport={transport} protection={protection} token={token} onIdentity={onIdentity} navigate={(...args)=>callbacks.current.navigate(...args)} onAddChain={(...args)=>callbacks.current.onAddChain(...args)}/>,
 }),[rpcReadVersion,contextReadKey,readRail,transport,protection,onStatus,identity?.safe_tx_hash,inherited,token,presets,route.section,props.onExisting]);
 if(route.review&&route.review.kind!=='batch')return <section className="wz-stop"><h2>Open the intended approval</h2><p>This setup journey needs its exact root-batch reference. Mandate and checkout approvals use their own review surfaces.</p></section>;
 if(source&&route.journey?.kind==='add-chain'&&(!currentContext||!exactAddChainContext({...route,journey:{...route.journey,destination:{chain:network.chain,chainId:network.chain_id,...(destination?{scope:destination}:{})}}},currentContext)))return <QuietChecking chain={network.chain} onCheck={()=>{void refreshSource(new AbortController().signal).catch(()=>{});}}/>;
 return <AccessCodeGate chain={network.chain} token={token} source={source?.safe}><>{/* Adding a network: one quiet line says what is being added and from where; the wallet's own screens show addresses when they matter. */}{source&&<p className="wz-small wz-muted setup-adding-line" aria-label="Source and destination">Adding {fundingChainName(network.chain).replace(/ mainnet$/,'')} to your Orbit wallet on {fundingChainName(source.chain).replace(/ mainnet$/,'')}.</p>}<AddNetworkPhases.Provider value={Boolean(source||route.journey?.kind==='add-chain')}><LiveWizard key={contextKey} chain={network.chain} token={token} presets={presets} network={network} integration={integration} onConsole={props.onExisting} onManage={()=>navigate({page:'home',...(destination?{scope:destination}:{})})} onCeremonies={()=>navigate({page:'settings',group:'approvals',item:'mandate-proposals',...(destination?{scope:destination}:{})})}/></AddNetworkPhases.Provider><div className="wz-col">{!setupBusy&&utilities.rpc&&<RpcRecovery scopeKey={contextKey} onSave={changeRpc}/>}{!setupBusy&&utilities.safeKey&&<SafeKeyRecovery variant="bar" scopeKey={contextKey} onSaved={()=>setRpcReadVersion(v=>v+1)}/>}</div></></AccessCodeGate>;
}
