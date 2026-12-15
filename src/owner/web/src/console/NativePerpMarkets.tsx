import { useEffect, useState } from "react";
import { consoleCall } from "../api";
import { OwnerPermissionUpdate } from "./OwnerPermissionUpdate";
import type { SignerStep } from "./PerpPermissionsPanel";

export interface MarketRef { environment: string; dex: string; asset_id: number; name: string }
export interface Candidate { market: MarketRef; compatible: boolean; reason?: string; sz_decimals?: number }
interface Draft { revision: string; confirmed_revision?: string; without_signer?: boolean; markets: { market: MarketRef; sz_decimals: number; size_scale_factor: number }[] }
/** The signer choice is offered only where it changes the approval: the package declares the step and this is its first use. */
const choiceWords = (step: SignerStep, keep: boolean) => keep ? step.with : step.without;
const UNAVAILABLE = "Active market identity is unavailable. Refresh permissions before editing.";
type Search = { markets: Candidate[]; declared_dexes?: string[] | null };
/** The main venue's markets, then those of each other venue the package declares (named by the main venue's answer). */
export async function loadVenues(safe: string): Promise<Candidate[]> {
  const main = await consoleCall<Search>("search_perp_markets", { safe, dex: "", query: "" });
  if (!Array.isArray(main.declared_dexes)) throw new Error(UNAVAILABLE);
  const others = await Promise.all(main.declared_dexes.map(dex => consoleCall<Search>("search_perp_markets", { safe, dex, query: "" })));
  return [main, ...others].flatMap(r => r.markets);
}
export const offersSignerChoice = (step: SignerStep | undefined, initializeCash: boolean) => !!step?.declared && initializeCash;
/** Search, add and remove markets: the same list on the Rules page and in setup. */
export function MarketPicker({ candidates, selected, onSelected, loaded, disabled }: { candidates: Candidate[]; selected: MarketRef[]; onSelected: (rows: MarketRef[]) => void; loaded: boolean; disabled: boolean }) {
  const [query, setQuery] = useState("");
  const q = query.trim().toLowerCase();
  const results = candidates.filter(c => q && (c.market.name.toLowerCase().includes(q) || String(c.market.asset_id) === q)).slice(0, 30);
  return <>
    <label className="field"><span>Find a market</span><input className="wz-input" placeholder="Search symbol" value={query} disabled={!loaded || disabled} onChange={e => setQuery(e.target.value)} /></label>
    {q && !results.length && loaded && <p>No matching market.</p>}
    {results.map(c => <div className="permission-row" key={c.market.asset_id}><strong>{c.market.name}</strong>{c.reason && <span className="permission-caption">{c.reason}</span>}
      <button className="wz-ghost" disabled={disabled || !c.compatible || selected.some(m => m.asset_id === c.market.asset_id)} onClick={() => { onSelected([...selected, c.market]); setQuery(""); }}>Add {c.market.name}</button></div>)}
    <div className="permission-list" aria-label="Selected markets">{selected.map(m => <div className="permission-row" key={m.asset_id}><strong>{m.name}</strong><button className="wz-ghost" disabled={disabled} onClick={() => onSelected(selected.filter(r => r.asset_id !== m.asset_id))}>Remove {m.name}</button></div>)}</div>
    {!selected.length && loaded && <p className="permission-caption">No markets selected.</p>}
  </>;
}
/** Orbit's signer on the markets' first approval: on unless the owner leaves it out. */
export function SignerChoice({ step, keep, onKeep, disabled }: { step: SignerStep; keep: boolean; onKeep: (keep: boolean) => void; disabled: boolean }) {
  return <label className="wz-choice"><input type="checkbox" checked={keep} disabled={disabled} onChange={e => onKeep(e.target.checked)} /><span>{step.with}{!keep && <small>{step.without}</small>}</span></label>;
}
export function NativePerpMarkets({ safe, active, baselineRoot, initializeCash, stepChoice, enabled, onActivated }: {
  safe: string; baselineRoot: string; initializeCash: boolean; stepChoice?: SignerStep; active: { asset: number | null; label: string }[]; enabled: boolean; onActivated: () => Promise<void>;
}) {
  const [candidates, setCandidates] = useState<Candidate[]>([]);
  const [selected, setSelected] = useState<MarketRef[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  // Where leverage is limited, as the market review answer says it.
  const [leverage, setLeverage] = useState<string | null>(null);
  // With Orbit's signer by default.
  const choice = offersSignerChoice(stepChoice, initializeCash);
  const [keepStep, setKeepStep] = useState(!stepChoice?.without_signer);
  useEffect(() => {
    let alive = true;
    // Every venue the installed package declares is read, and an active market is matched by its asset id across them.
    // A venue list Orbit can't give, a venue that can't be read, or an active market found on none of them stops here:
    // the list is never saved with a guessed identity.
    void loadVenues(safe).then(markets => {
      if (!alive) return;
      const kept = active.map(m => markets.find(c => c.market.asset_id === m.asset)?.market);
      if (kept.some(m => !m)) throw new Error(UNAVAILABLE);
      setCandidates(markets);
      setSelected(kept as MarketRef[]);
      setLoaded(true);
    }).catch(e => { if (alive) setError(String(e)); });
    return () => { alive = false; };
  }, [safe, active]);
  // Saving is the whole step; the owner approves the list when they sign the update.
  async function run(action: "save" | "skip") {
    setBusy(true); setError(null);
    try {
      if (action === "skip") { await consoleCall("skip_perp_markets", { safe }); setDraft(null); await onActivated(); }
      else {
        const result = await consoleCall<{ draft: Draft; leverage?: string }>("save_perp_markets", { safe, markets: selected, baseline_root: baselineRoot, ...(choice ? { with_signer: keepStep } : {}) });
        setDraft(result.draft); setLeverage(typeof result.leverage === "string" ? result.leverage : null);
      }
    } catch (e) { setError(String(e)); }
    finally { setBusy(false); }
  }
  const added = draft?.markets.filter(m => !active.some(a => a.asset === m.market.asset_id)) ?? [];
  const removed = draft ? active.filter(a => !draft.markets.some(m => m.market.asset_id === a.asset)) : [];
  return <section aria-label="Verified market selection" className="permission-task">
    <h2>{draft ? "Review markets" : "Choose markets"}</h2>
    <p className="permission-caption">Hyperliquid · USDC margin</p>
    {!draft && <>
      <MarketPicker candidates={candidates} selected={selected} onSelected={setSelected} loaded={loaded} disabled={busy || !enabled} />
      {choice && stepChoice && <SignerChoice step={stepChoice} keep={keepStep} onKeep={setKeepStep} disabled={!enabled || busy} />}
      <button className="wz-primary" disabled={!enabled || !loaded || busy} onClick={() => void run("save")}>Review selected markets</button>
    </>}
    {draft && <>
      <div className="permission-list">{draft.markets.map(m => <div className="permission-row" key={m.market.asset_id}><strong>{m.market.name}</strong><span className="permission-caption">{added.some(a => a.market.asset_id === m.market.asset_id) ? "Add" : "Keep"}</span></div>)}
        {removed.map(m => <div className="permission-row" key={`remove-${m.asset}`}><strong>{m.label}</strong><span>Remove</span></div>)}
      </div>
      {!draft.markets.length && <p>Remove all market permissions.</p>}
      {initializeCash && <p className="permission-caption">Also enables USDC deposits and withdrawals.</p>}
      {choice && stepChoice && <p className="permission-caption">{choiceWords(stepChoice, !draft.without_signer)}</p>}
      {leverage && <p className="permission-caption">{leverage}</p>}
      <p className="permission-caption">You approve these changes before they take effect.</p>
      <OwnerPermissionUpdate key={draft.revision} safe={safe} enabled={enabled && !busy} composition={{ perp_market_revision: draft.revision, add_packages: [{ package_id: "dialectic/hyperliquid-perps" }], keep_existing: true }} onActivated={async () => { await onActivated(); setDraft(null); }} />
      <button className="wz-ghost" disabled={busy} onClick={() => setDraft(null)}>Back to edit</button>
    </>}
    {error && <p role="alert">{error}</p>}
    <details className="permission-details"><summary>Market details</summary>
      <dl className="detail-rows"><div><dt>Network</dt><dd>Hyperliquid mainnet</dd></div></dl>
      {(draft?.markets ?? selected.map(m => ({market:m,sz_decimals:candidates.find(c => c.market.asset_id === m.asset_id)?.sz_decimals}))).map(m => <dl className="detail-rows" key={m.market.asset_id}><div><dt>{m.market.name}</dt><dd>Asset {m.market.asset_id} · size decimals {m.sz_decimals ?? "unknown"}</dd></div></dl>)}
      <p>Other permissions are preserved. Changing markets does not place trades.</p>
    </details>
    {!draft && <button className="wz-ghost" disabled={busy || !enabled} onClick={() => void run("skip")}>Cancel changes</button>}
  </section>;
}
