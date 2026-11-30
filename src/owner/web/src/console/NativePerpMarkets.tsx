import { useEffect, useState } from "react";
import { consoleCall } from "../api";
import { OwnerPermissionUpdate } from "./OwnerPermissionUpdate";
import type { SignerStep } from "./PerpPermissionsPanel";

export interface MarketRef { environment: string; dex: string; asset_id: number; name: string }
interface Candidate { market: MarketRef; compatible: boolean; reason?: string; sz_decimals?: number }
interface Draft { revision: string; confirmed_revision?: string; without_signer?: boolean; markets: { market: MarketRef; sz_decimals: number; size_scale_factor: number }[] }
/** The signer choice is offered only where it changes the approval: the package declares the step and this is its first use. */
const choiceWords = (step: SignerStep, keep: boolean) => keep ? step.with : step.without;
export const offersSignerChoice = (step: SignerStep | undefined, initializeCash: boolean) => !!step?.declared && initializeCash;
export function NativePerpMarkets({ safe, active, baselineRoot, initializeCash, stepChoice, enabled, onActivated }: {
  safe: string; baselineRoot: string; initializeCash: boolean; stepChoice?: SignerStep; active: { asset: number | null; label: string }[]; enabled: boolean; onActivated: () => Promise<void>;
}) {
  const [candidates, setCandidates] = useState<Candidate[]>([]);
  const [selected, setSelected] = useState<MarketRef[]>([]);
  const [query, setQuery] = useState("");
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
    void consoleCall<{ markets: Candidate[] }>("search_perp_markets", { safe, dex: "", query: "" }).then(result => {
      if (!alive) return;
      if (active.some(m => m.asset === null)) throw new Error("Active market identity is unavailable. Refresh permissions before editing.");
      setCandidates(result.markets);
      setSelected(active.map(m => result.markets.find(c => c.market.asset_id === m.asset)?.market ?? { environment: "mainnet", dex: "", asset_id: m.asset!, name: m.label }));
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
  const q = query.trim().toLowerCase();
  const results = candidates.filter(c => q && (c.market.name.toLowerCase().includes(q) || String(c.market.asset_id) === q)).slice(0, 30);
  const added = draft?.markets.filter(m => !active.some(a => a.asset === m.market.asset_id)) ?? [];
  const removed = draft ? active.filter(a => !draft.markets.some(m => m.market.asset_id === a.asset)) : [];
  return <section aria-label="Verified market selection" className="permission-task">
    <h2>{draft ? "Review markets" : "Choose markets"}</h2>
    <p className="permission-caption">Hyperliquid · USDC margin</p>
    {!draft && <>
      <label className="field"><span>Find a market</span><input className="wz-input" placeholder="Search symbol" value={query} disabled={!loaded || busy || !enabled} onChange={e => setQuery(e.target.value)} /></label>
      {q && !results.length && loaded && <p>No matching market.</p>}
      {results.map(c => <div className="permission-row" key={c.market.asset_id}><strong>{c.market.name}</strong>{c.reason && <span className="permission-caption">{c.reason}</span>}
        <button className="wz-ghost" disabled={!enabled || busy || !c.compatible || selected.some(m => m.asset_id === c.market.asset_id)} onClick={() => { setSelected(rows => [...rows, c.market]); setQuery(""); }}>Add {c.market.name}</button></div>)}
      <div className="permission-list" aria-label="Selected markets">{selected.map(m => <div className="permission-row" key={m.asset_id}><strong>{m.name}</strong><button className="wz-ghost" disabled={!enabled || busy} onClick={() => setSelected(rows => rows.filter(r => r.asset_id !== m.asset_id))}>Remove {m.name}</button></div>)}</div>
      {!selected.length && loaded && <p className="permission-caption">No markets selected.</p>}
      {choice && stepChoice && <label className="wz-choice"><input type="checkbox" checked={keepStep} disabled={!enabled || busy} onChange={e => setKeepStep(e.target.checked)} /><span>{stepChoice.with}{!keepStep && <small>{stepChoice.without}</small>}</span></label>}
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
      <dl className="detail-rows"><div><dt>Network</dt><dd>Hyperliquid mainnet</dd></div><div><dt>Market type</dt><dd>Native DEX 0 · cross margin</dd></div></dl>
      <p>Builder DEX markets are not supported.</p>
      {(draft?.markets ?? selected.map(m => ({market:m,sz_decimals:candidates.find(c => c.market.asset_id === m.asset_id)?.sz_decimals}))).map(m => <dl className="detail-rows" key={m.market.asset_id}><div><dt>{m.market.name}</dt><dd>Asset {m.market.asset_id} · size decimals {m.sz_decimals ?? "unknown"}</dd></div></dl>)}
      <p>Other permissions are preserved. Changing markets does not place trades.</p>
    </details>
    {!draft && <button className="wz-ghost" disabled={busy || !enabled} onClick={() => void run("skip")}>Cancel changes</button>}
  </section>;
}
