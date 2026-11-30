import {Address,AddressInline} from './Address';
import {UtilityButton} from "./UtilityButton";
import {featureIdentity,featureMutation,requireFeatureScope,type FeatureDraftStatus} from '../console/featureDraft';
import {ScopedOperation} from '../console/scopedOperation';
import { useEffect, useState, useRef } from "react";
import { consoleCall } from "../api";
import { formatUnits, isAddress } from "viem";
import { Trouble } from "./Trouble";
import { editorTrouble } from "./editorTrouble";
import { chainDisplayName } from "./Wizard";
import { settingsSaved, type SettingsApprovalState } from "../components/SettingsApproval";
import { gasEvery } from "./gasEvery";

export interface GasRecipient { recipient: string; amount: string }
export interface GasValues { unit: string; operator_amount: string; guardian_amount: string; recipients?: GasRecipient[] | null }
export interface GasStatus extends FeatureDraftStatus {
  chain: string;
  draft: { safe_address?:string|null; chain: string; values: GasValues; revision: string; skipped: boolean; confirmed: unknown | null };
  /** `approval` says where saved values stand. */
  confirmed_for_current_recipients: boolean;
  approval?: SettingsApprovalState | null;
  operator_address: string | null;
  guardian_address: string | null;
  active: { root: string; values: { operator_address: string; guardian_address: string; operator_amount: string; guardian_amount: string } } | null;
  package_installed: boolean;
  recipient_binding_supported?: boolean;
  active_permission?: { status: string; library_root?: string; permissions?: {action:string;recipient:string;amount_base_units:string}[] };
  /** Seconds each wallet waits between two top-ups with the installed package; null or absent when it sets no wait. */
  min_interval_seconds?: number | null;
}
/** How often a top-up can be sent, as the sentences on this screen end. */
export const gasHowOften = (seconds?: number | null) => seconds ? `at most once every ${gasEvery(seconds)} for each wallet` : "as often as needed";
export function editableGasRecipients(status: GasStatus, values: GasValues): GasRecipient[] {
  return values.recipients ?? [
    {recipient: status.operator_address ?? "", amount: values.operator_amount},
    {recipient: status.guardian_address ?? "", amount: values.guardian_amount},
  ];
}
/** HyperCore's deposit address: on HyperEVM a forwarder-routed top-up here credits the forwarder, never the Safe. */
export const CORE_DEPOSIT_ADDRESS = "0x2222222222222222222222222222222222222222";
export const CORE_CREDIT_VIA_FORWARDER_NOTICE = "That’s the HyperCore deposit address; a fee top-up can’t fund Core HYPE. Use “Top up Core HYPE” instead.";
export const coreDepositRecipient = (chain: string, recipient: string) => chain === "hyperevm" && recipient.toLowerCase() === CORE_DEPOSIT_ADDRESS;
/** HyperCore's CoreWriter. */
export const CORE_WRITER_ADDRESS = "0x3333333333333333333333333333333333333333";
export const CORE_SYSTEM_ADDRESS_NOTICE = "That’s a HyperCore system address, not a wallet. Use “Top up Core HYPE” instead.";
/**
 * Mirrors Orbit's `gas_top_up::is_core_system_address`: the deposit address, CoreWriter, and every token's system address
 * (0x20, eleven zero bytes, then the token index). HYPE sent to any of them reaches no wallet the owner controls, so none is offered as a recipient.
 */
export const isCoreSystemAddress = (recipient: string) => {
  const a = recipient.toLowerCase();
  return a === CORE_DEPOSIT_ADDRESS || a === CORE_WRITER_ADDRESS || /^0x20(?:00){11}[0-9a-f]{16}$/.test(a);
};
export const coreSystemRecipient = (chain: string, recipient: string) => chain === "hyperevm" && isCoreSystemAddress(recipient);
export function validGasRecipients(rows: GasRecipient[], chain = ""): boolean {
  return rows.length <= 64 && new Set(rows.map(r => r.recipient.toLowerCase())).size === rows.length
    && rows.every(r => isAddress(r.recipient, {strict:true}) && !/^0x0{40}$/i.test(r.recipient) && !coreSystemRecipient(chain, r.recipient) && validGasDecimal(r.amount));
}
/** One problem per row, in the words a person reads; null when the row is fine. */
export function gasRowProblem(rows: GasRecipient[], index: number, chain = ""): string | null {
  const row = rows[index];
  if (!row.recipient.trim()) return "Enter a wallet address.";
  if (!isAddress(row.recipient, {strict:true}) || /^0x0{40}$/i.test(row.recipient)) return "Enter a wallet address.";
  if (coreDepositRecipient(chain, row.recipient)) return CORE_CREDIT_VIA_FORWARDER_NOTICE;
  if (coreSystemRecipient(chain, row.recipient)) return CORE_SYSTEM_ADDRESS_NOTICE;
  if (rows.some((r, i) => i !== index && r.recipient.toLowerCase() === row.recipient.toLowerCase())) return "This wallet is already listed.";
  if (!validGasDecimal(row.amount)) return "Enter an amount like 0.0005.";
  return null;
}
/** A gas recipient named by its role, as the editor names it. */
export function gasRole(status: GasStatus | null, recipient: string): string {
  const r = recipient.toLowerCase();
  return r === status?.operator_address?.toLowerCase() ? "Your agent’s wallet" : r === status?.guardian_address?.toLowerCase() ? "Protection wallet" : "Wallet";
}
export function ActiveGasRows({status}: {status: GasStatus | null}) {
  const permission = status?.active_permission;
  if (!permission || !["permission_available", "absent"].includes(permission.status)) return <p className="wz-small">Couldn’t read the approved list. Refresh.</p>;
  return <div className="permission-list" aria-label="Active gas recipients">
    {permission.permissions?.length ? permission.permissions.map(p => <div className="permission-recipient" key={p.action}>
      <Address value={p.recipient} label={gasRole(status, p.recipient)} chain={status?.chain}/><span>{/^\d+$/.test(p.amount_base_units) ? formatUnits(BigInt(p.amount_base_units), 18) : p.amount_base_units} {status?.draft.values.unit} each</span>
    </div>) : <p className="wz-small">No approved wallets yet.</p>}
  </div>;
}
export function gasChoiceComplete(status: GasStatus | null): boolean {
  // Saved values ride the batch; the owner's signature approves them.
  return !!status && (status.draft.skipped || settingsSaved(status.approval) || status.confirmed_for_current_recipients);
}
export function validGasDecimal(amount: string): boolean {
  return /^\d+(?:\.\d{1,18})?$/.test(amount) && /[1-9]/.test(amount);
}
/** The rows are the review. One primary saves and continues; the wizard offers Skip for now beside it. */
export function GasTopUp({ status, chain, onChanged, onReviewed, error: loadError, compact = false, onOpenPending, autoSave = false }: {
  status: GasStatus | null; chain: string; onChanged: (s: GasStatus) => void; error?: string | null; onReviewed?: (s: GasStatus) => Promise<void> | void; compact?: boolean; onOpenPending?: () => void;
  /** A first setup's default path saves Orbit's own amounts once, without a click. */
  autoSave?: boolean;
}) {
  const bindable = !!status?.recipient_binding_supported;
  const [rows, setRows] = useState<GasRecipient[]>(status ? editableGasRecipients(status, status.draft.values) : []);
  const [editing, setEditing] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  useEffect(() => { setRows(status ? editableGasRecipients(status, status.draft.values) : []); setEditing(null); }, [status?.draft.revision]);
  const operation=useRef(new ScopedOperation());
  const identity=featureIdentity(status,chain);operation.current.select(identity);
  const latest=useRef(status);latest.current=status;
  useEffect(()=>{setBusy(false);setError(null);setSaved(false);return()=>operation.current.invalidate();},[identity]);
  const unit = status?.draft.values.unit ?? "ETH";
  const network = chainDisplayName(chain);
  const values = (): GasValues => status ? (bindable
    ? { ...status.draft.values, recipients: rows }
    : { unit, operator_amount: rows[0]?.amount ?? status.draft.values.operator_amount, guardian_amount: rows[1]?.amount ?? status.draft.values.guardian_amount }) : { unit, operator_amount: "", guardian_amount: "" };
  const problems = rows.map((_, i) => gasRowProblem(rows, i, chain));
  const valid = !!status && problems.every(p => p === null) && rows.length <= 64;
  const missingKey = !!status && (!status.operator_address || !status.guardian_address);
  async function saveAndContinue() {
    if (!status) return;
    // An unchanged draft Orbit already holds as confirmed is reviewed as it is; saving it again would make a prepared approval stale.
    if (gasChoiceComplete(status) && JSON.stringify(values()) === JSON.stringify(bindable ? { ...status.draft.values, recipients: editableGasRecipients(status, status.draft.values) } : { unit, operator_amount: status.draft.values.operator_amount, guardian_amount: status.draft.values.guardian_amount })) {
      onChanged(status); await onReviewed?.(status); setSaved(true); setEditing(null); return;
    }
    const ticket=operation.current.begin();if(!ticket)return;
    const revision=status.draft.revision;
    setBusy(true); setError(null);
    try {
      const draft = await consoleCall<GasStatus>("save_gas_top_up_draft", featureMutation(status,chain,{chain, values: values()}));
      if(!operation.current.valid(ticket)||latest.current?.draft.revision!==revision)return;
      requireFeatureScope(draft,chain,status.safe??undefined,status.safe_address??undefined);
      // Saving is the whole step; the owner approves these values when they sign the batch.
      onChanged(draft); await onReviewed?.(draft); if(!operation.current.valid(ticket))return; setSaved(true); setEditing(null);
    } catch (e) { if(operation.current.valid(ticket))setError((e as Error).message ?? String(e)); } finally { if(operation.current.finish(ticket))setBusy(false); }
  }
  const autoSaved = useRef<string | null>(null);
  useEffect(() => {
    // A draft Orbit already holds as confirmed is never saved again; that would make the prepared approval stale.
    if (!autoSave || !status || gasChoiceComplete(status) || !valid || missingKey || busy || autoSaved.current === status.draft.revision) return;
    autoSaved.current = status.draft.revision; void saveAndContinue();
  }, [autoSave, status?.draft.revision, valid, missingKey, busy]); // eslint-disable-line react-hooks/exhaustive-deps
  async function skip() {
    if (!status) return;
    const ticket=operation.current.begin();if(!ticket)return;
    const revision=status.draft.revision;
    setBusy(true); setError(null);
    try {
      const result = await consoleCall<GasStatus>("skip_gas_top_up", featureMutation(status,chain,{chain}));
      if(!operation.current.valid(ticket)||latest.current?.draft.revision!==revision)return;
      requireFeatureScope(result,chain,status.safe??undefined,status.safe_address??undefined);
      if (!result.draft.skipped) throw new Error("Settings changed while skipping. Try again.");
      onChanged(result); onReviewed?.(result);
    } catch (e) { if(operation.current.valid(ticket))setError((e as Error).message ?? String(e)); } finally { if(operation.current.finish(ticket))setBusy(false); }
  }
  const label = (recipient: string, index: number) => recipient && recipient.toLowerCase() === status?.operator_address?.toLowerCase()
    ? "Your agent’s wallet" : recipient && recipient.toLowerCase() === status?.guardian_address?.toLowerCase() ? "Protection wallet" : `Wallet ${index + 1}`;
  const update = (index: number, patch: Partial<GasRecipient>) => setRows(old => old.map((r, i) => i === index ? {...r, ...patch} : r));
  const trouble = error ? editorTrouble(error, unit, network) : null;
  const approved = status?.active_permission?.status === "permission_available" ? status.active_permission.permissions ?? [] : null;
  return <section className="wz-stop" data-stop="gas-top-up">
    <h2 className="wz-h">Fee top-ups.</h2>
    <p className="wz-lede">{compact ? `Your agent can send a fixed amount of ${unit} to each wallet below, ${gasHowOften(status?.min_interval_seconds)}. You approve the list.`
      : `Your agent keeps these wallets topped up for network fees. Each top-up sends the amount shown, ${gasHowOften(status?.min_interval_seconds)}.`}</p>
    {loadError && !status && <Trouble sentence="Couldn’t read the approved list." primary={{label:"Reload settings",onClick:()=>window.location.reload()}}/>}
    {status ? <>
      {missingKey && <p className="wz-small" role="status">Create your agent’s wallet first.</p>}
      {rows.length === 0 && <p className="wz-small" role="status">No wallets. Your agent won’t be able to top up network fees.</p>}
      <div className={compact ? "permission-list" : "setup-recipient-list"} aria-label="Gas top-up wallets">
        {rows.map((row, index) => editing === index ? <div className="gas-recipient-editor wz-field" key={index} data-gas-row={index}>
          <span>{label(row.recipient, index)}</span>
          {bindable && <><label htmlFor={`gas-recipient-${index}`}>Wallet address</label>
          <input className="wz-input wz-mono" id={`gas-recipient-${index}`} value={row.recipient} disabled={busy} placeholder="0x…" onChange={e => update(index, {recipient: e.target.value})}/>
          {chain === "hyperevm" && <p className="wz-small">Wallets only; Core HYPE is topped up from the Portfolio page.</p>}</>}
          <label htmlFor={`gas-amount-${index}`}>Amount per top-up ({unit})</label>
          <input className="wz-input" id={`gas-amount-${index}`} inputMode="decimal" value={row.amount} disabled={busy} placeholder="0.0005" onChange={e => update(index, {amount: e.target.value})}/>
          {problems[index] && <p className="wz-small" role="alert">{problems[index]}</p>}
          <button type="button" className="wz-ghost" disabled={busy} onClick={() => setEditing(null)}>Done</button>
        </div> : !compact ? <div className="setup-recipient" key={index} data-gas-row={index}>
          <div className="setup-recipient-main"><span className="setup-recipient-name">{label(row.recipient, index)}</span>
            {row.recipient ? <AddressInline value={row.recipient} chain={chain}/> : <span className="wz-muted">No address yet</span>}</div>
          <span className="setup-recipient-amount">{row.amount || "—"} {unit}</span>
          <span className="setup-recipient-actions">
            <button type="button" className="wz-text-link" disabled={busy} aria-label={`Change gas recipient ${row.recipient}`} onClick={() => setEditing(index)}>Change</button>
            {bindable && <button type="button" className="wz-text-link" disabled={busy} aria-label={`Remove gas recipient ${row.recipient}`} onClick={() => { setRows(old => old.filter((_, i) => i !== index)); setEditing(null); }}>Remove</button>}
          </span>
          {problems[index] && <span className="wz-small" role="alert">{problems[index]}</span>}
        </div> : <div className="permission-recipient" key={index} data-gas-row={index}>
          <div className="permission-recipient-info">
          {/* The address card carries the wallet's name; it isn't repeated above it. */}
          {!row.recipient && <span>{label(row.recipient, index)}</span>}
          {row.recipient ? <Address value={row.recipient} label={label(row.recipient, index)} chain={chain}/> : <span>No address yet</span>}
          <span>{row.amount || "—"} {unit} each</span>
          </div>
          <div className="permission-recipient-actions">
          <UtilityButton icon="edit" disabled={busy} aria-label={`Change gas recipient ${row.recipient}`} onClick={() => setEditing(index)}>Change</UtilityButton>
          {bindable && <UtilityButton icon="remove" disabled={busy} aria-label={`Remove gas recipient ${row.recipient}`} onClick={() => { setRows(old => old.filter((_, i) => i !== index)); setEditing(null); }}>Remove</UtilityButton>}
          </div>
          {problems[index] && <span className="wz-small" role="alert">{problems[index]}</span>}
        </div>)}
      </div>
      {bindable && <button type="button" className={compact ? "wz-ghost" : "wz-text-link"} data-action="add-wallet" disabled={busy || rows.length >= 64} onClick={() => { setRows(old => [...old, {recipient: "", amount: status.draft.values.operator_amount}]); setEditing(rows.length); }}>Add a wallet</button>}
      {rows.length > 64 && <p className="wz-small" role="alert">You can list up to 64 wallets.</p>}
      {!compact && status.approval?.sentence && <p className="wz-small" role="status" data-settings-approval={status.approval.state}>{status.approval.sentence}</p>}
      {saved && compact && <p className="wz-small" role="status">Added to pending changes. You approve it there.{onOpenPending && <> <button type="button" className="wz-ghost" onClick={onOpenPending}>Open pending changes</button></>}</p>}
      <div className="wz-actions">
        <button className="wz-primary" disabled={busy || !valid || missingKey} onClick={() => void saveAndContinue()}>{busy ? "Saving…" : compact ? "Save and add to pending changes" : "Continue"}</button>
        {/* No skip in setup; to decline top-ups, go back and turn the package off. */}
        {compact && <button className="wz-ghost" disabled={busy} onClick={() => void skip()}>Cancel</button>}
      </div>
      {trouble && <Trouble sentence={trouble.sentence} primary={trouble.action === "Reload settings" ? {label: "Reload settings", onClick: () => window.location.reload()} : trouble.action === "Edit" ? {label: "Edit", onClick: () => setEditing(0)} : trouble.action === "Try again" ? {label: "Try again", onClick: () => setError(null)} : undefined}/>}
      <p className="wz-small wz-muted">{compact ? "Amounts are per top-up, not a total. Receiving top-ups gives no control over your wallet." : "Receiving top-ups gives these wallets no control over your Orbit wallet."}</p>
      {(approved || status.active) && <details className="wz-details"><summary>Approved today</summary>
        {approved ? (approved.length ? approved.map(p => <div className="wz-small" key={p.action}>{/^\d+$/.test(p.amount_base_units) ? formatUnits(BigInt(p.amount_base_units), 18) : p.amount_base_units} {unit} each to {label(p.recipient, 0)}<Address value={p.recipient} label={label(p.recipient, 0)} chain={chain}/></div>) : <p className="wz-small">No approved wallets yet.</p>)
          : status.active && <><div className="wz-small">{/^\d+$/.test(status.active.values.operator_amount) ? formatUnits(BigInt(status.active.values.operator_amount), 18) : status.active.values.operator_amount} {unit} each to your agent’s wallet<Address value={status.active.values.operator_address} label="Your agent’s wallet" chain={chain}/></div><div className="wz-small">{/^\d+$/.test(status.active.values.guardian_amount) ? formatUnits(BigInt(status.active.values.guardian_amount), 18) : status.active.values.guardian_amount} {unit} each to your protection wallet<Address value={status.active.values.guardian_address} label="Protection wallet" chain={chain}/></div></>}

      </details>}
    </> : !loadError && <p role="status">Loading suggested values…</p>}
  </section>;
}
