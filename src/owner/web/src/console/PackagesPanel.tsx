import {PackageDetails} from './PackageDetails';
import { SetupCredential } from '../wizard/SetupCredential';
import type { LiveSetupContext } from '../wizard/setupIntegration';
import type { SafeScope } from './ownerNavigation';
import {chainName} from './ChainIcon';
import {packageGroups} from './packageGroups';
import {ScopedOperation} from './scopedOperation';
import { useEffect, useRef, useState } from "react";
import { consoleCall, refusalData, type BillingStatus } from "../api";
import { presentQuote } from "./subscriptionPayment";

import { packageAccess, type PendingInstall } from './packageAccess';
import type {PackageAccess} from './packageAccess';

// Packages: the catalog (`list_packages`), one manifest (`get_package`), and install (`install_package`) with the
// audit gate's own refusals: a package with hard audit findings is refused, the findings are shown verbatim, and
// `accept_issues` is never sent by this screen. Nothing here composes a root or signs anything: an installed package
// is a recorded intent until compose_root and the owner's signature.
export interface PackageRow {
  package_id: string;
  version: string;
  name: string;
  description?: string|null;
  strategy_type?: string;
  asset_universe?: string[];
  chains?: number[];
  tier?: string;
  curator: { id: string; pubkey: string };
  content_only: boolean;
  access_min_tier?: string | null;
  requires_paid_entitlement?: boolean;
  installed_on: string[];
  update_available: boolean;
}

export interface PackageList {
  catalog: string | null;
  packages: PackageRow[];
  rejected: unknown[];
  unpinned_curators: unknown[];
  note: string;
}

export function PackagesPanel({ safe, chainId, onSubscribe, returningPackage, returningPackageId, navigation, onStagePackage, scope }: { scope?: SafeScope; onStagePackage?:(packageId:string)=>Promise<void>; safe: string | null; chainId?: number; onSubscribe?: (intent: PendingInstall) => void; returningPackage?: string; returningPackageId?:string; navigation?:{query:string;filter:string;onChange:(query:string,filter:string)=>void} }) {
  const [lastInstalled,setLastInstalled] = useState<{safe:string;name:string;receipt:unknown}|null>(null);
  const [localQuery, setLocalQuery] = useState("");
  const query=navigation?.query??localQuery;
  const setQuery=(value:string)=>navigation?navigation.onChange(value,navigation.filter):setLocalQuery(value);
  const [localFilter, setLocalFilter] = useState("all");
  const filter=navigation?.filter??localFilter;
  const setFilter=(value:string)=>navigation?navigation.onChange(navigation.query,value):setLocalFilter(value);
  const [list, setList] = useState<PackageList | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [tick, setTick] = useState(0);
  const [checking, setChecking] = useState(false);
  const [checkedAt, setCheckedAt] = useState<string | null>(null);
  // Paid packages show the price on their button. One billing read and one display quote per Safe; failures just leave "Subscribe".
  const [billing, setBilling] = useState<BillingStatus | null>(null);
  const [prices, setPrices] = useState<Record<string, string>>({});
  useEffect(() => {
    let alive = true; setBilling(null); setPrices({});
    if (!safe || !list) return;
    const tiers = [...new Set(list.packages.filter(p => p.requires_paid_entitlement === true).map(p => p.access_min_tier || "basic"))];
    if (!tiers.length) return;
    consoleCall<BillingStatus>("get_billing_status", { safe }).then(b => { if (alive && b?.safe === safe) setBilling(b); }).catch(() => {});
    // Prices come from one display quote (no tier), which never stages a review over one already confirmed.
    presentQuote(safe).then(q => {
      if (!alive) return;
      for (const tier of tiers) {
        const row = q?.packages?.find(x => x.tier === tier); if (!row) continue;
        setPrices(old => ({ ...old, [tier]: `Subscribe · ${row.price_human} ${row.token_symbol} / ${row.period_s >= 86400 ? `${row.period_s / 86400} days` : `${row.period_s / 60} min`}` }));
      }
    }).catch(() => {});
    return () => { alive = false; };
  }, [safe, list]);

  useEffect(() => {
    let alive = true;
    setChecking(true); setList(null); setError(null); setCheckedAt(null);
    consoleCall<PackageList>("list_packages", chainId ? { chain: chainId } : {})
      .then((l) => alive && (setList(l), setError(null), setCheckedAt(new Date().toLocaleTimeString())))
      .catch((e) => alive && setError((e as Error).message))
      .finally(() => alive && setChecking(false));
    return () => {
      alive = false;
    };
  }, [tick, safe, chainId]);

  return (
    <section data-console-panel="packages">
      <h2>Packages</h2>
      {lastInstalled?.safe===safe&&<p className="small" role="status">{lastInstalled.name} installed. Add it to Pending changes so you can approve its permissions.</p>}
      {returningPackage && <p className="small" role="status">Add {returningPackage} to pending changes to check current access and continue.</p>}
      <button disabled={checking} onClick={() => setTick((t) => t + 1)}>{checking ? "Checking catalog…" : "Refresh catalog"}</button>
      <p className="muted small" role="status">{error ? (checkedAt ? "Couldn’t refresh; showing the last list." : "The catalog couldn’t be read. Refresh to try again.") : checkedAt ? `Updated ${checkedAt}` : "Reading the catalog…"}</p>

      {list && <p className="muted small">Installed packages start working after you approve their permissions in Pending changes.</p>}
      {list && (
        <>
          <p className="muted small">
            {list.packages.length} {list.packages.length===1?'package':'packages'}
            {list.rejected.length > 0 && <> · {list.rejected.length} rejected (signature)</>}
          </p>
          <label className="field"><span>Find a package</span><input className="mono" maxLength={160} value={query} onChange={e => setQuery(e.target.value)} placeholder="Name, asset, or curator" /></label>
          <label className="field"><span>Show</span><select value={filter} onChange={e => setFilter(e.target.value)}><option value="all">All packages</option><option value="paid">Paid packages</option><option value="installed">Installed on this wallet</option><option value="updates">Updates available</option></select></label>
          {packageGroups(list.packages,safe,query,filter,returningPackageId).map(group=><section key={group.id} aria-label={`${group.label} packages`}><h3>{group.label}</h3>{group.packages.map((p) => (
            <div key={`${safe}:${p.package_id}`} className={p.package_id===returningPackageId?"op-returned-package":""}><PackageCard key={`${safe}:${p.package_id}`} p={p} safe={safe} chainId={chainId} scope={scope} onSubscribe={onSubscribe} access={safe&&p.requires_paid_entitlement===true?packageAccess(billing,safe,p.curator.id,p.access_min_tier||'basic'):undefined} subscribeLabel={prices[p.access_min_tier||'basic']??'Subscribe'} onStagePackage={onStagePackage} unavailable={checking || (chainId !== undefined && !!p.chains?.length && !p.chains.includes(chainId))} onChanged={receipt => {if(safe)setLastInstalled({safe,name:p.name,receipt});setTick(t=>t+1);}} /></div>
          ))}</section>)}

        </>
      )}
    </section>
  );
}

export function PackageCard({ p, safe, chainId, onSubscribe, onChanged, unavailable = false, onStagePackage, scope, access, subscribeLabel }: { scope?: SafeScope; onStagePackage?:(packageId:string)=>Promise<void>; p: PackageRow; safe: string | null; chainId?: number; onSubscribe?: (intent: PendingInstall) => void; onChanged: (receipt?:unknown) => void; unavailable?: boolean; access?: PackageAccess; subscribeLabel?: string }) {
  const [detail, setDetail] = useState<unknown | null>(null);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ ok: boolean; body: unknown } | null>(null);
  const [accessOpen, setAccessOpen] = useState(false);
  const installedHere = safe != null && p.installed_on.includes(safe);
  const operation=useRef(new ScopedOperation()).current;
  operation.select(`${safe}:${chainId}:${p.package_id}:${p.version}`);
  useEffect(()=>()=>operation.invalidate(),[operation]);

  const show = async () => {
    setMsg(null);
    try {
      setDetail(await consoleCall("get_package", { package_id: p.package_id }));
    } catch (e) {
      setMsg({ ok: false, body: (e as Error).message });
    }
  };
  const install = async () => {
    if (!safe || unavailable) return;
    const ticket=operation.begin();if(!ticket)return;
    setBusy(true);
    setMsg(null);
    try {
      const outcome=await installPackage({p,safe,chainId,onSubscribe,onStagePackage,valid:()=>operation.valid(ticket)});
      if(outcome.kind==='done'){setMsg({ ok: true, body: outcome.receipt });onChanged(outcome.receipt);}
      else if(outcome.kind==='failed'&&operation.valid(ticket))setMsg({ ok: false, body: outcome.trouble });
    } finally {
      if(operation.finish(ticket))setBusy(false);
    }
  };

  return (
    <div className="card" data-package={p.package_id}>
      <div className="pr-head">
        <strong>
          {p.name}
        </strong>
        {(installedHere||p.installed_on.length>0)&&<span className="pill">{installedHere ? "Installed" : `Installed on ${p.installed_on.map(chainName).join(", ")}`}</span>}
      </div>
      {p.description&&<p>{p.description}</p>}
      <div className="muted small">
        {(p.chains??[]).map(chainName).join(' · ')||'Network unavailable'}
        {' '}<span className="pill">{p.requires_paid_entitlement === true ? `${(p.access_min_tier || "basic").replace(/^./,c=>c.toUpperCase())} plan` : "Free"}</span>
        {p.update_available&&<> · Update available</>}
      </div>
      <div className="actions">
        <button onClick={show}>Details</button>
        <button className="primary" disabled={busy || unavailable || !safe || (installedHere && !p.update_available && !onStagePackage)} onClick={install}>
          {onStagePackage?"Add to pending changes":safe ? installedHere && p.update_available ? "Update" : access === "unpaid" && onSubscribe ? (subscribeLabel ?? "Subscribe") : "Install" : "Install (select a wallet first)"}
        </button>

      </div>
      {/* With staging wired, the install already reached Pending changes, so the card says what is now true rather than asking for a step the click just took. */}
      {msg && (msg.ok ? <div className="ok"><p>{onStagePackage?'Waiting for you. Its permissions are in Pending changes for one approval.':'Installed. Add it to Pending changes so you can approve its permissions.'}</p></div>
        : <div className="card" data-install-trouble={(msg.body as {code?:string}).code??'failed'}><h4>{(msg.body as {headline:string}).headline}</h4><p>{(msg.body as {sentence:string}).sentence}</p>
          {(msg.body as {code?:string}).code==='credential_setup_required'&&scope&&chainId&&<button className="primary" onClick={()=>setAccessOpen(true)}>Set up package access</button>}
          {/belongs to another (Safe|wallet)/.test((msg.body as {raw:string}).raw)&&onSubscribe&&scope&&<button className="primary" onClick={()=>onSubscribe({safe:scope.safe,chainId:scope.chainId,packageId:p.package_id,name:p.name,curator:p.curator.id,tier:(p.access_min_tier||'basic')})}>Subscribe with this wallet</button>}
          {/* The page that can answer the question, not a bare refresh. */}
          {((msg.body as {code?:string}).code==='plan_unreadable'||(msg.body as {code?:string}).code==='plan_required')&&onSubscribe&&scope&&chainId
           ?<button className="primary" onClick={()=>onSubscribe({safe:scope.safe,chainId,packageId:p.package_id,name:p.name,curator:p.curator.id,tier:(p.access_min_tier||'basic')})}>Choose a plan</button>
           :/could not|unavailable|unknown/i.test((msg.body as {raw:string}).raw)&&<button className="primary" onClick={()=>onChanged()}>Refresh</button>}
          </div>)}
      {accessOpen&&scope&&chainId&&<SetupCredential context={{chain:scope.chain,chainId,destination:scope}} live={{checkRequestStatus:async()=>{setAccessOpen(false);setMsg(null);onChanged();}} as unknown as LiveSetupContext}/>}
      {detail != null && (
        <details className="advanced" open>
          <summary>Package details</summary>
          <PackageDetails value={detail} chainId={chainId}/>
        </details>
      )}
    </div>
  );
}

/** What one install attempt came to. `subscribe`: the plan comes first and
 * `onSubscribe` was called; `stale`: the page moved on and nothing is shown. */
export type InstallOutcome={kind:'done';receipt:unknown}|{kind:'subscribe'}|{kind:'stale'}|{kind:'failed';trouble:InstallTrouble};
export interface InstallTrouble {headline:string;sentence:string;raw:string;code?:string}
/** The catalog's Add for one Safe: the plan check, `install_package` (local)
 * and, when wired, staging the permissions change into Pending changes.
 * The audit gate's own refusals are kept; `accept_issues` is never sent. */
export async function installPackage({p,safe,chainId,onSubscribe,onStagePackage,valid=()=>true}:{p:PackageRow;safe:string;chainId?:number;onSubscribe?:(intent:PendingInstall)=>void;onStagePackage?:(packageId:string)=>Promise<void>;valid?:()=>boolean}):Promise<InstallOutcome> {
    const input: Record<string, unknown> = { safe, package_id: p.package_id };
    let installed=false;
    try {
      if (p.requires_paid_entitlement === true) {
        const tier = p.access_min_tier || 'basic';
        const status = await consoleCall<BillingStatus>('get_billing_status', {safe});
        if(!valid())return {kind:'stale'};
        const access = packageAccess(status, safe, p.curator.id, tier);
        if (access !== 'entitled') {
          if (access === 'unpaid' && chainId && onSubscribe) {
            onSubscribe({safe,chainId,packageId:p.package_id,name:p.name,curator:p.curator.id,tier});
            return {kind:'subscribe'};
          }
          // `packageAccess` answers `unknown` unless the billing account reports a verified, Safe-bound entitlement. An
          // unknown plan is a read that did not answer, not a refusal: it gets the shared sentence and a way to the page that
          // can answer it.
          const failure=new Error(access === 'mismatch' ? 'This plan belongs to another wallet. Check your plan on Billing.' : access === 'unpaid' ? `This package needs the ${tier==='pro'?'Pro':tier==='basic'?'Basic':tier} plan. Choose a plan, then come back here.` : 'Your plan couldn’t be checked just now. Try again in a moment.') as Error&{data?:{code?:string}};
          failure.data={code:access==='unknown'?'plan_unreadable':access==='mismatch'?'plan_other_safe':'plan_required'};
          throw failure;
        }
      }
      if(!valid())return {kind:'stale'};
      const r = await consoleCall("install_package", input);
      installed=true;
      if(!valid())return {kind:'stale'};
      if(onStagePackage){await onStagePackage(p.package_id);if(!valid())return {kind:'stale'};}
      return {kind:'done',receipt:r};
    } catch (e) {
      if(!valid())return {kind:'stale'};
      return {kind:'failed',trouble:installTrouble(e,p,installed&&!!onStagePackage)};
    }
}
/** The headline and next step for a failed install, from the typed code first. */
export function installTrouble(e:unknown,p:Pick<PackageRow,'access_min_tier'>,installedNotStaged=false):InstallTrouble {
      // consoleCall puts the server's answer on e.body, the page's own plan check on e.data: read both.
      const typed=refusalData(e)?.code;
      const raw=(e as Error).message;
      const sentence=/audit refused/i.test(raw)?'Ask your agent to review the package’s safety findings before continuing.':typed==='credential_setup_required'?'A one-time credential unlocks package data. It’s set up on Base.':typed==='chain_retired'?raw:typed==='plan_unreadable'?'Refresh Subscription, then try again.':typed==='plan_required'?`Review a plan on your Subscription page, then come back here.`:/belongs to another (Safe|wallet)/.test(raw)?'Choose that wallet in Manage, or subscribe with this one.':/unavailable|could not|unknown/i.test(raw)?'Nothing was charged. Refresh and try again.':'Nothing was installed. Try again in a moment.';
      const headline=/audit refused/i.test(raw)?'Package safety check did not pass.':typed==='credential_setup_required'?'Package access isn’t set up for this wallet.':typed==='chain_retired'?'Not available on this network.':typed==='plan_unreadable'?'Your plan couldn’t be checked.':typed==='plan_required'?`Needs the ${(p.access_min_tier||'basic').replace(/^./,c=>c.toUpperCase())} plan.`:/belongs to another (Safe|wallet)/.test(raw)?'This subscription belongs to another wallet.':/unavailable|could not|unknown/i.test(raw)?'Your plan couldn’t be checked.':'The package could not be installed.';
      return {headline: installedNotStaged?'Installed, but not added to pending changes.':headline, sentence, raw, code: typed};
}
