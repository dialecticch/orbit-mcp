import {openSetupStep,protectionOpensSetup} from './setupDone';
import {ProtectionTopUpLimit} from './ProtectionTopUpLimit';
import {Address} from '../wizard/Address';
import type {Pending} from '../api';
import {LossCheckHold} from './LossCheckHold';
import {TermsBanner} from './TermsAccept';
import {useEffect,useRef,useState,type ReactNode} from 'react';
import {moduleGateFrom, type ModuleGate} from './moduleGate';
import {consoleCall,type NetworkCapability,type OnboardingStatus} from '../api';
import {completedSetupFor} from './setupDone';
import {scopeForSafe} from './ownerShellModel';
import {initialOwnerSection,defaultSettingsItem,type SettingsGroup,type SettingsItem} from './ownerNavigation';
import {OwnerShell,WalletAddress,shellSafes} from './OwnerShell';
import {HomePage,bellNote,overviewPageNeeds,pageProtection,useOverviewReads} from './HomePage';
import {bellNeeds} from './NeedsYouCard';
import {RulesPage,agentProposal} from './RulesPage';
import {SettingsPage} from './SettingsPage';
import {stageCheckoutIntent,checkoutScope} from './checkoutHost';
import {moveToLayers} from './planMove';
import {BillingPage,ChangePlanPage,type BillingNav} from './BillingPage';
import {wiredRenewal} from './RenewalStep';
import {PackagesPage} from './PackagesPage';
import {ActivityPage} from './ActivityPage';
import {planScope,usePlanStatus,useRereadOnReturn} from './homeReads';
import {planDueNeeds,planLine,setAside,wholeList} from './homeModel';
import {startPlanApproval} from './planApproval';
import {AREA_LABELS,AREA_LEDES,areaDefaultItem,areaOfRoute,groupsForArea,networksHavePerps,sidebarRoute,type SidebarItem} from './sidebarModel';
import type {NeedsYouAction} from './homeModel';
import {KitConfigurationPanel} from './KitConfigurationPanel';
import {ChainIcon,chainName} from './ChainIcon';
import {SettingsPanel,MandateSettings} from './SettingsPanel';
import {SafeSettingsPanel} from './SafeSettingsPanel';
import {SafeServiceKeyPanel} from './SafeServiceKeyPanel';
import {RecoveryBackup} from '../wizard/RecoveryBackup';
import {PortfolioPage} from './PortfolioPage';
import {Erc20PermissionsPanel} from './Erc20PermissionsPanel';
import {PerpPermissionsPanel} from './PerpPermissionsPanel';
import {PermissionsPanel} from './PermissionsPanel';
import {ModuleSettingsPanel} from './ModuleSettingsPanel';
import {PackagesPanel} from './PackagesPanel';
import type {PendingInstall} from './packageAccess';
import type {OwnerRoute,SafeScope} from './ownerNavigation';
import {sameScope} from './ownerNavigation';
import type {Navigate} from './ownerNavigationHost';
import type {OwnerShellAdapters} from './ownerShellAdapters';
import {mandateReviewRoute,settingsRoute} from './bindingNavigation';
import './portfolio.css';
import {UpdateInFlight,updateInFlightFor} from './updateInFlight';
import {PendingRootUpdateCard,waitingRootUpdate} from './PendingRootUpdate';
import {OrbitVersionPanel} from './OrbitVersionPanel';
import {ChangesChip,ChangesPage,CHANGES_ROUTE,usePendingTotal} from './ChangesPage';
/** Change plan with this plan picked (a paid one), for the wallet in view: where every plan purchase starts. */
export function planRoute(tier:string,scope?:SafeScope):OwnerRoute {
 return {page:'billing',section:'plans',...(tier==='basic'||tier==='pro'?{planPick:tier}:{}),...(scope?{scope}:{})};
}
export interface ManagedSafe {display_name?:string|null;name:string;chain:string;safe:string;module:string;default_context:boolean;/** Connected, and Orbit can't confirm it is the user's. */ownership_not_confirmed?:boolean;/** Connected, and Orbit read that it has no Orbit module. Missing: not known, or set up. */not_set_up?:boolean}
/** Alias; the rule lives in setupDone.ts. */
export const completedSetup=completedSetupFor;
function ControlledConsole({route,navigate,safes,scopes,safesError=null,onboardingChain=null,setupScreen,onAddChain,onSetup,onApprovals,pendingApprovals,pendingCount=0,pending=null,packageName,adapters={},setupRetired=false}:{
 route:OwnerRoute;navigate:Navigate;safes:ManagedSafe[];scopes:SafeScope[];
 /** The network setup runs on when no Safe exists yet (Home's setup steps). */
 onboardingChain?:string|null;
 /** The live setup engine for a Safe and network, shown inside Home. */
 setupScreen?:(scope:SafeScope|null,chain:string)=>ReactNode;
 /** Why the Safe list is empty, when it is empty because a read failed. */
 safesError?:string|null;
 onAddChain:(source:SafeScope,returnTo:'manage_networks'|'onboarding_completion')=>void;
 onSetup:(scope?:SafeScope)=>void;onApprovals:()=>void;pendingApprovals:ReactNode;/** Pending mandate proposals plus pending-changes reviews awaiting owners; the header badge. */pendingCount?:number;/** The scope's network left the setup surfaces: no Setup button, one sentence. */setupRetired?:boolean;
 packageName?:string;adapters?:OwnerShellAdapters;/** The page's existing pending read; the hold line reuses it. */pending?:Pending|null;
}) {
 const section=route.page,group=route.group,item:SettingsItem|undefined=route.item??(group?defaultSettingsItem(group):undefined);
 const scope=route.scope,current=scope?safes.find(s=>s.name===scope.safe):undefined;
 const safe=scope?.safe??null,scopeKey=scope?`${scope.safe}:${scope.chain}:${scope.address}`:'unscoped';
 const sectionNav=useRef<HTMLElement>(null);
 useEffect(()=>{
  const nav=sectionNav.current;if(!nav)return;
  const reveal=()=>{
   const selected=nav.querySelector<HTMLElement>('button[aria-pressed="true"]');if(!selected)return;
   const container=nav.getBoundingClientRect(),button=selected.getBoundingClientRect();
   const delta=button.left<container.left?button.left-container.left:button.right>container.right?button.right-container.right:0;
   if(delta)nav.scrollLeft+=delta;
  };
  reveal();
  if(typeof ResizeObserver==='undefined')return;
  const observer=new ResizeObserver(reveal);observer.observe(nav);
  return()=>observer.disconnect();
 },[section,group,item,route.review]);
 // With exactly one configured Safe, Settings resolves to it; the picker stays for everyone with more than one.
 useEffect(()=>{
  if(section!=='settings'||scope||scopes.length!==1)return;
  navigate({page:'settings',...(group?{group,item}:{}),scope:scopes[0]},true);
 },[section,scope,scopes,group,item]); // eslint-disable-line react-hooks/exhaustive-deps
 const [setupStatus,setSetupStatus]=useState<OnboardingStatus|null>(null);
 useEffect(()=>{
  setSetupStatus(null);if(section!=='settings'||!scope)return;let alive=true;
  consoleCall<OnboardingStatus>('get_onboarding_status',{safe:scope.safe},{fresh:true}).then(value=>{if(alive)setSetupStatus(value);}).catch(()=>{});
  return()=>{alive=false;};
 },[section,scopeKey]);
 // Whether this Safe is set up for the agent: the panes below read permissions that only exist once the module is enabled.
 // `false` is structural and no refresh changes it; `null` is a read in flight; 'unreadable' is a read that failed;
 // `undefined` is loading and nothing else.
 const [moduleEnabled,setModuleEnabled]=useState<ModuleGate>(undefined);
 const [moduleRefresh,setModuleRefresh]=useState(0);
 useEffect(()=>{
  setModuleEnabled(undefined);if(section!=='settings'||!scope)return;let alive=true;
  consoleCall<{machines?:{name:string;module_enabled?:boolean|null}[]}>('health_check',{})
   .then(reply=>{if(alive)setModuleEnabled(moduleGateFrom(reply.machines?.find(m=>m.name===scope.safe)?.module_enabled));})
   .catch(()=>{if(alive)setModuleEnabled('unreadable');});
  return()=>{alive=false;};
 },[section,scopeKey,moduleRefresh]);
 // One card for all four panes. The claim is provisional and names both causes of a `false` answer (Orbit could not
 // find the module, or it was disabled on purpose), so both actions are kept.
 // A check that did not answer gets its own card, and nothing on the page presents itself as the policy while it shows.
 const couldNotCheck=(what:string)=><section data-console-panel="module-unreadable" data-pane={what}>
  <h3>We couldn’t check your wallet just now.</h3>
  <p role="status">{`We couldn’t verify ${what}. Nothing changed; check again.`}</p>
  <div className="actions">
   <button className="primary" onClick={()=>setModuleRefresh(n=>n+1)}>Check again</button>
  </div>
 </section>;
 const notSetUpYet=(what:string)=><section data-console-panel="not-set-up" data-pane={what}>
  <h3>We couldn’t find Orbit on this wallet.</h3>
  <p role="status">You need to turn on Orbit for this wallet to use these settings. Finish setup, or check again if you already approved it.</p>
  <div className="actions">
   <button className="primary" onClick={()=>onSetup(scope??undefined)}>Finish setup</button>
   <button onClick={()=>setModuleRefresh(n=>n+1)}>Check again</button>
  </div>
 </section>;
 /** The module gate for one pane: not set up, could not check, or the pane. */
 const gated=(what:string,pane:()=>ReactNode):ReactNode=>moduleEnabled===false?notSetUpYet(what):moduleEnabled==='unreadable'?couldNotCheck(what):pane();
 // `undefined` (loading) still renders the pane; it is transient rather than a claim.
 const open=(next:SettingsItem,extra:Partial<OwnerRoute>={})=>navigate(settingsRoute(next,scope,extra));
 const area=areaOfRoute({page:'settings',group,item});
 // No Perp markets item while no added network has perps (a Base-only setup).
 const areaGroups=groupsForArea(area,{perps:networksHavePerps(scopes)});
 const openGroup=(next:SettingsGroup)=>navigate({page:'settings',group:next,item:areaDefaultItem(area,next)??defaultSettingsItem(next),...(scope?{scope}:{})});
 const planRead=usePlanStatus(scopes),plan=planLine(planRead.value);
 // Saved "Pending changes" links land on the tray. A setup permissions
 // update waiting here keeps this page, which is where it is approved.
 const oldPending=section==='settings'&&item==='pending-changes'&&!route.review&&!!scope&&!!setupStatus&&!waitingRootUpdate(setupStatus,scope.safe);
 useEffect(()=>{if(oldPending)navigate(CHANGES_ROUTE,true);},[oldPending]); // eslint-disable-line react-hooks/exhaustive-deps
 const changesTotal=usePendingTotal(pendingCount,`${section}:${route.review?.kind??''}`);
 /** The header actions Settings has, for the chosen Safe. */
 const setupActions=scope&&waitingRootUpdate(setupStatus,scope.safe)?<button type="button" className="v-btn" onClick={()=>open('pending-changes')}>Review pending change</button>:scope&&openSetupStep(setupStatus,scope)==='backup'?<button type="button" className="v-btn" onClick={()=>open('recovery')}>Save your backup</button>
  :scope&&!completedSetup(setupStatus,scope)&&!setupRetired?<button type="button" className="v-btn" onClick={()=>onSetup(scope)}>{setupStatus?.safe===safe?'Resume setup':'Setup'}</button>:null;
 // Rules' "Review and sign" opens the tray, where the signature is one step with everything else.
 const reviewProposal=(_id:string)=>navigate(CHANGES_ROUTE);
 // Overview's reads live here so the shell's bell lists the same Needs-you items.
 const noSafes=!safesError&&safes.filter(s=>!/^0x0{40}$/i.test(s.safe)).length===0;
 const overview=useOverviewReads(scopes,noSafes);
 // Overview is read again whenever the owner comes back to it, so a change removed or applied on
 // another page never leaves a "change waiting" behind (a kept answer is used only while nothing was written).
 useRereadOnReturn(section,overview.summary.retry);
 // Coming back to Overview also reads the plan (a due plan renewed elsewhere leaves Needs you) and each
 // Safe's setup status, through the summary re-read (a backup confirmed in Settings leaves it). Not on first arrival: both were just read, and a
 // second billing read at once would only meet the curator's short cooldown.
 const sawHome=useRef(false);
 useEffect(()=>{if(section!=="home")return;if(!sawHome.current){sawHome.current=true;return;}planRead.retry();},[section]); // eslint-disable-line react-hooks/exhaustive-deps
 const openItem=(target:SidebarItem)=>navigate(sidebarRoute(target,scope));
 const onNeed=(action:NeedsYouAction)=>{
  // A signature waiting for the owner is a step of the Changes-to-approve tray.
  if(action.kind==='proposal')navigate(CHANGES_ROUTE);
  // A due plan opens Change plan with that plan picked: its checkout and approval, one press from here.
  else if(action.kind==='renew')navigate({page:'billing',section:'plans',planPick:action.tier,...(scope?{scope}:{})});
  else if(action.kind==='root-update')navigate(settingsRoute('pending-changes',action.scope));
  else if(action.kind==='open'){
   const at=action.scope??scopes.find(s=>s.safe===action.safe)??planScope(scopes);
   const item:Record<Exclude<typeof action.to,'activity'>,SettingsItem>={/* billing opens the Billing page above */billing:'catalog',wallets:'owners-networks',connections:'endpoints',protection:'watchdog',layout:'catalog',changes:'pending-changes',recovery:'recovery',hyperliquid:'perp-markets'};
   if(action.to==='changes'){navigate(CHANGES_ROUTE);return;}
   // A notice about an action that was not carried out: Activity says what happened, and clears it.
   if(action.to==='activity'){navigate({page:'activity',...(scope?{scope}:{})});return;}
   // A plan notice opens Billing (its Renew is there), never the old subscription screen.
   if(action.to==='billing'){navigate({page:'billing',...(scope?{scope}:{})});return;}
   // Protection that is off goes to its setup step (the top-up with its amounts), not to Settings.
   if(action.to==='protection'&&protectionOpensSetup(overview.statuses.value,scopes,at)){onSetup(at);return;}
   // The layout notice opens the Rules page's plan, where the move is one approval.
   if(action.to==='layout'){navigate({page:'rules',...(at?{scope:at}:{})});return;}
   navigate(settingsRoute(item[action.to],at));
  }
  else onSetup(action.scope);
 };
 const here=():OwnerRoute['returnTo']=>({page:route.page,...(route.group?{group:route.group,item}:{}),...(scope?{scope}:{})});
 const findFeaturePackage=(query:string)=>{if(scope)open('catalog',{packageQuery:query,returnTo:here()});};
 // A package that needs a paid plan, and the Rules plan move, open Change plan with that plan
 // picked: its checkout, then the plan's approval in Changes to approve. Never the old subscription screen.
 const choosePlan=(tier:string)=>navigate(planRoute(tier,scope));
 const onSubscribe=(intent:PendingInstall)=>{if(!scope||intent.safe!==scope.safe||intent.chainId!==scope.chainId)return;choosePlan(intent.tier);};
 // A saved link or an older Orbit's route to the old subscription screen lands on Billing (Change plan with a plan in it).
 const oldSubscription=section==='settings'&&item==='subscription';
 // On-chain limits, prices and swaps live under Rules now; an old Settings link to them opens the wallet's part there.
 useEffect(()=>{if(section==='settings'&&(item==='on-chain-limits'||item==='feeds-swappers'))navigate({page:'rules',section:'onchain',...(scope?{scope}:{})},true);},[section,item]); // eslint-disable-line react-hooks/exhaustive-deps
 useEffect(()=>{if(oldSubscription)navigate({page:'billing',...(route.planPick?{section:'plans' as const,planPick:route.planPick}:{}),...(scope?{scope}:{})},true);},[oldSubscription]); // eslint-disable-line react-hooks/exhaustive-deps
 /** A single-Safe Settings panel stages one change, then opens the tray. Staging itself never navigates, so several Safes can be staged in a row. */
 const stageAndOpen=adapters.stageChange?async(at:SafeScope,intent:Parameters<NonNullable<typeof adapters.stageChange>>[1])=>{await adapters.stageChange!(at,intent);navigate(CHANGES_ROUTE);}:undefined;
 const stageModule=adapters.stageChange?(review:{id:string;before:{safe:string;chain_id:number;module:string}})=>{if(!scope)return Promise.reject(new Error('Select a wallet first.'));if(review.before.safe.toLowerCase()!==scope.address.toLowerCase()||review.before.chain_id!==scope.chainId||review.before.module.toLowerCase()!==current?.module.toLowerCase())return Promise.reject(new Error("The reviewed wallet changed."));return stageAndOpen!(scope,{kind:"module_control",review_id:review.id});}:undefined;
 const selectSafe=(value:string)=>{const selected=scopes.find(s=>s.safe===value);if(selected)navigate({page:'settings',...(group?{group,item}:{}),scope:selected});};
 const routeItem=item;
 const itemPanel=(item:SettingsItem|undefined=routeItem):ReactNode=>{
  // The version is the whole host's, so it needs no Safe chosen.
  if(item==='orbit-version')return <OrbitVersionPanel/>;
  if(!scope)return <p role="status">{scopes.length?'Choose a wallet above to see its settings.':'No wallet is configured yet. Finish setup to see its settings here.'}</p>;
  switch(item){
   case 'catalog':return <>{route.returnTo&&<button onClick={()=>navigate(route.returnTo!)}>Back</button>}<PackagesPanel scope={scope} onStagePackage={stageAndOpen?packageId=>stageAndOpen(scope,{kind:"permission_root",gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[packageId]}):undefined} safe={safe} chainId={scope.chainId} onSubscribe={onSubscribe} returningPackage={packageName} returningPackageId={route.packageId} navigation={{query:route.packageQuery??'',filter:route.packageFilter??'all',onChange:(q,f)=>navigate({...route,page:'settings',group:'packages',item:'catalog',packageQuery:q||undefined,packageFilter:f as OwnerRoute['packageFilter']},true)}}/></>;
   case 'subscription':return null;
   case 'package-access':return <section data-console-panel="package-access"><h3>Package access</h3><p>A one-time credential unlocks package data for this wallet; it is set up on Base. When a package needs it, the catalog offers "Set up package access" on that package, and the same screen runs here.</p><div className="actions"><button className="primary" onClick={()=>open('catalog')}>Open the catalog</button></div></section>;
   // Opened from Pending changes ("Set limits"), the page
   // leads back there, and drafting the limits returns there by itself,
   // because a drafted mandate is all Prepare needs.
   case 'mandate':{const back=route.returnTo?.item==='pending-changes'?route.returnTo:null;return <>{back&&<button onClick={()=>navigate(back)}>Back to pending changes</button>}<MandateSettings scope={scope} onApprovals={onApprovals} onProposed={id=>navigate(back??mandateReviewRoute(scope,id,'risk'))}/></>;}
   case 'gas-top-ups':return <PermissionsPanel safe={scope.safe} safeAddress={scope.address} chain={scope.chain} onStage={stageAndOpen?intent=>stageAndOpen(scope,intent):undefined} onOpenPending={()=>open('pending-changes')} onPackages={()=>findFeaturePackage('Gas Top Up')}/>;
   case 'token-transfers':return <Erc20PermissionsPanel safe={scope.safe} safeAddress={scope.address} chain={scope.chain} onStage={stageAndOpen?intent=>stageAndOpen(scope,intent):undefined} onOpenPending={()=>open('pending-changes')} onPackages={()=>findFeaturePackage('Token Transfers')}/>;
   case 'perp-markets':return gated('market permissions',()=><PerpPermissionsPanel safe={scope.safe} safeAddress={scope.address} chainId={scope.chainId} chainLabel={chainName(scope.chain)} onPackages={()=>findFeaturePackage('Hyperliquid Perps')} onPositions={()=>navigate({...route,page:'portfolio'},true)}/>);
   case 'watchdog':return gated('protection checks',()=><>{adapters.watchdog?.(scope,id=>navigate(mandateReviewRoute(scope,id,'watchdog')))??<p role="status">Watchdog controls are unavailable in this build. Protection status has not been inferred.</p>}<ProtectionTopUpLimit scope={scope} onRules={()=>navigate({page:'rules',scope})}/></>);
   case 'on-chain-limits':return gated('on-chain limits',()=>adapters.onchain?.(scope)??<p role="status">On-chain controls are unavailable in this build. Price feeds and transfer permissions remain available in their sections.</p>);
   case 'pending-changes':{const update=waitingRootUpdate(setupStatus,scope.safe);return <>{update&&<PendingRootUpdateCard update={update} safe={scope.safe}/>}<UpdateInFlight.Provider value={updateInFlightFor(setupStatus,scope.safe)}>{adapters.checkout?.(scope)??<p role="status">Pending changes are unavailable in this build.</p>}</UpdateInFlight.Provider></>;}
   case 'mandate-proposals':return pendingApprovals;
   case 'owners-networks':return <section data-console-panel="settings"><SafeSettingsPanel key={safe??'none'} safe={safe} onApiKey={()=>open('api-key')}/><section aria-label="Connected networks"><h3>Networks</h3>{safesError?<p role="status">Your networks could not be read just now, so this list may be incomplete. Nothing has changed on your wallets.</p>:!safes.length&&<p>No networks are configured yet.</p>}{safes.map(s=><div key={s.name} className="console-context"><ChainIcon chain={s.chain}/><strong>{chainName(s.chain)}</strong><span>{s.display_name||s.name}</span><WalletAddress value={s.safe} chain={s.chain}/></div>)}</section></section>;
   case 'add-network':return <section data-console-panel="add-network"><h3>Add a network</h3><p>Set up this wallet on another network. Your approval keys, settings and packages carry over where the network allows it.</p><div className="actions"><button className="primary" onClick={()=>onAddChain(scope,'manage_networks')}>Add a network</button></div></section>;
   case 'endpoints':return <SettingsPanel bare safe={safe} onApprovals={onApprovals} onStage={stageModule} navigation={{section:'networks',onChange:()=>{}}}/>;
   case 'recovery':return <RecoveryBackup settings/>;
   case 'feeds-swappers':return gated('price feeds and swappers',()=><><ModuleSettingsPanel key={`${safe}:feeds`} safe={safe} kind="feeds" onStage={stageModule}/><ModuleSettingsPanel key={`${safe}:swappers`} safe={safe} kind="swappers" onStage={stageModule}/></>);
   case 'api-key':return <SafeServiceKeyPanel/>;
   // Reachable with no review open, e.g. when the review was completed elsewhere.
   case 'kit-configuration':return <KitConfigurationPanel safe={safe}/>;
   default:return null;
  }
 };
 /** Settings rows: today's panel for an item, for the wallet of that row (the one chosen above, or another one). */
 const settingsPanelFor=(it:SettingsItem,sc?:SafeScope):ReactNode=>{
  if(sc&&!(scope&&sameScope(sc,scope))){
   if(it==='watchdog')return <>{adapters.watchdog?.(sc,id=>navigate(mandateReviewRoute(sc,id,'watchdog')))??null}<ProtectionTopUpLimit scope={sc} onRules={()=>navigate({page:'rules',scope:sc})}/></>;
   if(it==='kit-configuration')return <KitConfigurationPanel safe={sc.safe}/>;
  }
  return <div key={`${scopeKey}:${it}`}>{itemPanel(it)}</div>;
 };
 // Packages is a page of its own (Installed, Tokens, Browse, and a
 // page per package), for the chosen Safe or all of them. Add and Update
 // stage into Pending changes exactly as the catalog does.
 const packagesPage=():ReactNode=><PackagesPage route={route} scopes={scopes} navigate={navigate} stage={adapters.stageChange}/>;
 const payer=planScope(scopes);
 // A new network copies its setup from a wallet that is the user's.
 const addFrom=scope&&!scopes.some(s=>s.notConfirmed&&s.safe===scope.safe)?scope:planScope(scopes.filter(s=>!s.notConfirmed));
 const billingNav:BillingNav={
  changePlan:tier=>navigate({page:'billing',section:'plans',...(tier==='basic'||tier==='pro'?{planPick:tier}:{}),...(scope?{scope}:{})}),
  billing:()=>navigate({page:'billing',...(scope?{scope}:{})}),
  renewal:wiredRenewal,
  // Change plan prepares the plan's approval itself (onApprovalRequired opens Changes to approve). A build
  // without the approval adapter, or no Base wallet, says plainly that the payment can't be prepared.
  approve:async(tier,expected)=>adapters.onApprovalRequired&&payer?startPlanApproval(payer,tier,adapters.onApprovalRequired,{expected}):{state:'trouble'},
 };
 const serverNeeds=noSafes?[]:overview.summary.value?.needs_you??null;
 // An unfinished setup is a Needs-you item in the bell, and the badge reads Setting up meanwhile.
 const shellNeeds=overviewPageNeeds(scopes,overview.statuses.value,noSafes,onboardingChain,true);
 const planNeeds=noSafes?[]:planDueNeeds(planRead.value,serverNeeds);
 const pageState=overviewPageNeeds(scopes,overview.statuses.value,noSafes,onboardingChain);
 const settingUp=!!pageState.setupChain;
 // Same reading as Overview's protection line, for the wallet in view (or all of them).
 const protectionOff=!noSafes&&pageProtection(overview.summary.value,overview.statuses,(scope?[scope]:scopes).filter(sc=>!setAside(sc,scopes)).map(sc=>pageState.rows[scopes.findIndex(x=>x.safe===sc.safe)]??null),scope)?.state==='off';
 const listed=wholeList(serverNeeds,!!overview.summary.value?.overview,[...planNeeds,...shellNeeds.items],scopes);
 const bell=listed.server?bellNeeds(listed.server,listed.page,onNeed,()=>navigate({page:'home',...(scope?{scope}:{})})):undefined;
 const scopeLabel=scope?shellSafes(safes,scopes).find(x=>x.scope.safe===scope.safe)?.label:undefined;
 return <OwnerShell route={route} navigate={navigate} waiting={pendingCount} needs={bell} needsNote={noSafes?null:bellNote(overview.summary.value,overview.summary.failed,bell?.length??pendingCount)} settingUp={settingUp} protectionOff={protectionOff} changesChip={section!=='changes'?<ChangesChip count={changesTotal} onOpen={()=>navigate(CHANGES_ROUTE)}/>:null} plan={plan} defaultScope={planScope(scopes)} safes={shellSafes(safes,scopes)}><div data-console-root className="op-shell">
  <LossCheckHold pending={pending}/>
  <TermsBanner terms={overview.summary.value?.terms} onAccepted={overview.summary.retry}/>
  {route.review&&scope?(adapters.review?.({scope,reference:route.review,route,navigate})??<section role="status"><h2>Saved review</h2><p>This review cannot be reopened in this build. Its reference is preserved; no new transaction was submitted.</p></section>):<>
  {section==='home'&&<HomePage planNeeds={planNeeds} scopes={scopes} scope={scope} reads={overview} names={{rows:safes}} onboardingChain={onboardingChain} setupScreen={setupScreen} noSafes={noSafes} onNeed={onNeed} onOpen={openItem}/>}
  {section==='rules'&&<RulesPage focus={route.section==='onchain'?'onchain':undefined} focusRule={route.rule} panelFor={settingsPanelFor}
   scope={scope} scopes={scopes} safes={safes} home={scope??planScope(scopes)} pendingProposal={agentProposal(pending?.proposals)}
   onOpenProposal={reviewProposal} onProposed={reviewProposal}
   onStaged={staged=>{if(staged.length)navigate(CHANGES_ROUTE);}}
   stage={adapters.stageChange?async(at,module,review)=>{await stageCheckoutIntent(checkoutScope(at,module),{kind:'module_control',review_id:review.id});}:undefined}
   onMove={adapters.stageChange?async adds=>{
   // One permissions update, staged like the catalog's Add; the owner
   // reviews and signs it once under Pending changes.
   const at=scope??planScope(scopes);
   if(!at)throw new Error('Choose a wallet first.');
   const result=await moveToLayers(at.safe,at.chainId,adds,{
    call:(tool,args)=>consoleCall(tool,args),
    stage:intent=>adapters.stageChange!(at,intent),
    changePlan:intent=>choosePlan(intent.tier),
   });
   if(result==='staged'){navigate(settingsRoute('pending-changes',at));return null;}
   return result==='plan_change'?'This needs a plan change first; review it on Billing.':null;
  }:undefined}/>}
  {section==='billing'&&(route.section==='plans'?<ChangePlanPage safe={payer?.safe??null} pick={route.planPick??null} nav={billingNav}/>:<BillingPage safe={payer?.safe??null} scopes={scopes} nav={billingNav}/>)}
  {section==='packages'&&packagesPage()}
  {section==='changes'&&<ChangesPage scopes={scopes} safes={safes} proposals={pending?pending.proposals:null} navigate={navigate} stage={adapters.stageChange}/>}
  {section==='portfolio'&&<PortfolioPage scope={scope} scopeLabel={scopeLabel} safeCount={scopes.length} safes={safes} scopes={scopes} saved={overview.summary.value?.portfolio}/>}
  {section==='activity'&&<ActivityPage safes={safes} scope={scope} onReview={()=>navigate({page:'home',...(scope?{scope}:{})})}/>}
  {section==='settings'&&area==='settings'&&<SettingsPage item={item} scope={scope} safes={safes} scopes={scopes} panelFor={settingsPanelFor}
   actions={setupActions} note={scope&&setupRetired?<p className="v-muted v-small">Setup is not available for this network in this release.</p>:null}
   onOpen={(next,at)=>navigate(settingsRoute(next,at??scope))} onAddNetwork={addFrom?()=>onAddChain(addFrom,'manage_networks'):undefined} onRules={()=>navigate({page:'rules',...(scope?{scope}:{})})} onContinueSetup={sc=>onSetup(sc)}/>}
  {section==='settings'&&area!=='settings'&&<div className="op-manage" data-settings-page>
   <div className="workspace-heading"><div><p className="eyebrow">{AREA_LABELS[area]}</p><h2>{current?current.display_name||current.name:AREA_LABELS[area]}</h2></div><div className="op-management-actions">{scope&&waitingRootUpdate(setupStatus,scope.safe)?<button onClick={()=>open('pending-changes')}>Review pending change</button>:(scope&&openSetupStep(setupStatus,scope)==='backup'?<button onClick={()=>open('recovery')}>Save your backup</button>:scope&&!completedSetup(setupStatus,scope)&&!setupRetired&&<button onClick={()=>onSetup(scope)}>{setupStatus?.safe===safe?'Resume setup':'Setup'}</button>)}{scope&&setupRetired&&<p className="small muted">Setup is not available for this network in this release.</p>}</div></div>
   <label className="field op-safe-switch"><span>Wallet</span><select value={safe??''} onChange={e=>selectSafe(e.target.value)}><option value="">Select a wallet</option>{scopes.map(s=><option key={s.safe} value={s.safe}>{safes.find(row=>row.name===s.safe)?.display_name||s.safe} · {chainName(s.chain)}</option>)}</select></label>
   {current&&<div className="op-manage-context"><ChainIcon chain={current.chain}/><div><strong>{current.display_name||current.name} <span className="muted">· {chainName(current.chain)}</span></strong>{!current.ownership_not_confirmed&&<Address value={current.safe} label="Wallet" chain={current.chain}/>}</div></div>}
   {!scope&&<p role="status">{scopes.length?'Choose a wallet above to see its settings.':'No wallet is configured yet. Finish setup to see its settings here.'}</p>}
   <p className="op-area-lede">{AREA_LEDES[area]}</p>
   {!group?<div className="op-settings-groups" role="list">{areaGroups.map(g=><button key={g.id} type="button" role="listitem" className="op-settings-group" onClick={()=>openGroup(g.id)}><strong>{g.label}</strong><span>{g.sub}</span><small>{g.items.map(i=>i.label).join(' · ')}</small></button>)}</div>
   :<>
    {areaGroups.length>1&&<nav ref={sectionNav} className="console-nav" aria-label={`${AREA_LABELS[area]} groups`}>{areaGroups.map(g=><button key={g.id} aria-pressed={group===g.id} className={group===g.id?'selected':''} onClick={()=>openGroup(g.id)}><strong>{g.label}</strong><span>{g.sub}</span></button>)}</nav>}
    {(()=>{const shown=areaGroups.find(g=>g.id===group);return shown&&(areaGroups.length>1||shown.items.length>1)&&<nav className="console-nav op-settings-items" aria-label={`${shown.label} items`}>{shown.items.map(i=><button key={i.id} aria-pressed={item===i.id} className={item===i.id?'selected':''} onClick={()=>open(i.id)}>{i.label}</button>)}</nav>;})()}
    <div key={`${scopeKey}:${item}`}>{itemPanel()}</div>
   </>}
  </div>}
  </>}
 </div></OwnerShell>;
}

export type OwnerConsoleProps=Parameters<typeof ControlledConsole>[0];
interface LegacyConsoleProps {selectedSafe:string|null;onSelectSafe:(safe:string)=>void;onAddChain:(address?:string)=>void;onApprovals:()=>void;onSetup?:()=>void;networks?:NetworkCapability[];active?:boolean;revision?:number;manageRevision?:number}
/** Compatibility for the separate development entry. Production App always supplies a controlled route. */
function LegacyConsole(props:LegacyConsoleProps){
 const [safes,setSafes]=useState<ManagedSafe[]>([]),[route,setRoute]=useState<OwnerRoute>(()=>({page:initialOwnerSection(new URLSearchParams(typeof location==='undefined'?'':location.search).get('tab'))}));
 // A failed read is not "no networks": absence and failure are different states.
 const [safesError,setSafesError]=useState<string|null>(null);
 useEffect(()=>{let alive=true;setSafesError(null);consoleCall<ManagedSafe[]>('list_safes',{}).then(rows=>{if(alive)setSafes(rows);}).catch(e=>{if(alive)setSafesError(e instanceof Error?e.message:'Networks could not be read.');});return()=>{alive=false;};},[props.revision]);
 const scopes=safes.map(s=>scopeForSafe(s,props.networks??[])).filter((s):s is SafeScope=>s!==null);
 const scope=route.scope??scopes.find(s=>s.safe===props.selectedSafe);
 const setupRetired=!!scope&&!!props.networks?.find(n=>n.chain===scope.chain)?.setup_retired;
 return <ControlledConsole safesError={safesError} setupRetired={setupRetired} route={{...route,...(scope?{scope}:{})}} navigate={next=>{setRoute(next);if(next.scope)props.onSelectSafe(next.scope.safe);}} safes={safes} scopes={scopes} onAddChain={source=>props.onAddChain(source.address)} onSetup={()=>props.onSetup?.()} onApprovals={props.onApprovals} pendingApprovals={<p role="status">Pending approvals open on the owner page.</p>}/>;
}
export function Console(props:OwnerConsoleProps|LegacyConsoleProps){return 'route' in props?<ControlledConsole {...props}/>:<LegacyConsole {...props}/>;}
