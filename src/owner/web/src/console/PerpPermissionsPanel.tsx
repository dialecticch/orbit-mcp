import { Trouble } from "../wizard/Trouble";
import { useEffect, useState } from "react";
import { consoleCall } from "../api";
import { NativePerpMarkets } from "./NativePerpMarkets";
import { OwnerPermissionUpdate } from "./OwnerPermissionUpdate";
import { HyperliquidSigner } from "./HyperliquidSigner";
import { HyperliquidTransfers } from "./HyperliquidTransfers";
import { HyperliquidAccountSettings } from "./HyperliquidAccountSettings";
import { CoreHypeTopUp } from "./CoreHypeTopUp";

export interface PerpStatus {
  market_binding_supported?: boolean;
  package_installed: boolean; can_review: boolean; chain: string; source_issue?: string | null;
  unsupported_market_positions: string[];
  markets: { position_id: string; label: string; asset: number }[];
  active: { markets?: { asset: number | null; label: string }[]; status: string; root?: string; market_position_ids: string[]; actions: { name: string; action: string; label: string; group: string; position_id: string }[] };
  /** The package's signer choice, in plain words, when it declares the step. */
  signer_step?: SignerStep;
  /** Where leverage is limited, in Orbit's words. */
  leverage?: string;
  /** The saved market list, which may wait for approval. */
  draft?: { skipped?: boolean; markets?: { market: { asset_id: number } }[] } | null;
}
export interface SignerStep { declared: boolean; without_signer: boolean; with: string; without: string }
export function marketComposition(status: PerpStatus, selected: string[]) {
  const available = new Set([...status.markets.map(m => m.position_id), ...status.active.market_position_ids]);
  if (!status.can_review || selected.some(id => !available.has(id)) || new Set(selected).size !== selected.length) throw new Error("Refresh supported markets before review.");
  // Add only new markets. Re-adding active positions could migrate their signed
  // parameters; preserving them delegates byte parity to the root composer.
  return {
    add_packages: [{ package_id: "dialectic/hyperliquid-perps", position_ids: selected.filter(id => !status.active.market_position_ids.includes(id)) }],
    remove_position_ids: status.active.market_position_ids.filter(id => !selected.includes(id)),
    exclusion_reasons: Object.fromEntries(status.active.market_position_ids.filter(id => !selected.includes(id)).map(id => [id, "Owner requested market removal in Manage"])),
    keep_existing: true,
  };
}
export function PerpActionRows({ status }: { status: PerpStatus | null }) {
  // With no package installed there are no permissions to read and the screen already says so with a way forward;
  // a refresh can never clear that structural condition, so no "active permissions unavailable" notice is added.
  if (status?.package_installed === false) return null;
  if (!status || status.active.status === "unknown") return <p>Active permissions unavailable. Refresh before editing.</p>;
  return <div className="permission-list">{["deposit", "withdraw", "trade"].map(group => {
    const actions = status.active.actions.filter(a => a.group === group);
    return <div className="permission-row" key={group}><span>{group === "deposit" ? "Deposit USDC" : group === "withdraw" ? "Withdraw USDC" : "Trade"}</span><span className="permission-caption">{actions.length ? "Enabled" : "Not enabled"}</span></div>;
  })}<details className="permission-details"><summary>Enabled actions</summary>{status.active.actions.map(a => <div className="permission-row" key={a.name}><span>{a.action.replace(/_/g, " ")}</span><span>{a.label}</span></div>)}{!status.active.actions.length && <p>No enabled actions.</p>}</details></div>;

}
export function PerpPermissionsPanel({ safe, onPackages, safeAddress, chainId, chainLabel, onPositions }: { safe: string; onPackages: () => void; safeAddress?: string; chainId?: number; chainLabel?: string; onPositions?: () => void }) {
  const [status, setStatus] = useState<PerpStatus | null>(null);
  const [selected, setSelected] = useState<string[]>([]);
  const [review, setReview] = useState(false);
  const [editing, setEditing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [topUp, setTopUp] = useState(false);
  function accept(s: PerpStatus) { setStatus(s); setSelected(s.active.market_position_ids); setReview(false); setEditing(false); }
  async function refresh() { accept(await consoleCall<PerpStatus>("get_perp_permissions", { safe })); }
  useEffect(() => { let alive = true; void consoleCall<PerpStatus>("get_perp_permissions", { safe }).then(s => { if (alive) accept(s); }).catch(e => { if (alive) setError(String(e)); }); return () => { alive = false; }; }, [safe]);
  const removed = status?.active.market_position_ids.filter(id => !selected.includes(id)) ?? [];
  const added = selected.filter(id => !status?.active.market_position_ids.includes(id));
  if (editing && status?.market_binding_supported && status.active.markets) return <section className="manage-permission-panel"><NativePerpMarkets key={`${safe}:${status.active.root}`} safe={safe} active={status.active.markets} baselineRoot={status.active.root!} initializeCash={status.active.actions.length === 0} stepChoice={status.signer_step} enabled={status.can_review} onActivated={refresh}/>{!status.can_review && <button className="wz-ghost" onClick={() => setEditing(false)}>Back</button>}</section>;
  if (topUp && safeAddress && chainId === 999) return <section className="manage-permission-panel" data-console-panel="hl-top-up-view"><CoreHypeTopUp safe={safe} safeAddress={safeAddress} chainId={chainId}/><button type="button" className="wz-ghost" onClick={() => setTopUp(false)}>Back to Perp markets</button></section>;
  return <section className="manage-permission-panel"><h2>Hyperliquid Perps</h2>
    {safeAddress && chainId === 999 && <HyperliquidSigner safe={safe} safeAddress={safeAddress} chainId={chainId} chainLabel={chainLabel}/>}
    {safeAddress && chainId === 999 && <HyperliquidTransfers safe={safe} safeAddress={safeAddress} chainId={chainId} onTopUp={() => setTopUp(true)}/>}
    {safeAddress && chainId === 999 && <HyperliquidAccountSettings safe={safe} safeAddress={safeAddress} chainId={chainId} onOpenPositions={onPositions} onRegisterSigner={() => { const el = document.querySelector('[data-console-panel="hl-signer"]'); if (el && "scrollIntoView" in el) (el as HTMLElement).scrollIntoView({ behavior: "smooth", block: "start" }); el?.querySelector<HTMLButtonElement>("button.wz-primary")?.click(); }}/>}
    <p className="permission-caption">Markets your agent may trade.</p><p className="small muted">USDC margin</p>
    {status?.package_installed === false && <><p>Install a package to begin.</p><button onClick={onPackages}>Find perps package</button></>}
    <PerpActionRows status={status} />
    {status?.active.status === "absent" && <p>Complete initial root setup before editing markets here.</p>}
    {status?.market_binding_supported && <><div className="permission-list">{status.active.markets?.map(m => <div className="permission-row" key={m.asset}><span>{m.label}</span></div>)}</div><button className="wz-primary" disabled={!status.can_review} onClick={() => setEditing(true)}>Edit markets</button></>}
    {status?.package_installed && !status.market_binding_supported && <section><h3>Markets</h3>
      {!status.markets.length && <p>No supported markets declared by the installed package.</p>}
      {status.markets.map(m => <label className="console-context" key={m.position_id}><input type="checkbox" checked={selected.includes(m.position_id)} disabled={!status.can_review || review} onChange={e => setSelected(ids => e.target.checked ? [...ids, m.position_id] : ids.filter(id => id !== m.position_id))} /><strong>{m.label}</strong><span>{status.active.market_position_ids.includes(m.position_id) ? "Active" : "Not enabled"}</span></label>)}
      {status.active.market_position_ids.filter(id => !status.markets.some(m => m.position_id === id)).map(id => <label className="console-context" key={id}><input type="checkbox" checked={selected.includes(id)} disabled={!status.can_review || review} onChange={e => setSelected(ids => e.target.checked ? [...ids, id] : ids.filter(x => x !== id))} /><span>Previously enabled position {id}</span></label>)}
      {status.source_issue && <Trouble sentence="Market details couldn’t be read."/>}
      {!!status.unsupported_market_positions.length && <Trouble sentence="Update the perps package to edit markets." primary={{label: "Open Packages", onClick: onPackages}}/>}
      {!review && <button disabled={!status.can_review || !added.length && !removed.length} onClick={() => setReview(true)}>Review market changes</button>}
      {review && <><p>Proposed changes · {added.length} added, {removed.length} removed. Funding and other permissions stay unchanged.</p>
        {[...added.map(id => ({ id, verb: "Add" })), ...removed.map(id => ({ id, verb: "Remove" }))].map(({ id, verb }) => <div className="console-context" key={id}><strong>{verb}</strong><span>{status.markets.find(m => m.position_id === id)?.label ?? id}</span></div>)}
        <button onClick={() => setReview(false)}>Back to markets</button></>}
    </section>}
    {error && <p role="alert">{error}</p>}
    <button className="wz-ghost" onClick={() => void refresh().then(() => setError(null)).catch(e => setError(String(e)))}>Refresh permissions</button>
    {!status?.market_binding_supported && <OwnerPermissionUpdate key={JSON.stringify(selected)} safe={safe} enabled={review && !!status?.can_review} composition={status?.can_review ? marketComposition(status, selected) : {}} onActivated={refresh} />}
  </section>;
}
