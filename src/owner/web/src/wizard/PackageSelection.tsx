import { useEffect, useState } from "react";
import { consoleCall } from "../api";
import { OWNER_PACKAGE_NAMES as NAMES } from "../console/packageGroups";
const PURPOSES: Record<string,string> = {
  "dialectic/starter-kit":"The basics your agent needs to look after your Orbit wallet.",
  "dialectic/basic-ops-subscribe":"Lets you pay for Orbit subscriptions from your Orbit wallet.",
  "dialectic/orbit-free":"USD, ETH, BTC and tokenized stock vaults, with price feeds for the main tokens, and claiming rewards.",
  // No network's unit is assumed (HYPE on HyperEVM).
  "dialectic/gas-top-up":"Lets Orbit send small, fixed amounts for network fees to wallets you choose.",
  "dialectic/erc20-transfers":"Lets Orbit send tokens to wallets you choose.",
  "dialectic/tokenized-stocks":"Price feeds for tokenized stocks.",
  "dialectic/hyperliquid-perps":"Lets your agent trade the Hyperliquid perpetual markets you choose, within your limits.",
};
/** Onboarding names a package by what it is to a new owner; the catalog keeps its own name elsewhere. */
const SETUP_NAMES: Record<string,string> = { "dialectic/orbit-free": "Orbit Starter Package" };
/** The order a new owner reads them in: the strategy first, then the two wallet utilities, transfers last. */
const SETUP_ORDER = ["dialectic/orbit-free", "dialectic/gas-top-up", "dialectic/erc20-transfers"];
/** The name and one plain line a new owner reads for a package, here and on the approval summary. */
/** A package Orbit gives no name for reads as its id's last part in words ("tokenized-stocks" → "Tokenized Stocks"),
 *  never the raw id. */
const idWords = (id: string) => (id.split("/").pop() ?? id).split(/[-_]+/).filter(Boolean).map(w => w[0].toUpperCase() + w.slice(1)).join(" ");
// A fallback that is itself an id ("dialectic/…") is never shown; its words are.
export const setupPackageName = (id: string, fallback?: string) => SETUP_NAMES[id] || NAMES[id] || (fallback && !fallback.includes("/") ? fallback : "") || idWords(id);
export const setupPackageLine = (id: string): string | null => PURPOSES[id] ?? null;
export const setupPackageOrder = (ids: readonly string[]) => [...ids].sort((a, b) => setupRank(a) - setupRank(b));
const setupRank = (id: string) => { const i = SETUP_ORDER.indexOf(id); return i < 0 ? SETUP_ORDER.length : i; };
/** The onboarding lede; the wizard renders it once above the rows. */
export const STARTER_PACKAGES_LEDE = "Turn off any your agent shouldn’t use; paid strategies come later, from Packages.";
/** Shown once the catalog has answered and a stored or planned choice had to go. */
export function removedPackagesLine(chain: string): string {
  const name: Record<string,string> = {base:"Base",mainnet:"Ethereum",ethereum:"Ethereum",eth:"Ethereum",hyperevm:"HyperEVM",op:"Optimism",optimism:"Optimism"};
  return `A package you chose earlier is no longer available on ${name[chain] ?? chain} and was removed.`;
}
export interface AvailablePackage { id: string; name: string; minTier: string | null }
/** Onboarding offers the packages whose signed manifest declares the free tier; nothing else, no hard-coded list. */
/** The source wallet's optional packages that the new network's catalog offers. Without a catalog answer nothing is dropped;
 *  Orbit checks the choice itself. */
export function copiedForChain(copied: readonly string[], required: readonly string[], catalog: readonly { package_id: string; chains: number[] }[] | null, chainId: number): string[] {
  const optional = copied.filter(id => !required.includes(id));
  if (!catalog) return optional;
  const here = new Set(catalog.filter(p => p.chains.includes(chainId)).map(p => p.package_id));
  return optional.filter(id => here.has(id));
}
/** Orbit refused one package as missing on this network: the choice without it, or null for any other refusal. */
export function withoutUnavailable(optional: readonly string[], e: unknown): string[] | null {
  const data = (e as { data?: { code?: string; package_id?: string } } | null)?.data;
  return data?.code === "package_unavailable_on_network" && data.package_id ? optional.filter(id => id !== data.package_id) : null;
}
/** The tiers in order; a code that includes a tier includes the ones below it. Only tiers a signed manifest declares. */
const TIERS = ["free", "basic", "pro"];
/** First setup offers the free tier, plus the paid tiers the stored access code includes (as Orbit reports
 *  the code's perk); an undeclared or unknown tier is never offered. */
export function onboardingOffer(available: readonly AvailablePackage[], includedTier?: string | null): string[] {
  const top = Math.max(0, TIERS.indexOf(includedTier ?? "free"));
  return available.filter(p => p.minTier !== null && TIERS.includes(p.minTier) && TIERS.indexOf(p.minTier) <= top).map(p => p.id);
}
export function showPackageSelection(scope: string, requestedScope: string | null, accepted: string | null, credentialSaved: boolean): boolean {
  return credentialSaved && (requestedScope === scope || !accepted);
}
export function selectedPackages(selected: string[], required: readonly string[]): string[] {
  return [...new Set([...required, ...selected])];
}
export function readPackageSelection(chain: string): string[] {
  try { const v=JSON.parse(sessionStorage.getItem(`makina-packages:${chain}`) ?? "[]");return Array.isArray(v)?v.filter((id): id is string=>typeof id==="string"):[]; } catch { return []; }
}
/** True once a choice (the user's or a default) has been made in this browser for this chain. */
export function hasPackageSelection(chain: string): boolean {
  try { return sessionStorage.getItem(`makina-packages:${chain}`) !== null; } catch { return false; }
}
/** Every offered package starts selected, except token transfers, which the owner opts into knowingly. */
export const OPT_IN_PACKAGES = ["dialectic/erc20-transfers"];
/** Shown under token transfers while it is selected. */
export const ERC20_WARNING = "This allows Orbit to transfer USDC from your Orbit wallet to the recipient wallet you choose.";
export function persistPackageSelection(chain: string, optional: string[]): void {
  try { sessionStorage.setItem(`makina-packages:${chain}`,JSON.stringify([...new Set(optional)])); } catch { /* server records the final selection */ }
}
export function PackageSelection({chain, required, selected, onSelected, onAvailability, onLoadFailed, showAll=false, selectByDefault=false, onDefaulted, includedTier=null, chosenElsewhere=[], defaults}: {
  /** With selectByDefault, start from these (the source wallet's packages when adding a network) instead of
   *  everything offered; only those offered and available here are picked. */ defaults?:readonly string[];
  /** The paid tier the stored access code includes, as Orbit reports it; null when none or unknown. */ includedTier?:string|null;
  /** Packages Orbit already recorded for this setup (chosen with the agent); kept and offered, never dropped. */ chosenElsewhere?:readonly string[];/** The defaults picked on a first visit, reported once. */onDefaulted?:(optional:string[])=>void;chain:string;required?:string[];selected:string[];onSelected:(s:string[])=>void;onAvailability:(ready:boolean)=>void;onLoadFailed?:(failed:boolean)=>void;showAll?:boolean;selectByDefault?:boolean}) {
  const [available,setAvailable]=useState<AvailablePackage[]>([]);
  const [error,setError]=useState<string|null>(null);
  const [loaded,setLoaded]=useState(false);
  const [retry,setRetry]=useState(0);
  const [removed,setRemoved]=useState<string[]>([]);
  useEffect(()=>{
    let alive=true; setLoaded(false); setError(null); setAvailable([]); setRemoved([]);
    const chainId:Record<string,number>={mainnet:1,ethereum:1,eth:1,base:8453,op:10,optimism:10,hyperevm:999};
    if(!chainId[chain]){setError("Package availability for this chain is unknown.");setLoaded(true);return;}
    void consoleCall<{packages:{package_id:string;name?:string;chains:number[];access_min_tier?:string|null}[];unpinned_curators:string[]}>("list_packages",{chain:chainId[chain]})
      .then(r=>{if(alive){setAvailable(r.packages.filter(p=>p.chains.includes(chainId[chain])&&!r.unpinned_curators?.some(w=>w.startsWith(p.package_id+" "))).map(p=>({id:p.package_id,name:p.name||NAMES[p.package_id]||p.package_id,minTier:p.access_min_tier??null})));setLoaded(true);}})
      .catch(e=>{if(alive){setError(String(e));setLoaded(true);}});
    return()=>{alive=false;};
  },[chain,retry]);
  const availableIds=available.map(p=>p.id);
  // What this step may offer: everything signed for the chain when the caller
  // asks for it (Manage), otherwise the required set plus the free tier.
  const kept=chosenElsewhere.filter(id=>availableIds.includes(id));
  const offered=required===undefined?[]:[...new Set([...required,...(showAll?availableIds:onboardingOffer(available,includedTier)),...kept])];
  const elsewhere=(id:string)=>kept.includes(id)&&!onboardingOffer(available,includedTier).includes(id);
  const offeredKey=offered.join("|");
  // A selection carried over from storage or an earlier plan may name a
  // package this step no longer offers (a paid one, or one that left the
  // chain); it is dropped once the catalog has answered, never silently kept.
  useEffect(()=>{
    if(!loaded||error||required===undefined)return;
    const kept=selected.filter(id=>offered.includes(id));
    if(kept.length!==selected.length){setRemoved(r=>[...new Set([...r,...selected.filter(id=>!offered.includes(id))])]);onSelected(kept);}
  },[loaded,error,required,selected,offeredKey,onSelected]);
  // First visit: select everything offered and available, except the opt-in packages. Applied once, then it's the owner's.
  const [defaulted,setDefaulted]=useState(false);
  useEffect(()=>{
    if(!selectByDefault||defaulted||!loaded||error||required===undefined)return;
    setDefaulted(true);
    const picked=defaults
      ?offered.filter(id=>defaults.includes(id)&&!required.includes(id)&&availableIds.includes(id))
      :offered.filter(id=>!required.includes(id)&&availableIds.includes(id)&&!OPT_IN_PACKAGES.includes(id));
    onSelected(picked);onDefaulted?.(picked);
  },[selectByDefault,defaulted,loaded,error,required,offeredKey,onSelected]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(()=>{onLoadFailed?.(loaded&&!!error);},[loaded,error,onLoadFailed]);
  useEffect(()=>{onAvailability(required!==undefined&&loaded&&!error&&selectedPackages(selected,required).every(id=>offered.includes(id)&&availableIds.includes(id)));},[available,loaded,error,selected,required,onAvailability,offeredKey]);
  if(required===undefined)return <p role="status">Checking required packages…</p>;
  const rows=(showAll?[...new Set([...offered,...selected])]:offered).slice().sort((a,b)=>setupRank(a)-setupRank(b));
  const row=(id:string)=>{
    const fixed=required.includes(id), ready=availableIds.includes(id), checked=fixed||selected.includes(id);
    const name=setupPackageName(id,available.find(p=>p.id===id)?.name);
    const note=loaded&&!error&&!ready?" Unavailable on this chain.":error?" Availability could not be checked.":"";
    // A required package is a fact, not a choice: a check mark and "Included".
    if(fixed)return null; // Said once, in the "Always included" line below the choices.
    return <label className="wz-choice" key={id}><input type="checkbox" checked={checked} disabled={!loaded||(!ready&&!checked)} onChange={e=>onSelected(e.target.checked?[...selected,id]:selected.filter(x=>x!==id))}/><span>{name}{(PURPOSES[id]||note||elsewhere(id))&&<small>{PURPOSES[id]??""}{note}{elsewhere(id)?`${PURPOSES[id]?" ":""}Chosen with your agent.`:""}</small>}{checked&&OPT_IN_PACKAGES.includes(id)&&<small className="wz-choice-warning" role="note">{ERC20_WARNING}</small>}</span></label>;
  };
  const always=rows.filter(id=>required.includes(id)).map(id=>NAMES[id]||setupPackageName(id,available.find(p=>p.id===id)?.name));
  return <div className="wz-package-selection">
    {rows.map(row)}
    {always.length>0&&<p className="wz-small wz-muted" data-included>Always included: {always.join(", ")}.</p>}
    {!loaded&&<p role="status">Checking available packages…</p>}
    {error&&<><p className="wz-lede" role="alert">Package details could not be loaded.</p><button type="button" className="wz-primary" onClick={()=>setRetry(n=>n+1)}>Try again</button></>}
    {!!removed.length&&loaded&&!error&&<p className="wz-small" role="status">{removedPackagesLine(chain)}</p>}
    {showAll&&loaded&&!error&&available.length===0&&<p role="status">No signed packages are available for this network and credential.</p>}
    {loaded&&!error&&selectedPackages(selected,required).some(id=>!availableIds.includes(id))&&<p role="alert">A selected package is unavailable for this chain. Review the selection before continuing.</p>}
  </div>;
}
