import {Address} from '../wizard/Address';
import {chainName} from './ChainIcon';
import type {CheckoutIntent} from './PendingChangesPanel';
import {requireFeatureScope} from './featureDraft';
import { useEffect, useState } from "react";
import { consoleCall } from "../api";
import { Erc20Allowlist, tokenLabel, TokenLookalike, type AllowlistStatus } from "../wizard/Erc20Allowlist";
import { Trouble } from "../wizard/Trouble";

type Status = AllowlistStatus & { package_installed: boolean; composition_supported: boolean };
export function ActiveTransferRows({ status }: { status: AllowlistStatus | null }) {
  if (!status || status.active.status === "unknown") return <p>Active permissions unavailable. Refresh before editing.</p>;
  const entries = status.active.permissions ?? [];
  return <section aria-label="Allowed transfers in force">
    {!entries.length && <p>No approved token transfers.</p>}
    {entries.map(e => <dl className="detail-rows" key={`${e.token_address}:${e.recipient}`}><div><dt>Token</dt><dd>{tokenLabel(status, e.token_address) ?? "Unnamed token"}<TokenLookalike status={status} address={e.token_address}/><details className="small muted"><summary>Token details</summary><Address value={e.token_address} label="Token"/></details></dd></div><div><dt>Send to</dt><dd><Address value={e.recipient} label="Recipient"/></dd></div></dl>)}
    {!!status.active.other_package_permissions?.length && <details><summary>Transfers managed by other packages</summary>{status.active.other_package_permissions.map(e => <div className="console-context" key={`${e.token_address}:${e.recipient}`}><Address value={e.token_address} label="Token"/><Address value={e.recipient} label="Recipient"/><span>Managed separately</span></div>)}</details>}
  </section>;
}
/** A read list with one Edit. Saving in the editor adds the change to Pending changes in the same click; the checkout owns everything after that. */
export function Erc20PermissionsPanel({ safe, chain, safeAddress, onPackages, onStage, onOpenPending }: { onStage?:(intent:CheckoutIntent)=>Promise<void>; onOpenPending?:()=>void; safeAddress?:string; safe: string; chain: string; onPackages: () => void }) {
  const [status, setStatus] = useState<Status | null>(null);
  const [editor, setEditor] = useState<AllowlistStatus | null>(null);
  const [loading, setLoading] = useState(true);
  const [tick, setTick] = useState(0);
  useEffect(() => { let alive = true; setStatus(null); setEditor(null); setLoading(true); void consoleCall<Status>("get_erc20_allowlist", { chain,safe }).then(s=>{requireFeatureScope(s,chain,safe,safeAddress);return s;}).then(s => { if (alive) setStatus(s); }).catch(() => { /* status stays null: the card says the list could not be read */ }).finally(() => { if (alive) setLoading(false); }); return () => { alive = false; }; }, [safe, chain, safeAddress, tick]);
  const known = !!status && status.active.status !== "unknown";
  const editable = known && status?.composition_supported === true;
  const stage = async (s: AllowlistStatus) => {
    setStatus(old => old ? { ...old, ...s } : null);
    if (s.draft.skipped) { setEditor(null); return; }
    if (!onStage) throw new Error("Pending changes are unavailable here. Reload and try again.");
    await onStage({kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:s.draft.revision,package_ids:['dialectic/erc20-transfers']});
  };
  if (editor) return <section className="manage-permission-panel"><Erc20Allowlist compact chain={chain} status={editor} onChanged={s => { setEditor(s); setStatus(old => old ? { ...old, ...s } : null); }} onReviewed={stage} onOpenPending={onOpenPending}/></section>;
  return <section className="manage-permission-panel"><h2>Token transfers</h2><p className="permission-caption">{chainName(chain)} · Approved transfers</p>
    {known && <ActiveTransferRows status={status} />}
    {loading && <p role="status">Checking installation…</p>}
    {!loading && status?.package_installed === false && <Trouble sentence="Install the Token Transfers package to set this up." primary={{label:"Find package",onClick:onPackages}}/>}
    {!loading && status?.package_installed !== false && !known && <Trouble sentence="Couldn’t read the approved list." primary={{label:"Refresh",onClick:()=>setTick(t=>t+1)}}/>}
    {!loading && status?.package_installed && known && !status.composition_supported && <Trouble sentence="This package version can’t be edited here; update it from Packages." primary={{label:"Open Packages",onClick:onPackages}}/>}
    {!loading && status?.package_installed && editable && status.diff && (status.diff.added.length > 0 || status.diff.removed.length > 0) && <p className="small" role="status">Saved draft · {status.diff.added.length} added, {status.diff.removed.length} removed</p>}
    {!loading && status?.package_installed && editable && <div className="wz-actions"><button className="wz-primary" onClick={() => setEditor({ ...status, draft: { ...status.draft, entries: status.active.permissions ?? [] } })}>Edit</button>{status.diff && (status.diff.added.length > 0 || status.diff.removed.length > 0) && <button className="wz-ghost" onClick={() => setEditor(status)}>Review saved draft</button>}</div>}
  </section>;
}
