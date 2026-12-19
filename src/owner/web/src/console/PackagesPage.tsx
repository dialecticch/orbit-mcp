// Packages page: three tabs (Installed, Tokens, Browse) and one page per package.
// Nothing here is new transaction logic. Add and Update go through the catalog's own install (`installPackage`: plan
// check, `install_package`, then the permissions change staged into Pending changes), one Safe transaction per
// network, approved with the owner's wallets. Where removal cannot be staged, the page says what it will mean and
// how to do it, and never pretends it ran.
import {useEffect,useMemo,useRef,useState} from 'react';
import {consoleCall,getBillingRead,refusalData,type BillingRead} from '../api';
import {getPlans} from '../contracts/v015Client';
import type {Plans} from '../contracts/v015';
import {Address,addressUrl} from '../wizard/Address';
import {chainName} from './ChainIcon';
import type {OwnerRoute,SafeScope} from './ownerNavigation';
import type {Navigate} from './ownerNavigationHost';
import type {CheckoutIntent} from './PendingChangesPanel';
import {installPackage,type InstallTrouble,type PackageList,type PackageRow} from './PackagesPanel';
import {settingsRoute} from './bindingNavigation';
import {holdRemoval} from './changesHold';
import {planScope} from './homeReads';
import {OPEN_LABELS} from './NeedsYouList';
import {TIER_NAME,browseAction,currentPlanRank,installedVersions,needsPlan,packageExtras,packagePositions,packageView,positionCount,positionValue,positionsWithValue,publisherName,tokenLines,tokensOn,usd,type PackageView,type TokenLine} from './packagesModel';
import {Card,CardHead,Icon,LetterMark,NetworkLabel,Notice,PageHead,TokenChip,Topic} from './ui';
import type {TierId} from '../contracts/v015';
import './ui/pages-packages.css';

export type PackagesTab='installed'|'tokens'|'browse';
type Detail=unknown|'failed';
const netNames=(ids:readonly number[])=>ids.map(chainName).join(', ');

/** What an Add or Update came to, per package, in plain words. */
export type ChangeNote={kind:'staged';scopes:SafeScope[]}|{kind:'installed'}|{kind:'failed';trouble:InstallTrouble};

function PlanTag({tier}:{tier:TierId|null}) {return tier?<span className="v-pk-tag">{TIER_NAME[tier]}</span>:null;}

function ChangeNoteLine({note,onReview}:{note:ChangeNote;onReview:(scope:SafeScope)=>void}) {
 if(note.kind==='failed')return <Notice tone="error">{note.trouble.headline} {note.trouble.sentence}</Notice>;
 if(note.kind==='installed')return <Notice>Added. Approve it in your changes so your agent can use it.</Notice>;
 return <Notice action={note.scopes.length===1?<button type="button" className="v-btn" onClick={()=>onReview(note.scopes[0])}>Review changes</button>:undefined}>
  {`Ready to approve${note.scopes.length>1?`, one transaction for each network (${netNames(note.scopes.map(s=>s.chainId))})`:''}. Approve it with your approval keys in the Safe app.`}
  {note.scopes.length>1&&<span className="v-pk-links">{note.scopes.map(s=><button key={s.safe} type="button" className="v-link" onClick={()=>onReview(s)}>{`Review ${chainName(s.chainId)}`}</button>)}</span>}
 </Notice>;
}

// ------------------------------------------------------------ list view ----

export interface PackagesViewProps {
 views:PackageView[]|null;failed:boolean;onRetry:()=>void;
 tab:PackagesTab;onTab:(tab:PackagesTab)=>void;
 /** Current plan rank (0 free … 2 pro), null when it can't be told. */
 rank:number|null;
 details:Record<string,Detail>;
 busy:Record<string,boolean>;notes:Record<string,ChangeNote>;
 onOpen:(packageId:string)=>void;
 onAdd:(view:PackageView,targets:SafeScope[])=>void;
 onNeedsPlan:(tier:TierId)=>void;
 onReview:(scope:SafeScope)=>void;
 /** No Safe set up yet. */
 noSafes?:boolean;
}

export function PackagesView(p:PackagesViewProps) {
 const head=<PageHead title="Packages" sub="What your agent can work with: the positions and tokens each package includes."/>;
 if(p.noSafes)return <div className="v-pk" data-page="packages">{head}<p className="v-muted" role="status">Your packages appear once your wallet is set up.</p></div>;
 const installed=(p.views??[]).filter(v=>v.installedOn.length>0);
 if(p.tab==='tokens'&&p.views)return <div className="v-pk" data-page="packages">
  <div><button type="button" className="v-btn ghost v-pk-back" onClick={()=>p.onTab('installed')}><Icon name="back"/>Packages</button></div>
  <PageHead title="Tokens"/>
  <TokensTab installed={installed} details={p.details}/>
 </div>;
 if(!p.views)return <div className="v-pk" data-page="packages">{head}
  {p.failed?<Notice tone="error" action={<button type="button" className="v-btn" onClick={p.onRetry}>Try again</button>}>We couldn’t read the list just now. Nothing has changed.</Notice>:<p className="v-muted" role="status">Reading the list…</p>}
 </div>;
 const available=p.views.filter(v=>!v.installedOn.length);
 const tokenCount=tokenTotal(installed,p.details);
 return <div className="v-pk" data-page="packages">
  {head}
  {p.views.map(v=>p.notes[v.row.package_id]&&<ChangeNoteLine key={`n:${v.row.package_id}`} note={p.notes[v.row.package_id]} onReview={p.onReview}/>)}
  {installed.filter(v=>v.update).map(v=><Notice key={`u:${v.row.package_id}`} action={<button type="button" className="v-btn" onClick={()=>p.onOpen(v.row.package_id)}>Review update</button>}>
   <strong className="v-pk-strong">{`${v.name} ${v.row.version}`}</strong> is ready.
  </Notice>)}
  <Topic id="pk-added" title="Added" note="What your agent can use now">
   {installed.length?installed.map(v=><PackageLine key={v.row.package_id} {...p} view={v}/>)
    :<div className="v-r"><div className="v-rh plain"><span className="v-rl v-muted">Nothing is added yet. Choose below what your agent can work with.</span></div></div>}
  </Topic>
  {available.length>0&&<Topic id="pk-available" title="Available" note="Every package is curated and signed by Dialectic. You approve each one with your approval keys in the Safe app.">
   {available.map(v=><PackageLine key={v.row.package_id} {...p} view={v}/>)}
  </Topic>}
  {installed.length>0&&<Topic id="pk-tokens" title="Tokens" note="Packages add them; you can’t add one on its own.">
   <div className="v-r" data-row="tokens"><button type="button" className="v-rh" onClick={()=>p.onTab('tokens')}><span className="v-rl">All tokens your agent can use</span><span className="v-rv">{tokenCount??''}</span><Icon name="chev" className="v-icon v-rgo"/></button></div>
  </Topic>}
 </div>;
}

/** How many tokens the added packages bring, once every list is read; null until then. */
function tokenTotal(installed:PackageView[],details:Record<string,Detail>):number|null {
 if(installed.some(v=>details[v.row.package_id]===undefined))return null;
 const lines=tokenLines(installed.flatMap(v=>{const d=details[v.row.package_id];return d&&d!=='failed'?[{name:v.name,detail:d,chains:v.installedOn.map(s=>s.chainId)}]:[];}));
 return lines.available?new Set(lines.rows.map(r=>r.symbol??r.address)).size:null;
}

/** One package: its name, what it is, where it runs; Add or the plan it needs beside it when it isn't added. */
function PackageLine({view:v,details,rank,busy,notes,onOpen,onAdd,onNeedsPlan}:PackagesViewProps&{view:PackageView}) {
 const id=v.row.package_id,d=details[id],added=v.installedOn.length>0;
 const count=d&&d!=='failed'?positionCount(d,added?v.installedOn.map(s=>s.chainId):undefined):null;
 const act=browseAction(v,rank,chainName,notes[id]?.kind==='staged'?(notes[id] as {scopes:SafeScope[]}).scopes:[]);
 const where=added?`Added on ${netNames([...new Set(v.installedOn.map(s=>s.chainId))])}`:netNames(v.chains)?`Runs on ${netNames(v.chains)}`:null;
 const brief=[where,count===null||count===0?null:`${count} ${count===1?'position':'positions'}`].filter(Boolean).join(' · ');
 const value=act.kind==='waiting'?'Waiting for you':v.update?'Update':null;
 return <div className="v-r v-pkr" data-row={id} data-package-row={id}>
  <button type="button" className="v-rh" onClick={()=>onOpen(id)} aria-label={`Details for ${v.name}`}>
   <span className="v-rl"><span>{v.name}{v.tier&&v.tier!=='free'&&<> <PlanTag tier={v.tier}/></>}{v.description&&<small>{v.description}</small>}{brief&&<small className="v-pk-brief">{brief}</small>}</span></span>
   <span className={value?'v-rv todo':'v-rv'}>{value&&<i className="v-mark" aria-hidden="true"/>}{value}</span>
   <Icon name="chev" className="v-icon v-rgo"/>
  </button>
  {!added&&act.kind==='needs'&&<button type="button" className="v-btn" onClick={()=>onNeedsPlan(act.tier)}>{`Needs ${TIER_NAME[act.tier]}`}</button>}
  {!added&&act.kind==='add'&&<button type="button" className="v-btn" disabled={!!busy[id]} onClick={()=>onAdd(v,act.targets)}>{busy[id]?'Adding…':act.label}</button>}
 </div>;
}

function TokenAddress({row}:{row:TokenLine}) {
 if(row.native)return <span className="v-muted v-small">Network’s own coin</span>;
 return <span className="v-pk-addr"><Address value={row.address} chain={row.chainId}/></span>;
}

function TokensTab({installed,details}:{installed:PackageView[];details:Record<string,Detail>}) {
 const lede=<p className="v-muted">Your agent can only hold, swap and use these tokens. Packages add them; you can’t add one on its own.</p>;
 if(!installed.length)return <>{lede}<p className="v-muted">Nothing is added yet.</p></>;
 const loading=installed.some(v=>details[v.row.package_id]===undefined);
 const lines=tokenLines(installed.flatMap(v=>{const d=details[v.row.package_id];return d&&d!=='failed'?[{name:v.name,detail:d,chains:v.installedOn.map(s=>s.chainId)}]:[];}));
 if(!lines.available)return <>{lede}<p className="v-muted" role="status">{loading?'Reading your tokens…':'The token list for each network isn’t available yet.'}</p></>;
 return <>{lede}
  <Card as="section" aria-label="Tokens"><div className="v-pk-scroll"><table className="v-pk-table">
   <thead><tr><th scope="col">Token</th><th scope="col">Network</th><th scope="col">Contract</th><th scope="col">Enabled by</th></tr></thead>
   <tbody>{lines.rows.map(r=><tr key={`${r.chainId}:${r.address}`}>
    <td><span className="v-pk-asset"><LetterMark text={r.symbol??'Token'}/>{r.symbol??<span className="v-muted">Token</span>}</span></td>
    <td><NetworkLabel chain={r.chainId}/></td>
    <td><TokenAddress row={r}/></td>
    <td className="v-small">{r.packages.join(', ')}</td>
   </tr>)}</tbody>
  </table></div></Card>
 </>;
}

/** A removal Orbit didn't take: its own sentence when it reads as one, else a plain fallback. Nothing was staged. */
export function removeTrouble(e:unknown):InstallTrouble {
 const raw=e instanceof Error?e.message:String(e??'');
 const code=refusalData(e)?.code;
 if(code==='package_in_both_lists')return {headline:'This removal couldn’t be added.',sentence:'This package is also being added or updated in your pending changes. Remove that change in Changes to approve first. Nothing changed.',raw,code};
 if(code==='removal_needs_root_record')return {headline:'This removal couldn’t be added.',sentence:'Orbit can’t find the record of this wallet’s current permissions, which it needs to work out what to remove. Your agent can check why. Nothing changed.',raw,code};
 if(code==='package_not_installed')return {headline:'This removal couldn’t be added.',sentence:'This package isn’t installed on that wallet any more. Nothing changed.',raw,code};
 const sentence=/^[A-Z][^\n]{8,240}[.!?]$/.test(raw.trim())&&/\s/.test(raw.trim())?raw.trim():'Nothing changed. Try again, or ask your agent in chat.';
 return {headline:'This removal couldn’t be added.',sentence,raw};
}

// ---------------------------------------------------------- detail view ----

export interface PackageDetailViewProps {
 view:PackageView|null;detail:Detail|undefined;portfolio:unknown;rank:number|null;
 busy:boolean;note:ChangeNote|null;
 onBack:()=>void;onAdd:(targets:SafeScope[])=>void;onUpdate:(targets:SafeScope[])=>void;
 /** Stage the removal on every network it's installed on. Absent where staging isn't available. */
 onRemove?:()=>void;
 onNeedsPlan:(tier:TierId)=>void;onLimits:()=>void;onReview:(scope:SafeScope)=>void;onPortfolio:()=>void;
 /** Orbit's signer on a Hyperliquid account: its controls live in Settings → Hyperliquid for that wallet. */ onHyperliquid?:(scope:SafeScope)=>void;
 /** Missing from the catalog, or the catalog couldn't be read. */
 missing?:'unknown'|'failed'|'loading';onRetry?:()=>void;
}

/** What removing means. With staging, Remove adds it to Changes to approve on each network. */
export function RemovePanel({view,detail,portfolio,onClose,onRemove,busy=false}:{view:PackageView;detail:unknown;portfolio:unknown;onClose:()=>void;onRemove?:()=>void;busy?:boolean}) {
 const held=positionsWithValue(detail,view.installedOn,portfolio);
 return <Card as="section" className="v-pk-remove" aria-labelledby="pk-remove" data-remove-panel>
  <CardHead id="pk-remove" title={`Remove ${view.name}`}/>
  <div className="v-card-body v-pk-stack">
   <p>After this runs, your agent can’t touch these positions, not even to exit.</p>
   {held.length>0&&<div className="v-notice error" role="alert" data-holds-value>
    <p className="v-notice-text">{`${held.length===1?'This position still holds':'These positions still hold'} value: ${held.map(h=>`${h.name} on ${chainName(h.chainId)} (${usd(h.value)})`).join(', ')}. Close ${held.length===1?'it':'them'} first, or you’ll need to exit ${held.length===1?'it':'them'} yourself from your wallet.`}</p>
   </div>}
   {onRemove
    ?<p className="v-muted">{`You approve the removal with your approval keys in the Safe app${view.installedOn.length>1?`, one transaction for each network (${netNames(view.installedOn.map(s=>s.chainId))})`:''}. Nothing changes until then.`}</p>
    :<p className="v-muted">Removing isn’t available on this page yet. To remove it now, ask your agent in chat. You’ll still approve the change with your approval keys in the Safe app, and nothing changes until then.</p>}
   <div className="v-pk-actions">{onRemove&&<button type="button" className="v-btn primary" disabled={busy} onClick={onRemove}>{busy?'Adding…':'Remove'}</button>}<button type="button" className="v-btn" disabled={busy} onClick={onClose}>{onRemove?'Cancel':'Close'}</button></div>
  </div>
 </Card>;
}

export function PackageDetailView(p:PackageDetailViewProps) {
 const [removing,setRemoving]=useState(false);
 const back=<div><button type="button" className="v-btn ghost v-pk-back" onClick={p.onBack}><Icon name="back"/>Packages</button></div>;
 if(!p.view)return <div className="v-pk" data-page="package">{back}
  {p.missing==='failed'?<Notice tone="error" action={p.onRetry&&<button type="button" className="v-btn" onClick={p.onRetry}>Try again</button>}>We couldn’t read this package just now. Nothing has changed.</Notice>
  :<p className="v-muted" role="status">{p.missing==='unknown'?'This package isn’t in the list any more.':'Reading the package…'}</p>}
 </div>;
 const v=p.view,d=p.detail&&p.detail!=='failed'?p.detail:null;
 const versions=d?installedVersions(d):[];
 const updateOn=v.installedOn.filter(s=>versions.find(x=>x.safe===s.safe)?.update_available??v.update);
 const needs=needsPlan(v,p.rank);
 const positions=d?packagePositions(d):[];
 const extras=d?packageExtras(d):[];
 const installedChains=new Set(v.installedOn.map(s=>s.chainId));
 const chains=[...new Set([...v.chains,...positions.map(x=>x.chainId)])];
 const maker=publisherName(v.row.curator.id);
 const actions=<>
  {v.installedOn.length>0&&<button type="button" className="v-btn ghost" onClick={()=>setRemoving(true)} aria-expanded={removing}>Remove</button>}
  {v.canAdd.length>0&&(needs
   ?<button type="button" className="v-btn" onClick={()=>p.onNeedsPlan(needs)}>{`Needs ${TIER_NAME[needs]}`}</button>
   :<button type="button" className={v.installedOn.length?'v-btn':'v-btn primary'} disabled={p.busy} onClick={()=>p.onAdd(v.canAdd)}>{v.installedOn.length?`Add to ${netNames(v.canAdd.map(s=>s.chainId))}`:'Add'}</button>)}
  {updateOn.length>0&&<button type="button" className="v-btn primary" disabled={p.busy} onClick={()=>p.onUpdate(updateOn)}>{`Update to ${v.row.version}`}</button>}
 </>;
 return <div className="v-pk" data-page="package" data-package={v.row.package_id}>
  {back}
  <PageHead title={v.name} sub={<>{v.description?`${v.description} `:''}{`Signed by ${maker} · version ${v.row.version}.`}{v.tier&&<> <span className="v-pk-tag">{TIER_NAME[v.tier]}</span></>}</>} actions={actions}/>
  {updateOn.length>0&&<p className="v-muted v-small">{`Updating is one transaction on ${netNames(updateOn.map(s=>s.chainId))}, approved with your approval keys in the Safe app.`}{versions.length>0&&` You have ${versions.map(x=>`${x.version??'an earlier version'} on ${chainName(v.installedOn.find(s=>s.safe===x.safe)?.chainId??x.safe)}`).join(', ')}.`}</p>}
  {p.note&&<ChangeNoteLine note={p.note} onReview={p.onReview}/>}
  {removing&&<RemovePanel view={v} detail={d} portfolio={p.portfolio} busy={p.busy} onRemove={p.onRemove} onClose={()=>setRemoving(false)}/>}
  {p.detail==='failed'&&<Notice tone="error">We couldn’t read what this package includes just now.</Notice>}
  {p.detail===undefined&&<p className="v-muted" role="status">Reading what it includes…</p>}
  {d&&<>
   <Card as="section" aria-labelledby="pk-positions">
    <CardHead id="pk-positions" title="Positions" sub="What your agent can open, add to and close"/>
    {positions.length?<div className="v-pk-scroll"><table className="v-pk-table">
     <thead><tr><th scope="col">Position</th><th scope="col">Network</th><th scope="col">Your agent can</th><th scope="col" className="r">In it now</th></tr></thead>
     <tbody>{positions.map(x=>{
      const on=installedChains.has(x.chainId),scope=v.installedOn.find(s=>s.chainId===x.chainId);
      const value=on&&scope&&p.portfolio?positionValue(p.portfolio,scope.safe,x.positionId):null;
      return <tr key={`${x.chainId}:${x.positionId}`}>
       <td><span className="v-pk-asset"><LetterMark text={x.venue??x.name}/><span>{x.name}{x.venue&&<span className="v-pk-sub">{x.venue}</span>}</span></span></td>
       <td className="v-small"><NetworkLabel chain={x.chainId}/>{!on&&<span className="v-pk-sub">Not added</span>}</td>
       <td className="v-small">{x.actions?.length?x.actions.join(', '):'—'}</td>
       <td className="r v-num">{x.instructionKey==='hyperliquid-signer'&&on&&scope&&p.onHyperliquid?<button type="button" className="v-link" onClick={()=>p.onHyperliquid!(scope)}>{OPEN_LABELS.hyperliquid}</button>:value?<button type="button" className="v-link" onClick={p.onPortfolio}>{usd(value)}</button>:<span className="v-muted">{value===0?'Nothing yet':'—'}</span>}</td>
      </tr>;
     })}</tbody>
    </table></div>:<div className="v-card-body"><p className="v-muted">No positions. Your agent can use the tokens below.</p></div>}
   </Card>
   {chains.some(c=>tokensOn(d,c)!==null)&&<Card as="section" aria-labelledby="pk-tokens">
    <CardHead id="pk-tokens" title="Tokens" sub="Your agent can hold and swap these"/>
    <div className="v-card-body v-pk-rows">{chains.map(c=>{const list=tokensOn(d,c);return <div key={c} className="v-pk-row">
     <span className="v-pk-k"><NetworkLabel chain={c}/>{!installedChains.has(c)&&<span className="v-muted v-small"> (not added)</span>}</span>
     <span className="v-pk-chips">{list===null?<span className="v-muted v-small">—</span>:list.length?list.map(t=>!t.symbol&&!t.native?<span key={t.address} className="v-pk-addr"><Address value={t.address} chain={c}/></span>:<TokenChip key={t.address} symbol={t.symbol??'Token'} href={t.native?null:addressUrl(c,t.address)} title={t.native?`${t.symbol??'This'} is ${chainName(c)}’s own coin`:`${t.symbol} on ${chainName(c)}: ${t.address}`}/>):<span className="v-muted v-small">None</span>}</span>
    </div>;})}</div>
   </Card>}
   {extras.length>0&&<Card as="section" aria-labelledby="pk-extras">
    <CardHead id="pk-extras" title="Also included" actions={<button type="button" className="v-link" onClick={p.onLimits}>See on-chain limits</button>}/>
    <div className="v-card-body v-pk-rows">{extras.map(e=><div key={`${e.chainId}:${e.label}`} className="v-pk-row">
     <span>{`${e.label}: ${e.count} on ${chainName(e.chainId)}`}</span><span className="v-muted v-small">Set per network in on-chain limits</span>
    </div>)}</div>
   </Card>}
  </>}
 </div>;
}

// ------------------------------------------------------------ container ----

/** The Packages page and a package's own page, for the chosen Safe or all of them. */
export function PackagesPage({route,scopes,navigate,stage}:{route:OwnerRoute;scopes:SafeScope[];navigate:Navigate;stage?:(scope:SafeScope,intent:CheckoutIntent)=>Promise<void>}) {
 const scope=route.scope,packageId=route.packageId;
 const shown=useMemo(()=>scope?[scope]:scopes,[scope,scopes]); // eslint-disable-line react-hooks/exhaustive-deps
 const payer=planScope(scopes);
 const [tab,setTab]=useState<PackagesTab>(route.section==='browse'?'browse':'installed');
 const [list,setList]=useState<PackageRow[]|null>(null),[failed,setFailed]=useState(false),[tick,setTick]=useState(0);
 const [plans,setPlans]=useState<Plans|null>(null),[billing,setBilling]=useState<BillingRead|null>(null);
 const [details,setDetails]=useState<Record<string,Detail>>({});
 const asked=useRef(new Set<string>());
 const [portfolio,setPortfolio]=useState<unknown>(null);
 const [busy,setBusy]=useState<Record<string,boolean>>({}),[notes,setNotes]=useState<Record<string,ChangeNote>>({});
 useEffect(()=>{
  let alive=true;setFailed(false);
  consoleCall<PackageList>('list_packages',{}).then(l=>{if(!alive)return;if(!Array.isArray(l?.packages))throw new Error('unreadable');setList(l.packages);}).catch(()=>{if(alive)setFailed(true);});
  return()=>{alive=false;};
 },[tick]);
 useEffect(()=>{
  let alive=true;setPlans(null);setBilling(null);if(!payer)return;
  getPlans({safe:payer.safe}).then(r=>{if(alive&&r.available)setPlans(r.data);}).catch(()=>{});
  getBillingRead(payer.safe).then(b=>{if(alive)setBilling(b);}).catch(()=>{});
  return()=>{alive=false;};
 },[payer?.safe]); // eslint-disable-line react-hooks/exhaustive-deps
 const views=useMemo(()=>list?list.map(r=>packageView(r,shown)):null,[list,shown]);
 // The details each view needs: the installed ones for Installed and Tokens, every one for Browse, one for a package page.
 const wanted=useMemo(()=>!views?[]:packageId?[packageId]:(tab==='browse'?views:views.filter(v=>v.installedOn.length)).map(v=>v.row.package_id),[views,tab,packageId]);
 useEffect(()=>{
  for(const id of wanted){
   if(asked.current.has(id))continue;asked.current.add(id);
   consoleCall('get_package',{package_id:id}).then(d=>setDetails(old=>({...old,[id]:d})),()=>setDetails(old=>({...old,[id]:'failed'})));
  }
 },[wanted]);
 useEffect(()=>{
  if(!packageId||portfolio)return;let alive=true;
  consoleCall('get_portfolio',{safe:'*',fresh:false}).then(v=>{if(alive)setPortfolio(v);}).catch(()=>{});
  return()=>{alive=false;};
 },[packageId]); // eslint-disable-line react-hooks/exhaustive-deps
 const rank=currentPlanRank(plans,billing);
 const at=(next:Partial<OwnerRoute>):OwnerRoute=>({page:'packages',...next,...(scope?{scope}:{})});
 const goPlan=(tier:TierId)=>navigate({page:'billing',section:'plans',...(tier!=='free'?{planPick:tier}:{}),...(scope?{scope}:{})});
 // What was staged is approved in the Changes-to-approve tray, for every Safe at once.
 const onReview=(_s:SafeScope)=>navigate({page:'changes'});
 /** Add or Update on each Safe in turn: the catalog's own install, then the permissions change staged for that Safe. */
 const change=async(view:PackageView,targets:SafeScope[],update=false)=>{
  const id=view.row.package_id;if(busy[id])return;
  setBusy(b=>({...b,[id]:true}));setNotes(n=>{const {[id]:_,...rest}=n;return rest;});
  const staged:SafeScope[]=[];let trouble:InstallTrouble|null=null,planNeeded=false;
  for(const s of targets){
   const outcome=await installPackage({p:view.row,safe:s.safe,chainId:s.chainId,
    onSubscribe:intent=>{planNeeded=true;goPlan(intent.tier==='pro'||intent.tier==='basic'?intent.tier:'free');},
    // An update is the catalog install of the new version, then the same permissions item with `update: true`.
    onStagePackage:stage?pid=>stage(s,{kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[pid],...(update?{update:true}:{})} as CheckoutIntent):undefined});
   if(outcome.kind==='done')staged.push(s);
   else if(outcome.kind==='failed'){trouble=outcome.trouble;break;}
   else break;
  }
  setBusy(b=>({...b,[id]:false}));
  if(planNeeded)return;
  const note:ChangeNote|null=trouble?{kind:'failed',trouble}:staged.length?(stage?{kind:'staged',scopes:staged}:{kind:'installed'}):null;
  if(note)setNotes(n=>({...n,[id]:note}));
  if(staged.length){asked.current.delete(id);setDetails(old=>{const {[id]:_,...rest}=old;return rest;});setTick(t=>t+1);}
  // Stage every network first, then open the tray once.
  if(staged.length&&stage&&!trouble)navigate({page:'changes'});
 };
 /**
  * Remove on every Safe the package is on: one removal joins each Safe's permissions item. A removal
  * Orbit refuses because positions still hold value is kept for the tray, which asks the owner to confirm.
  */
 const remove=async(view:PackageView)=>{
  if(!stage)return;const id=view.row.package_id;if(busy[id])return;
  setBusy(b=>({...b,[id]:true}));setNotes(n=>{const {[id]:_,...rest}=n;return rest;});
  let moved=false,trouble:InstallTrouble|null=null;
  for(const s of view.installedOn){
   const intent={kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[],remove_package_ids:[id]} as unknown as CheckoutIntent;
   try{await stage(s,intent);moved=true;}
   catch(e){if(holdRemoval(s,intent,e)){moved=true;continue;}trouble=removeTrouble(e);break;}
  }
  setBusy(b=>({...b,[id]:false}));
  if(trouble)setNotes(n=>({...n,[id]:{kind:'failed',trouble:trouble!}}));
  else if(moved)navigate({page:'changes'});
 };
 if(packageId){
  const view=views?.find(v=>v.row.package_id===packageId)??null;
  return <PackageDetailView view={view} detail={details[packageId]} portfolio={portfolio} rank={rank} busy={!!busy[packageId]} note={notes[packageId]??null}
   missing={!views?(failed?'failed':'loading'):view?undefined:'unknown'} onRetry={()=>setTick(t=>t+1)}
   onBack={()=>navigate(at({}))} onAdd={targets=>view&&void change(view,targets)} onUpdate={targets=>view&&void change(view,targets,true)}
   onRemove={stage&&view?.installedOn.length?()=>void remove(view):undefined}
   onNeedsPlan={goPlan} onReview={onReview} onPortfolio={()=>navigate({page:'portfolio',...(scope?{scope}:{})})} onHyperliquid={at=>navigate(settingsRoute('perp-markets',at))}
   onLimits={()=>navigate(settingsRoute('on-chain-limits',scope??view?.installedOn[0]??payer))}/>;
 }
 return <PackagesView views={views} failed={failed} onRetry={()=>setTick(t=>t+1)} tab={tab} onTab={setTab} rank={rank} details={details}
  busy={busy} notes={notes} noSafes={!scopes.length} onOpen={id=>navigate(at({packageId:id}))} onAdd={(v,targets)=>void change(v,targets)} onNeedsPlan={goPlan} onReview={onReview}/>;
}
