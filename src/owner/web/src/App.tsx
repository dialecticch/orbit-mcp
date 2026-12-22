import type {SetupReviewReceipts} from './wizard/setupIntegration';
import {Trouble} from './wizard/Trouble';
import {AccessCodeStep,TermsOnFirstScreen,countryRefusal} from './wizard/AccessCodeGate';
import {chainName} from './console/ChainIcon';
import {CheckoutHost,checkoutScope,stageCheckoutIntent,useControlCheckout} from './console/checkoutHost';
import {OnchainControlsPanel} from './console/OnchainControlsPanel';
import {checkoutArgs,checkoutReviewMatches,type CheckoutReview} from './console/PendingChangesPanel';
import {useEffect,useMemo,useRef,useState} from 'react';
import {getAddress} from 'viem';
import {Address} from './wizard/Address';
import {type Pending,type NetworkCapability,TOKEN,consoleCall,refusalData,type OnboardingStatus,getReviewedBatchStatus,getProposal,type Proposal} from './api';
import {mandateReviewRoute} from './console/bindingNavigation';
import {holdRemoval} from './console/changesHold';
import {ProposalRecordView,proposalBelongsToScope} from './console/ProposalRecordView';
import {SignCeremony,proposalTitle} from './components/SignCeremony';
import {GlobalMandatePanel} from './components/GlobalMandatePanel';
import {Console,type ManagedSafe} from './console/Console';
import {OwnerShell,shellSafes} from './console/OwnerShell';
import {resumeSetupRoute,resumeAddChain,chooseAnotherNetwork} from './console/resumeSetupRoute';
import {SetupPanel} from './console/SetupPanel';
import {BatchPanel} from './console/BatchPanel';
import {MandatePanel} from './console/MandatePanel';
import {TargetsPanel} from './console/TargetsPanel';
import {ApprovalsPage} from './console/ApprovalsPage';
import type {Tab} from './landing';
import {AddNetworkPlan} from './wizard/AddNetworkPlan';
import {InitialNetworkChoice,addableNetworks,initialNetworkChoices,networkChoiceEnabled,onlyInitialChoice} from './wizard/InitialNetworkChoice';
import {settingsRoute} from './console/bindingNavigation';
import {isSetupBusy} from './wizard/setupActivity';
import {BrowserAccessChoice} from './wizard/BrowserAccessChoice';
import {ProductionSetupAdapter} from './wizard/ProductionSetupAdapter';
import {createSetupTransports} from './wizard/productionSetupTransport';
import {setupLocallyActive} from './wizard/readiness';
import {statusArgs} from './wizard/statusSource';
import type {ServedPresets} from './wizard/presets';
import {soleDestination} from './console/soleDestination';
import {OWNER_SECTIONS,resolveOwnerNavigation,reviewedBatchIdentity,type OwnerRoute,type SafeScope,type NavigationIssue} from './console/ownerNavigation';
import {useOwnerNavigation,type Navigate} from './console/ownerNavigationHost';
import {scopeForSafe,routeReadKey,readNavigationCatalog,exactReviewedStatus,addChainContextArgs,exactAddChainContext,resolveScopeOnly} from './console/ownerShellModel';
import type {PackageRow} from './console/PackagesPanel';
import type {AddChainContext,OwnerShellAdapters} from './console/ownerShellAdapters';
import {Glyph} from './components/Glyph';
const NO_NETWORKS:NetworkCapability[]=[];
interface Reads {key:string;revision:number;safes:ManagedSafe[];catalog?:PackageRow[];batchMatched?:boolean;proposal?:Proposal;checkout?:CheckoutReview;context:AddChainContext|null;error?:string}
// Each setup failure has its own sentence. A link this Orbit rejects (401/403) can't be fixed by
// checking again, so it uses boot's fresh-link sentence (main.tsx) and nothing else shows.
type SetupTrouble={kind:'read'|'save'|'resume'|'link'|'source';sentence:string};
const READ_TROUBLE:SetupTrouble={kind:'read',sentence:'Orbit couldn’t read your setup progress. Check again in a moment; nothing was changed.'};
const SAVE_TROUBLE:SetupTrouble={kind:'save',sentence:'Your network choice wasn’t saved. Check again, then choose it again.'};
/** Orbit can't tell which wallet a new network copies its setup from (more than one). Asked, never an error. */
const SOURCE_QUESTION:SetupTrouble={kind:'source',sentence:'Copy the setup from which wallet?'};
const LINK_TROUBLE:SetupTrouble={kind:'link',sentence:'This page needs a fresh link. Ask your agent to open your owner page again.'};
const rejectedLink=(e:unknown)=>[401,403].includes((e as {status?:number}|null)?.status??0);
/** A page opened from the agent's link has no earlier page of its own, so browser Back would leave it blank. The
 *  first entry is anchored once (the same address twice), so Back stays on the page; the page's own links lead out. */
export function anchorSetupHistory(h:Pick<History,'state'|'replaceState'|'pushState'>,url:string):void{
 if((h.state as {orbitAnchor?:boolean}|null)?.orbitAnchor)return;
 h.replaceState({orbitNavigation:true,orbitAnchor:true},'',url);
 h.pushState({orbitNavigation:true,orbitAnchor:true},'',url);
}
/** How often a failed workspace read is tried again. */
export const WORKSPACE_RETRY_MS=5000;
export function App({pending,pollErr,wcConfigured,onBusy,initialTab,onboardingChain,presets,networks=NO_NETWORKS,adapters={}}:{
 pending:Pending|null;pollErr:string|null;wcConfigured:boolean;onBusy:(busy:boolean)=>void;initialTab:Tab;onboardingChain:string|null;
 presets:ServedPresets|{unavailable:string};networks?:NetworkCapability[];adapters?:OwnerShellAdapters;
}) {
 const setupReviewReceipts=useRef<SetupReviewReceipts>({gas:null,allowlist:null});
 useEffect(()=>{try{if(typeof history!=='undefined'&&typeof location!=='undefined')anchorSetupHistory(history,location.pathname+location.search+location.hash);}catch{/* Back works as the browser does */}},[]);
 const nav=useOwnerNavigation(networks);
 const fallback:OwnerRoute={page:initialTab==='wizard'?'setup':initialTab==='ceremonies'?'approvals':'home'};
 const route=nav.current.kind==='route'?nav.current.route:fallback;
 const key=routeReadKey(route);
 const [reads,setReads]=useState<Reads|null>(null),[readError,setReadError]=useState<string|null>(null);
 const generation=nav.generation.current;
 const navigate:Navigate=(next,replace)=>{if(generation===nav.generation.current)nav.navigate(next,replace);};
 const [status,setStatus]=useState<OnboardingStatus|null>(null),[setupError,setSetupError]=useState<SetupTrouble|null>(null),[setupRefresh,setSetupRefresh]=useState(0);
 // Leaving while a setup request runs or is unconfirmed asks first; otherwise leave immediately.
 const [leaving,setLeaving]=useState<OwnerRoute|null>(null);
 const leaveSetup=(to:OwnerRoute)=>{if(isSetupBusy())setLeaving(to);else navigate(to);};
 // The network the owner has picked on the add-a-network choice; it always wins over resuming another.
 const pickedChain=useRef('');
 const [chainPending,setChainPending]=useState(''),[chainBusy,setChainBusy]=useState(false),[setupMode,setSetupMode]=useState<'live'|'connect'>('live'),[connectAddress,setConnectAddress]=useState('');
 pickedChain.current=chainPending;
 const adding=route.journey?.kind==='add-chain';
 // A placeholder config's chain or a legacy ?chain= link is a hint, not a recorded choice: a fresh Orbit always sees the picker.
 const freshInitial=!adding&&route.journey?.kind!=='initial'&&status?.initial_setup===true&&!status.initial_chain&&status.initial_chain_can_change===true;
 const hintedChain=route.journey?.kind==='setup'?route.journey.destination?.chain??onboardingChain:onboardingChain;
 const setupChain=route.journey?.destination?.chain??route.scope?.chain??status?.initial_chain??onboardingChain;
 const setupScope=route.scope?.safe;
 const setupNetwork=networks.find(n=>n.chain===setupChain);
 const setupTransports=useMemo(()=>createSetupTransports(TOKEN),[]);
 const choosing=adding?!route.journey?.destination:route.section==='network'||freshInitial;
 // Add a network, reopened mid-setup, resumes the network in progress,
 // unless setting the current one aside just failed.
 const [setAsideFailed,setSetAsideFailed]=useState(false);
 useEffect(()=>{
  if(!adding||route.journey?.kind!=='add-chain'||route.journey.destination)return;
  if(setAsideFailed)return;
  let alive=true;
  consoleCall<OnboardingStatus&{add_chain_in_progress?:{chain:string;chain_id:number}[]}>('get_onboarding_status',{safe:route.journey.source.safe},{fresh:true})
   .then(async value=>{
    if(!alive)return;
    // A network still listed but whose own setup is done is not resumed.
    const done=new Set<string>();
    for(const open of value.add_chain_in_progress??[]){
     const own=await consoleCall<OnboardingStatus>('get_onboarding_status',{chain:open.chain},{fresh:true}).catch(()=>null);
     if(own?.batch_prerequisites?.first_setup_complete===true)done.add(open.chain);
    }
    if(!alive)return;
    const resumed=resumeAddChain(route, value, networks, { picked: pickedChain.current, done });if(resumed)navigate(resumed,true);})
   .catch(()=>{});
  return()=>{alive=false;};
 },[adding,route.journey?.kind,route.journey?.kind==='add-chain'?route.journey.source.safe:null,!!route.journey?.destination]); // eslint-disable-line react-hooks/exhaustive-deps
 useEffect(()=>{
  if(!choosing||adding||chainPending)return;
  const enabled=initialNetworkChoices(networks,false).filter(n=>networkChoiceEnabled(n,false));
  const hinted=enabled.find(n=>n.chain===hintedChain);
  setChainPending((hinted??enabled[0])?.chain??'');
 },[choosing,adding,chainPending,networks,hintedChain]);
 useEffect(()=>{
  if(nav.current.kind==='recovery')return;
  let alive=true;setReadError(null);
  (async()=>{
   const safes=await consoleCall<ManagedSafe[]>('list_safes',{});
   if(!alive)return;
   if(!Array.isArray(safes))throw new Error('Configured wallets could not be read.');
   const base:Reads={key,revision:nav.readRevision,safes,context:null};
   const scopeResolution=resolveScopeOnly(route,safes,networks);
   if(scopeResolution.kind==='recovery'){setReads(base);return;}
   const [catalog,batch,context,proposalRecord,checkoutResult]=await Promise.all([
    readNavigationCatalog(route),
    route.review?.kind==='batch'?getReviewedBatchStatus(reviewedBatchIdentity(route)!):undefined,
    addChainContextArgs(route)?consoleCall<AddChainContext>('get_add_chain_context',addChainContextArgs(route)):undefined,
    route.review?.kind==='proposal'?getProposal(route.review.id):undefined,
    route.review?.kind==='checkout'&&route.scope?consoleCall<{review:CheckoutReview}>('get_checkout_review',{...checkoutArgs(checkoutScope(route.scope,safes.find(s=>s.name===route.scope!.safe)!.module)),id:route.review.id}):undefined,
   ]);
   if(!alive)return;
   if(context&&!exactAddChainContext(route,context))throw new Error('The saved add-chain context differs from this route. Refresh the source and destination selections.');
   setReads({...base,checkout:checkoutResult?.review,proposal:proposalRecord?.proposal,catalog,batchMatched:batch?exactReviewedStatus(route,batch):undefined,context:context??null});
  })().catch(()=>{if(alive)setReadError('This route could not be verified. Refresh its wallet, package or review context before continuing.');});
  return()=>{alive=false;};
  // View/filter changes keep already-scoped reads; history/retry deliberately rechecks them.
 },[key,nav.readRevision,networks,nav.current.kind]);
 useEffect(()=>{
  if(route.page!=='setup')return;
  let alive=true;setStatus(null);setSetupError(null);
  consoleCall<OnboardingStatus>('get_onboarding_status',setupScope?{safe:setupScope}:setupChain?statusArgs(setupChain??'',undefined,adding&&route.journey?.kind==='add-chain'?route.journey.source.safe:undefined):{},{fresh:true}).then(value=>{if(!alive)return;const resume=resumeSetupRoute(route,value,networks);if(resume){navigate(resume,true);return;}setStatus(value);if(value.setup_resume_error)setSetupError({kind:'resume',sentence:value.setup_resume_error});}).catch(e=>{if(!alive)return;
   // No source named and more than one wallet could be it: the owner picks, instead of an error.
   const code=refusalData(e)?.code??'';
   if(['safe_required','source_safe_required'].includes(code)&&(code==='source_safe_required'||!scopes.some(x=>x.chain===setupChain))&&!setupScope&&!adding){setSetupError(SOURCE_QUESTION);return;}
   setSetupError(rejectedLink(e)?LINK_TROUBLE:READ_TROUBLE);});
  return()=>{alive=false;};
 },[key,route.page,setupScope,setupChain,setupRefresh,nav.readRevision]);
 // With the workspace read failed, setup is offered only while the setup itself is unfinished (the wallet's module can
 // still be waiting in the owner batch, which is what makes that read fail). A finished wallet gets no Go to setup: setup
 // can't help it, and Orbit refuses setup steps that don't name the wallet the page can't read.
 const [setupOpen,setSetupOpen]=useState(false);
 useEffect(()=>{
  setSetupOpen(false);
  if(!readError||route.page==='setup')return;
  let alive=true;
  consoleCall<OnboardingStatus>('get_onboarding_status',{},{fresh:true}).then(v=>{if(alive)setSetupOpen(!setupLocallyActive(v.batch_prerequisites));},()=>{});
  return()=>{alive=false;};
 },[!!readError,route.page]); // eslint-disable-line react-hooks/exhaustive-deps
 // A failed workspace read is read again by itself, so the screen recovers without a click.
 useEffect(()=>{if(!readError)return;const t=setInterval(()=>nav.retry(),WORKSPACE_RETRY_MS);return()=>clearInterval(t);},[readError]); // eslint-disable-line react-hooks/exhaustive-deps
 const currentReads=reads?.key===key&&reads.revision===nav.readRevision?reads:null;
 // A setup opened without a Safe (a reload, a bare ?tab=setup) resolves to the
 // configured Safe the status names, so the rail is read for that Safe and
 // never refused as chain-only; nothing is recorded by this navigation.
 useEffect(()=>{
  if(route.page!=='setup'||route.scope||route.journey||adding||choosing)return;
  // The one deployed Safe Orbit names is adopted too, so the rail is read for it instead of looping.
  const machine=['setup_target','single_deployed'].includes(status?.batch_prerequisites?.machine_source??'')?status!.batch_prerequisites!.machine:undefined;if(!machine)return;
  const safe=currentReads?.safes.find(s=>s.name===machine);const scope=safe?scopeForSafe(safe,networks):null;
  if(scope)navigate({page:'setup',scope},true);
 },[route.page,route.scope,route.journey,adding,choosing,status?.batch_prerequisites?.machine,currentReads,networks]);
 const resolution=currentReads?resolveOwnerNavigation(route,{networks,safes:currentReads.safes,catalog:currentReads.catalog,setupMachine:status?.batch_prerequisites?.machine_source==='setup_target'?status.batch_prerequisites.machine:undefined,resolveReview:(reference,scope)=>{
  if(reference.kind==='checkout'){const module=currentReads.safes.find(s=>s.name===scope.safe)?.module;return module&&checkoutReviewMatches(currentReads.checkout??null,checkoutScope(scope,module),reference.id)?'matched':'mismatch';}
  if(reference.kind==='batch')return currentReads.batchMatched?'matched':'mismatch';
  if(reference.kind==='proposal'){
   const p=currentReads.proposal;
   return p?.id===reference.id&&proposalBelongsToScope(p,scope)?'matched':'mismatch';
  }
  return 'unavailable';
 }}):null;
 // The resolver picked the one real Safe for initial setup; the
 // address bar follows, exactly as the picker's choice did.
 const autoPicked=resolution?.kind==='resolved'&&route.journey?.kind==='initial'&&!route.journey.destination?.scope&&resolution.route.journey?.destination?.scope?resolution.route:null;
 useEffect(()=>{if(autoPicked)navigate(autoPicked,true);},[autoPicked?JSON.stringify(autoPicked):null]);
 const safes=currentReads?.safes??[];
 const scopes=safes.map(s=>scopeForSafe(s,networks)).filter((s):s is SafeScope=>s!==null);
 const issues:NavigationIssue[]=nav.current.kind==='recovery'?nav.current.issues:resolution?.kind==='recovery'?resolution.issues:[];
 // One wallet fits the network being added, so setup continues with it instead of asking.
 const soleNext=soleDestination(route,issues,scopes);
 useEffect(()=>{if(soleNext)navigate(soleNext,true);},[soleNext?JSON.stringify(soleNext):null]); // eslint-disable-line react-hooks/exhaustive-deps
 const addChain=(source:SafeScope,returnTo:'manage_networks'|'onboarding_completion')=>{
  setChainPending('');setSetupMode('live');navigate({page:'setup',section:'network',journey:{kind:'add-chain',source,returnTo},returnTo:returnTo==='manage_networks'?settingsRoute('owners-networks',source):{page:'setup',section:'complete',scope:source}});
 };
 const setup=(scope?:SafeScope)=>{setSetupMode('live');navigate({page:'setup',...(scope?{scope}:{})});};
 const approvals=()=>navigate({page:'approvals',...(route.scope?{scope:route.scope}:{})});
 const chooseChain=async()=>{
  const matches=networks.filter(n=>n.chain===chainPending);
  if(matches.length!==1)return;
  const destination={chain:matches[0].chain,chainId:matches[0].chain_id};
  if(adding&&route.journey?.kind==='add-chain'){
   // Destination context is read by the effect; navigation does not record setup input.
   navigate({...route,section:'progress',journey:{...route.journey,destination}});return;
  }
  setChainBusy(true);setSetupError(null);
  try{await consoleCall('record_onboarding_surface',{surface:'wizard',chain:chainPending});setSetupMode('live');navigate({page:'setup',section:'progress',journey:{kind:'initial',destination}});}
  // Orbit refuses every setup write until an access code is accepted; read the status again, which
  // asks for the code, instead of showing an error.
  // The same for the Terms (early access off): read again, which shows the Terms, never an error.
  catch(e){const code=refusalData(e)?.code;if(code==='access_code_needed'||code==='terms_acceptance_needed'){autoChosen.current=false;setSetupRefresh(v=>v+1);return;}setSetupError(rejectedLink(e)?LINK_TROUBLE:SAVE_TROUBLE);}
  finally{setChainBusy(false);}
 };
 // One possible first-setup network is chosen without asking, once. A superseded
 // earlier choice keeps the question, which explains it.
 const autoChosen=useRef(false);
 // While the one possible network is being chosen for the owner, no picker flashes on the way.
 const autoChoiceDue=()=>{const only=onlyInitialChoice(networks);return choosing&&!adding&&!!only&&!!status&&status.access_code?.needed!==true&&status.terms?.needed!==true&&status.initial_setup===true&&status.initial_chain_can_change!==false&&!status.initial_chain_superseded&&(!autoChosen.current||chainBusy)&&!setupError;};
 useEffect(()=>{
  const only=onlyInitialChoice(networks);
  // Only once Orbit's status says a first-setup choice can still be made (never before it is read),
  // and not while the Terms are still to accept (early access off): Orbit saves nothing before them, and once
  // they are accepted the one network is still chosen for the owner, with no one-option screen.
  if(!choosing||adding||autoChosen.current||chainBusy||!only||chainPending!==only||!status||status.access_code?.needed===true||status.terms?.needed===true||status.initial_setup!==true||status.initial_chain_can_change===false||status.initial_chain_superseded)return;
  autoChosen.current=true;void chooseChain();
 },[choosing,adding,chainPending,chainBusy,networks,status]); // eslint-disable-line react-hooks/exhaustive-deps
 const busyStates=useRef(new Map<string,boolean>()),busyCallbacks=useRef(new Map<string,(busy:boolean)=>void>()),busyHandler=useRef(onBusy);busyHandler.current=onBusy;
 const trackBusy=(id:string)=>{if(!busyCallbacks.current.has(id))busyCallbacks.current.set(id,value=>{busyStates.current.set(id,value);busyHandler.current([...busyStates.current.values()].some(Boolean));});return busyCallbacks.current.get(id)!;};
 const currentModule=scopes.find(s=>s.safe===route.scope?.safe)?safes.find(s=>s.name===route.scope?.safe)?.module:undefined;
 const currentCheckout=route.scope&&currentModule?checkoutScope(route.scope,currentModule):null;
 const openCheckout=()=>{if(route.scope)navigate(settingsRoute('pending-changes',route.scope,{returnTo:{page:route.page,...(route.section?{section:route.section}:{}),...(route.group?{group:route.group,item:route.item}:{}),scope:route.scope}}));};
 const controlCheckout=useControlCheckout(currentCheckout,openCheckout);
 const checkoutView=(scope:SafeScope,reference?:string)=>{const module=safes.find(s=>s.name===scope.safe)?.module;return module?<CheckoutHost key={`${scope.safe}:${scope.chainId}:${scope.address}:${module}:${reference??'latest'}`} scope={checkoutScope(scope,module)} ownerScope={scope} reference={reference} navigate={navigate} returnTo={route.returnTo}/>:<p>Checkout scope is unavailable.</p>;};
 const effectiveAdapters:OwnerShellAdapters={...adapters,onApprovalRequired:async request=>{const module=safes.find(s=>s.name===request.scope.safe)?.module;if(!module||module.toLowerCase()!==request.payment.payer.module_address.toLowerCase())throw new Error('Subscription payer module changed.');await stageCheckoutIntent(checkoutScope(request.scope,module),{kind:'subscription',tier:request.tier,payment:request.payment},()=>generation===nav.generation.current);if(generation===nav.generation.current)navigate({page:'changes'});},checkout:scope=>checkoutView(scope),stageChange:async(scope,intent)=>{const module=safes.find(s=>s.name===scope.safe)?.module;if(!module)throw new Error("This wallet’s module is unavailable.");try{await stageCheckoutIntent(checkoutScope(scope,module),intent,()=>generation===nav.generation.current);}catch(e){if(!holdRemoval(scope,intent,e))throw e;}},onchain:scope=><OnchainControlsPanel scope={scope} checkout={controlCheckout}/>,review:props=>props.reference.kind==='checkout'?checkoutView(props.scope,props.reference.id):props.reference.kind==='proposal'&&currentReads?.proposal?
  <ProposalRecordView key={`${currentReads.proposal.id}:${nav.readRevision}`} proposal={currentReads.proposal} wcConfigured={wcConfigured} onBusy={trackBusy(currentReads.proposal.id)} onRefresh={nav.retry}/>:adapters.review?.(props)};
 const proposals=pending?.proposals??[];
 // Header badge: mandate proposals waiting for owners plus a pending-changes review the shell has read for this scope.
 const pendingCount=proposals.length+(currentReads?.checkout?1:0);
 // Each row is an ACTION: the button is what reads as the action, and the row
 // stays expandable.
 const changedSettingCount=(p:Proposal):number|null=>{
  const before=p.change_review?.before,after=p.change_review?.after;
  if(!before||!after||typeof before!=='object'||typeof after!=='object')return null;
  const keys=new Set([...Object.keys(before as object),...Object.keys(after as object)]);
  let changed=0;
  for(const k of keys){
   try{if(JSON.stringify((before as Record<string,unknown>)[k])!==JSON.stringify((after as Record<string,unknown>)[k]))changed++;}catch{return null;}
  }
  return changed;
 };
 const proposalRow=(p:typeof proposals[number])=>{
  // How many settings this proposal changes, when the record carries enough to
  // say. It is omitted rather than guessed.
  const settings=changedSettingCount(p);
  const state=p.status==='signed'||p.status==='executing'?'signed · waiting for execution':'waiting for you';
  return <div className="pending-preview-item" key={p.id} data-proposal={p.id}>
   <div><strong>{proposalTitle(p)}{typeof settings==='number'?` · ${settings} setting${settings===1?'':'s'}`:''}{` · ${state}`}</strong>
    <details><summary>Details</summary><ProposalRecordView proposal={p} wcConfigured={wcConfigured} onBusy={trackBusy(p.id)} onRefresh={nav.retry}/></details></div>
   <div className="pending-item-actions"><button className="primary" onClick={()=>navigate(mandateReviewRoute(route.scope??scopes[0],p.id,'risk'))}>Review and sign</button></div>
  </div>;
 };
 const pendingApprovals=<section><h2>Pending mandate proposals</h2>{pollErr?<p className="wz-small" role="status">Pending proposals could not be refreshed. Wait for a current answer before signing.</p>:!pending?<p role="status">Reading pending proposals…</p>:<>{proposals.length===0&&<><p className="muted">Nothing to sign.</p><p className="small muted">Mandate proposals appear here when your agent’s limits change.</p></>}{proposals.map(p=>proposalRow(p))}</>}{!!pending?.confirmations.length&&<p>{pending.confirmations.length} action reviews await a decision in your chat with the agent.</p>}</section>;
 // Setup never waits on the workspace reads: before the owner batch runs, the wallet's module
 // isn't deployed yet and those reads can fail, while setup is the one place the owner can reach the approval.
 // Only adding a chain needs them (its saved source and destination context).
 const setupDone=setupLocallyActive(status?.batch_prerequisites);
 // A finished setup whose workspace read failed: the setup page says what failed (the workspace), not "Could not check".
 const setupStandsAlone=route.page==='setup'&&route.journey?.kind!=='add-chain'&&!route.review&&!(readError&&setupDone);
 // The one fitting wallet is being picked; no question flashes up meanwhile.
 if(soleNext)return <OwnerShell route={route} navigate={nav.navigate} agentHidden><div className="op-shell"><section className="wz-stop wz-working" data-stop="reading"><h2 className="wz-h" role="status">Checking your setup…</h2></section></div></OwnerShell>;
 if(issues.length||((readError||!currentReads)&&!setupStandsAlone)){
  // This screen can't vouch for the agent's state, so its header shows no badge that could disagree.
  return <OwnerShell route={route} navigate={nav.navigate} agentHidden><div className="op-shell"><section aria-live="polite" data-context-recovery={issues.length?'issues':readError?'error':'reading'}><h2 className="wz-h">{issues.length?(issues.some(i=>i.code==='destination_selection_required')?(adding?'Which wallet are you adding this network to?':'Which wallet did you mean?'):adding?'This link is out of date.':'Which wallet did you mean?'):readError?'Your workspace could not be read.':'Reading your workspace…'}</h2>
   {!!issues.length&&<p className="wz-lede" role="status">{issues.some(i=>i.code==='destination_selection_required')?(adding?'Pick the wallet this link belongs to. Nothing has been selected for you.':'This link doesn’t say which wallet it is for. Pick one to continue.'):adding?'Open Add a network again from Settings to continue; your saved settings are unchanged.':'This link doesn’t match anything saved on Orbit. Open Manage to pick a wallet.'}</p>}
   {readError&&<p className="wz-lede" role="alert">Check again in a moment; nothing was changed.</p>}
   {issues.some(i=>i.code==='destination_selection_required')&&route.journey&&<div className="actions">{scopes.filter(s=>s.chain===route.journey?.destination?.chain&&!s.notConfirmed).map(scope=><div className="wz-wallet-choice" key={scope.safe}><button className="wz-primary" onClick={()=>navigate({...route,scope,journey:{...route.journey!,destination:{chain:scope.chain,chainId:scope.chainId,scope}}})}>{`Your ${chainName(scope.chain).replace(/ mainnet$/,'')} wallet`}</button><Address value={scope.address} chain={scope.chain}/></div>)}</div>}
   {!!issues.length&&!issues.some(i=>i.code==='destination_selection_required')&&<button className="wz-primary" onClick={()=>nav.navigate({page:'settings'})}>Open Settings</button>}
   {readError&&<button className="wz-primary" onClick={nav.retry}>Check again</button>}
   {readError&&setupOpen&&route.page!=='setup'&&<button className="wz-ghost" onClick={()=>navigate({page:'setup'})}>Go to setup</button>}
   {readError&&route.page==='setup'&&<button className="wz-ghost" onClick={()=>navigate({page:'home'})}>Back to Overview</button>}

  </section></div></OwnerShell>;
 }
 // Home shows the live setup engine inline for steps 1 and 3,
 // the same adapter the setup page renders, scoped to the Safe being set up.
 const homeSetupScreen=(scope:SafeScope|null,chain:string)=>{
  const network=networks.find(n=>n.chain===chain);
  if(!network)return null;
  const setupRoute:OwnerRoute=scope?{page:'setup',scope}:{page:'setup'};
  return <ProductionSetupAdapter key={`home:${chain}:${scope?.safe??'new'}`} reviewReceipts={setupReviewReceipts.current} route={setupRoute} context={null} network={network} token={TOKEN} presets={presets} navigate={navigate} onAddChain={addChain} {...setupTransports} configuredOnNetwork={scopes.some(x=>x.chain===chain)} onExisting={()=>navigate(setupRoute)} embedded/>;
 };
 if((OWNER_SECTIONS as readonly string[]).includes(route.page)||route.page==='changes')return <Console pending={pending} onboardingChain={onboardingChain} setupScreen={homeSetupScreen} pendingCount={pendingCount} setupRetired={!!route.scope&&!!networks.find(n=>n.chain===route.scope!.chain)?.setup_retired} route={route} navigate={navigate} safes={safes} scopes={scopes} onAddChain={addChain} onSetup={setup} onApprovals={approvals} pendingApprovals={pendingApprovals} packageName={currentReads?.catalog?.find(p=>p.package_id===route.packageId)?.name} adapters={effectiveAdapters}/>;
 if(route.page==='approvals')return <OwnerShell route={route} navigate={navigate} waiting={pendingCount} safes={shellSafes(safes,scopes)}><div className="op-shell"><ApprovalsPage onReturn={route.returnTo?()=>navigate(route.returnTo!):undefined} onOpenChanges={()=>navigate({page:'changes'})} review={route.review&&route.scope?(effectiveAdapters.review?.({scope:route.scope,reference:route.review,route,navigate})??(route.review.kind==='proposal'?<SignCeremony key={route.review.id} proposal={proposals.find(p=>p.id===(route.review as {id:string}).id)!} wcConfigured={wcConfigured} onBusy={trackBusy(route.review.id)}/>:<section role="status"><h2>Saved review</h2><p>The exact reference is preserved. Its approval adapter is unavailable in this build; no new transaction was generated.</p></section>)):undefined}
  noSafe={!route.scope&&'Select a wallet in Manage before preparing its configuration batch.'} batch={route.scope&&!scopes.some(s=>s.notConfirmed&&s.safe===route.scope!.safe)&&<BatchPanel key={route.scope.safe} safe={route.scope.safe}/>} targets={route.scope&&<details className="advanced"><summary>Transfer permissions</summary><TargetsPanel safe={route.scope.safe}/></details>}
  mandate={<details className="advanced"><summary>Propose or revise a mandate</summary><MandatePanel/></details>} pending={pendingApprovals} globalMandate={<GlobalMandatePanel onBusy={trackBusy('global-mandate')}/>}/></div></OwnerShell>;
 // The access code comes before any network is chosen (Orbit saves nothing before it).
 // The Terms ride on the same first screen (link + "Accept Terms and continue").
 // An install whose code was recorded before the Terms existed gets the one-time Terms-only screen; with no
 // access-code step at all (early access off) the Terms ride on the first setup screen instead.
 const termsOnly=status?.terms?.needed===true&&status?.access_code?.needed!==true;
 const termsOnFirst=!adding&&termsOnly&&!status?.access_code?.masked;
 const codeNeeded=!adding&&(status?.access_code?.needed===true||(termsOnly&&!!status?.access_code?.masked));
 const workspaceUnlocked=status?.initial_corridor===false||setupLocallyActive(status?.batch_prerequisites);
 // No setup and no funding step for a wallet Orbit can't confirm; the shell's note says why.
 const setupTarget=route.scope??route.journey?.destination?.scope;
 // The wallets a new network can copy its setup from; one Orbit can't confirm is never offered.
 const sources=scopes.filter(s=>s.chain!==setupChain&&!s.notConfirmed);
 if(!adding&&setupTarget&&scopes.some(s=>s.notConfirmed&&s.safe===setupTarget.safe))return <OwnerShell route={{...route,scope:setupTarget}} navigate={navigate} waiting={pendingCount} safes={shellSafes(safes,scopes)}>{null}</OwnerShell>;
 return <div className="wrap quiet-setup setup-v2"><header className="quiet-top"><strong className="orbit-wordmark">ORBIT</strong><span>{adding?'Add a network':choosing?'Setup':setupChain?chainName(setupChain):'Setup'}</span>{/* Adding a network keeps one quiet way back to Settings; first setup has none. */}{/* A quiet way back to Overview once a wallet exists. */}{!adding&&setupDone&&(scopes.length>0||!!readError)&&<button className="wz-text-link quiet-top-back" onClick={()=>leaveSetup({page:'home',...(route.scope?{scope:route.scope}:{})})}>Back to Overview</button>}{adding&&<button className="wz-text-link quiet-top-back" onClick={()=>leaveSetup(route.returnTo??{page:'settings',...(route.journey?.kind==='add-chain'?{scope:route.journey.source}:route.scope?{scope:route.scope}:{})})}>Back to Settings</button>}</header>
  {adding&&route.journey?.kind==='add-chain'&&route.journey.destination&&!route.journey.destination.scope&&<p className="wz-small setup-other-network"><button className="wz-text-link" onClick={()=>{if(route.journey?.kind!=='add-chain'||!route.journey.destination)return;void consoleCall('set_aside_add_chain',{source_safe:route.journey.source.safe,expected_source_safe:route.journey.source.address,expected_source_chain_id:route.journey.source.chainId,chain:route.journey.destination.chain}).then(()=>setSetAsideFailed(false),()=>setSetAsideFailed(true)).finally(()=>navigate(chooseAnotherNetwork(route)));}}>Add a different network</button></p>}
  {route.returnTo&&!adding&&<button className="wz-ghost" onClick={()=>leaveSetup(route.returnTo!)}>Return to setup</button>}
  {leaving&&<section className="wz-stop" data-stop="leave-setup" role="alertdialog" aria-label="Leave setup"><p className="wz-lede">Setup keeps running in the background; you can come back from Settings <Glyph c="→"/> Wallets <Glyph c="→"/> Add a network.</p><div className="wz-actions"><button className="wz-primary" onClick={()=>{const to=leaving;setLeaving(null);navigate(to);}}>Leave</button><button className="wz-ghost" onClick={()=>setLeaving(null)}>Stay</button></div></section>}
  {setupError?.kind==='source'&&!(currentReads&&!sources.length)?<section className="wz-stop" data-stop="choose-source"><h2 className="wz-h">{setupError.sentence}</h2>
   {/* The wallets on other networks; the one picked becomes this network's source, as Add a network does. */}
   <div className="wz-actions">{sources.map(scope=><div className="wz-wallet-choice" key={scope.safe}><button className="wz-ghost" onClick={()=>{const network=networks.find(n=>n.chain===setupChain);if(!network)return;setSetupError(null);navigate({page:'setup',section:'progress',journey:{kind:'add-chain',source:scope,destination:{chain:network.chain,chainId:network.chain_id},returnTo:'manage_networks'},returnTo:settingsRoute('owners-networks',scope)});}}>{`Your ${chainName(scope.chain).replace(/ mainnet$/,'')} wallet`}</button><Address value={scope.address} chain={scope.chain}/></div>)}</div>
  </section>
   :setupError?.kind==='link'?<p className="wz-lede" role="alert">{setupError.sentence}</p>
   :setupError&&<Trouble sentence={setupError.kind==='source'?READ_TROUBLE.sentence:setupError.sentence} primary={{label:'Check again',onClick:()=>setSetupRefresh(v=>v+1)}}/>}
  {/* A rejected link or an unread status shows only its sentence: nothing below it can work. */}
  {setupError?.kind==='link'||setupError?.kind==='source'||(setupError?.kind==='read'&&!status)?null:<>
  {choosing&&adding&&setAsideFailed&&<p className="wz-small" role="status">Orbit couldn’t stop resuming that network, so it may be offered again. Choose the network to add.</p>}
  {termsOnFirst&&status?.terms&&<TermsOnFirstScreen token={TOKEN} terms={status.terms} onAccepted={()=>setSetupRefresh(v=>v+1)}>{null}</TermsOnFirstScreen>}
  {termsOnFirst?null:codeNeeded?<AccessCodeStep token={TOKEN} terms={status?.terms} codeNeeded={status?.access_code?.needed===true} refused={countryRefusal(status?.access_code)} onAccepted={()=>setSetupRefresh(v=>v+1)}/>
   // Nothing to choose shows before Orbit's status answers (the access code may come first).
   :choosing&&!adding&&(!status||autoChoiceDue())?<p className="wz-small wz-muted" role="status">Checking saved setup progress…</p>
   :choosing?<InitialNetworkChoice networks={adding?addableNetworks(networks,(route.journey as Extract<OwnerRoute['journey'],{kind:'add-chain'}>).source.chainId,scopes):networks} adding={adding} supersededChain={adding?null:status?.initial_chain_superseded??null} selected={chainPending} busy={chainBusy} onSelect={setChainPending} onContinue={()=>void chooseChain()}
    action={adding&&route.journey?.kind==='add-chain'&&networks.some(n=>n.chain===chainPending&&n.chain_id!==(route.journey as Extract<OwnerRoute['journey'],{kind:'add-chain'}>).source.chainId&&networkChoiceEnabled(n,true))?<AddNetworkPlan key={chainPending} chain={chainPending} sourceAddress={route.journey.source.address} onContinue={()=>void chooseChain()}/>:undefined}/>
   :setupMode==='connect'?<><SetupPanel key={`${connectAddress}:${setupChain}`} initialSafe={connectAddress} initialChain={setupChain??''} networks={networks} onConfigured={()=>{nav.retry();setSetupRefresh(v=>v+1);navigate({page:'settings'});}}/><button onClick={()=>setSetupMode('live')}>Back to setup progress</button></>
   :adapters.setup?adapters.setup({route,context:currentReads?.context??null,navigate,onAddChain:addChain})
   :!status?<p role="status">Checking saved setup progress…</p>
   :!adding&&!route.scope&&status.onboarding_surface!=='wizard'&&!workspaceUnlocked?<BrowserAccessChoice surface={status.onboarding_surface} onChoose={async surface=>{await consoleCall('record_onboarding_surface',{surface});setSetupRefresh(v=>v+1);}}/>
   :setupNetwork?<>
    {/* Only when there is another network to choose (today only Base). */}{!adding&&status.initial_chain_can_change&&initialNetworkChoices(networks,false).filter(n=>networkChoiceEnabled(n,false)).length>1&&<p className="wz-small wz-change-network"><button className="wz-text-link" onClick={()=>navigate({page:'setup',section:'network'})}>Change network</button></p>}
    <ProductionSetupAdapter key={`${setupNetwork.chain}:${route.scope?.safe??'new'}:${adding&&route.journey?.kind==='add-chain'?route.journey.source.safe:'initial'}`} reviewReceipts={setupReviewReceipts.current} route={route} context={currentReads?.context??null} network={setupNetwork} token={TOKEN} presets={presets} navigate={navigate} onAddChain={addChain} {...setupTransports} configuredOnNetwork={scopes.some(s=>s.chain===setupNetwork.chain)} onExisting={()=>{setConnectAddress(route.scope?getAddress(route.scope.address):'');setSetupMode('connect');}}/>
   </>:<section><h2>Select a network to begin setup</h2><button onClick={()=>navigate({page:'setup',section:'network'})}>Choose network</button></section>}
  </>}

 </div>;
}
