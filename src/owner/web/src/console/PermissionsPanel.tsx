import {chainName} from './ChainIcon';
import type {CheckoutIntent} from './PendingChangesPanel';
import {requireFeatureScope} from './featureDraft';
import { useEffect, useState } from "react";
import { consoleCall } from "../api";
import { ActiveGasRows, GasTopUp, type GasStatus } from "../wizard/GasTopUp";
import { type AllowlistStatus } from "../wizard/Erc20Allowlist";
import { Trouble } from "../wizard/Trouble";

type InstalledAllowlistStatus = AllowlistStatus & { package_installed?: boolean };
export async function loadPermissionStatuses(chain: string,safe?:string,address?:string) {
  // Installation is local registry evidence. A remote catalog is unnecessary
  // for editing packages already installed, including delisted packages.
  const [gas, erc20] = await Promise.allSettled([
    consoleCall<GasStatus>("get_gas_top_up", { chain,...(safe?{safe}:{}) }).then(s=>{requireFeatureScope(s,chain,safe,address);return s;}),
    consoleCall<InstalledAllowlistStatus>("get_erc20_allowlist", { chain,...(safe?{safe}:{}) }).then(s=>{requireFeatureScope(s,chain,safe,address);return s;}),
  ]);
  return {
    gas: gas.status === "fulfilled" ? gas.value : null,
    erc20: erc20.status === "fulfilled" ? erc20.value : null,
    errors: [gas, erc20].flatMap((r, i) => r.status === "rejected"
      ? [`${i === 0 ? "Fee top-ups" : "Allowed transfers"} status unavailable: ${String(r.reason)}`] : []),
  };
}

/** A read list with one Edit. Saving in the editor adds the change to Pending changes in the same click; the checkout owns everything after that. */
export function PermissionsPanel({ safe, chain, safeAddress, onPackages, onStage, onOpenPending }: { onStage?:(intent:CheckoutIntent)=>Promise<void>; onOpenPending?:()=>void; safeAddress?:string; safe: string; chain: string; onPackages: () => void }) {
  const [gas, setGas] = useState<GasStatus | null>(null);
  const [editing, setEditing] = useState(false);
  const [loading, setLoading] = useState(true);
  const [tick, setTick] = useState(0);
  useEffect(() => {
    let alive = true;
    setGas(null); setEditing(false); setLoading(true);
    void loadPermissionStatuses(chain,safe,safeAddress).then(s => {
      if (alive) { setGas(s.gas); setLoading(false); }
    });
    return () => { alive = false; };
  }, [safe, chain, safeAddress, tick]);
  const stage = async (s: GasStatus) => {
    if (s.draft.skipped) { setEditing(false); return; }
    if (!onStage) throw new Error("Pending changes are unavailable here. Reload and try again.");
    await onStage({kind:'permission_root',gas_top_up_revision:s.draft.revision,erc20_allowlist_revision:null,package_ids:['dialectic/gas-top-up']});
  };
  if (editing) return <section className="manage-permission-panel"><GasTopUp compact status={gas} chain={chain} onChanged={setGas} onReviewed={stage} onOpenPending={onOpenPending} /></section>;
  const installed = gas?.package_installed;
  const unknown = !loading && (!gas || gas.active_permission?.status === "unknown");
  return <section className="manage-permission-panel"><h2>Fee top-ups</h2><p className="permission-caption">{chainName(chain)} · Approved wallets</p>
    {installed !== false && !unknown && <ActiveGasRows status={gas}/>}
    {loading && <p role="status">Checking installation…</p>}
    {!loading && installed === false && <Trouble sentence="Install the Gas Top Up package to set this up." primary={{label:"Find package",onClick:onPackages}}/>}
    {!loading && installed !== false && unknown && <Trouble sentence="Couldn’t read the approved list." primary={{label:"Refresh",onClick:()=>setTick(t=>t+1)}}/>}
    {!loading && installed === true && !unknown && <div className="wz-actions"><button className="wz-primary" onClick={() => setEditing(true)}>Edit</button></div>}
  </section>;
}
