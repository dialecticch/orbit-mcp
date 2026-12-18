import {callOrbit} from '../transport';
import {UtilityButton} from "./UtilityButton";
import { useEffect, useRef, useState } from "react";
import { Trouble } from "./Trouble";
import { copyRecoveryPart, deliveryRoles, prepareRecovery, recoveryBlob, recoveryStatus, type RecoveryDelivery, type RecoveryRoles } from './recoveryDelivery';

/** Whether an unsaved backup still holds setup up. Unread: wait for Orbit.
 *  An older Orbit without the field keeps today's gate; blocks_setup:false asks for it after setup instead. */
export function backupHoldsSetup(recovery: { required: boolean; saved_by_user: boolean; blocks_setup?: boolean } | null): boolean {
  if (recovery === null) return true;
  return recovery.required && !recovery.saved_by_user && recovery.blocks_setup !== false;
}
/** The finished screen offers the backup when Orbit asks for it after setup and it is still unsaved. */
export function backupAskedAfterSetup(recovery: { required: boolean; saved_by_user: boolean; ask_after_setup?: boolean } | null | undefined): boolean {
  return !!recovery && recovery.required && !recovery.saved_by_user && recovery.ask_after_setup === true;
}

/** Once the backup screen is shown it stays until the backup is saved, or the owner puts it off
 *  (offered only when Orbit says the backup doesn't hold setup up); a later read alone never moves it on. */
/** This tab showed the backup screen (a flag, no key material), so a reload brings it back until saved. */
const shownKey=(chain:string)=>`orbit:backup-shown:${chain}`;
/** Across tabs (a reopened owner link), so the backup screen never silently goes away. A flag only. */
export function rememberBackupShown(chain: string): void { try { if (typeof localStorage !== "undefined") localStorage.setItem(shownKey(chain), "1"); } catch { /* this visit only */ } }
export function forgetBackupShown(chain: string): void { try { if (typeof localStorage !== "undefined") localStorage.removeItem(shownKey(chain)); } catch { /* this visit only */ } }
export function backupShownBefore(chain: string): boolean { try { return typeof localStorage !== "undefined" && localStorage.getItem(shownKey(chain)) === "1"; } catch { return false; } }

export function backupScreenHeld(shown: boolean, recovery: { required: boolean; saved_by_user: boolean; blocks_setup?: boolean } | null, putOff: boolean): boolean {
  if (!recovery || recovery.saved_by_user || !recovery.required) return false;
  if (backupHoldsSetup(recovery)) return true;
  return shown && !putOff;
}

/** The id of the backup this page last delivered (Download or Copy) and the owner has not yet confirmed: an id only,
 *  never key material. The backup screen can be taken down and put back (a moment of "could not be read", the reconnect
 *  after the wallet is created); it comes back with "I've saved it", not at its first state. */
let deliveredId: string | null = null;
/** Screens shown now; a download that finishes after its screen was put back tells the screen that replaced it. */
const deliveredListeners = new Set<() => void>();
/** How long to wait before reading Orbit's backup status again after a failed read; then the screen says it. */
const STATUS_RETRY_MS = [3_000, 6_000, 12_000];

/** Credentials are fetched only after a human Copy or Download click. */
/** `afterCreate`: the wallet was just created on this same screen, so the heading continues that sentence instead of opening a new one. */
/** `settings` is Settings → Recovery (and Needs you's "Save your backup"). It reads Orbit's
 *  backup status like setup does: a saved backup says so and offers another copy (which keeps it saved); an unsaved one
 *  offers the same one-click "I’ve saved it" as setup, so the Needs-you item can always be cleared from the page. */
export function RecoveryBackup({ onSaved, afterCreate = false, onLater, settings = false }: { onSaved?: () => void; afterCreate?: boolean; /** Put the backup off; only when it doesn't hold setup up. */ onLater?: () => void; settings?: boolean }) {
  const delivery = useRef<RecoveryDelivery | null>(null);
  const [delivered, setDelivered] = useState(() => deliveredId !== null);
  useEffect(() => { const listener = () => setDelivered(true); deliveredListeners.add(listener); return () => { deliveredListeners.delete(listener); }; }, []);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [revision,setRevision]=useState<string|null>(null);
  const [alreadySaved,setAlreadySaved]=useState(false);
  // The keys kept here; the guardian's copy buttons show only when its key is kept on this computer.
  const [roles,setRoles]=useState<RecoveryRoles>(null);
  const showStatus=(status:Awaited<ReturnType<typeof recoveryStatus>>)=>{
    if(status.roles)setRoles(status.roles);
    setRevision(status.delivery_revision);
    setAlreadySaved(status.saved_by_user);
    setMessage(status.reason??(status.delivery_revision&&status.downloaded_unix?`Backup delivered ${new Date(status.downloaded_unix*1000).toLocaleString()}.`:null));
  };
  const generation=useRef(0),canConfirm=!!onSaved||settings;
  useEffect(()=>{
    if(!canConfirm)return;
    let alive=true,timer:ReturnType<typeof setTimeout>|undefined;const ticket=generation.current;
    // A failed read is tried again by itself a few times before the screen says so.
    const read=(attempt:number)=>{void import('../api').then(({TOKEN})=>recoveryStatus(TOKEN)).then(status=>{
      if(alive&&ticket===generation.current)showStatus(status);
    }).catch(e=>{
      if(!alive||ticket!==generation.current)return;
      if(attempt<STATUS_RETRY_MS.length)timer=setTimeout(()=>read(attempt+1),STATUS_RETRY_MS[attempt]);
      else setError((e as Error).message);
    });};
    read(0);
    return()=>{alive=false;if(timer)clearTimeout(timer);};
  },[canConfirm]);
  // After an unclear confirmation, read Orbit's backup status again on its own, so the owner never has to ask for it.
  const refresh=()=>{void import('../api').then(({TOKEN})=>recoveryStatus(TOKEN)).then(showStatus).catch(()=>{});};
  const prepare = async () => {
    if (!delivery.current) {
      // Settings: another copy of the same keys stays saved (Orbit keeps the acknowledgement), so it isn't cleared here.
      generation.current++;setRevision(null);setDelivered(false);if(!settings)setAlreadySaved(false);
      const { TOKEN } = await import('../api');
      delivery.current = await prepareRecovery(TOKEN);
      const held = deliveryRoles(delivery.current);
      if (held) setRoles(held);
    }
    return delivery.current;
  };
  const run = async (action: () => Promise<void>) => {
    setBusy(true); setError(null); setMessage(null);
    try { await action(); if (delivery.current) deliveredId = delivery.current.id; setDelivered(true); deliveredListeners.forEach(listener => listener()); }
    catch (e) { setError((e as Error).message); }
    finally { setBusy(false); }
  };
  const copy = (role: 'operator' | 'guardian', part: 'keystore' | 'passphrase') => run(async () => {
    await copyRecoveryPart(await prepare(), role, part, navigator.clipboard);
    setMessage(`${role === 'operator' ? 'Agent’s wallet' : 'Protection wallet'} ${part === 'keystore' ? 'keystore' : 'passphrase'} copied.`);
  });
  const download = () => run(async () => {
    const current = await prepare();
    const url = URL.createObjectURL(recoveryBlob(current));
    const link = document.createElement('a');
    link.href = url; link.download = 'orbit-recovery.json';
    document.body.appendChild(link);
    try { link.click(); } finally { link.remove(); setTimeout(() => URL.revokeObjectURL(url), 1000); }
    setMessage('Backup download started.');
  });
  const acknowledge = () => run(async () => {
    if (!delivered&&!revision) return;
    const { TOKEN } = await import('../api');
    const response = await callOrbit('/api/recovery/acknowledge', {
      method: 'POST', headers: { Authorization: `Bearer ${TOKEN}`, 'Content-Type': 'application/json' }, cache: 'no-store',
      body: JSON.stringify({ ...(delivered&&(delivery.current?.id??deliveredId)?{download_id:delivery.current?.id??deliveredId}:{delivery_revision:revision}), saved_by_user: true }),
    }).catch(()=>{setDelivered(false);setRevision(null);refresh();throw new Error('Confirmation outcome unknown.');});
    if (!response.ok) {
      refresh();
      if(response.status===422){delivery.current=null;deliveredId=null;setDelivered(false);setRevision(null);throw new Error('Backup delivery changed.');}
      throw new Error('Could not save your confirmation.');
    }
    deliveredId=null;
    if(settings){setAlreadySaved(true);setDelivered(false);setRevision(null);setMessage('Saved. Thank you.');}
    onSaved?.();
  });
  if(settings&&alreadySaved)return <section className="wz-stop" data-stop="recovery" data-backup="saved">
    <h2 className="wz-h">Your backup is saved.</h2>
    <p className="wz-lede">You can download another copy any time. Keep it somewhere safe, like a password manager.</p>
    {message && message!=='This backup is already confirmed.' && <p className="wz-small" role="status">{message}</p>}
    {error && <Trouble sentence="Your backup couldn’t be downloaded just now. Try again."/>}
    <button type="button" className="wz-ghost" disabled={busy} onClick={() => void download()}>Download another copy</button>
  </section>;
  const canContinue=canConfirm&&(alreadySaved||delivered||!!revision);
  return <section className="wz-stop" data-stop="recovery" data-after-create={afterCreate || undefined}>
    <h2 className="wz-h">{afterCreate ? "Your agent’s wallet is ready. Save its backup." : "Save your backup."}</h2>
    <p className="wz-lede">{afterCreate ? "Created on this computer; it never leaves it. " : ""}Download the backup file and keep it somewhere safe, like a password manager. It’s the only way to recover your agent’s wallet and the gas money on it.</p>
    {message && <p className="wz-small" role="status">{message}</p>}
    {error && <Trouble sentence="Your backup status could not be saved. Try again."/>}
    {canContinue
      ? <button type="button" className="wz-primary" disabled={busy} onClick={alreadySaved ? onSaved : () => void acknowledge()}>{alreadySaved ? 'Continue' : settings ? 'I’ve saved it' : 'I’ve saved it, continue'}</button>
      : <button type="button" className="wz-primary" disabled={busy} onClick={() => void download()}>Download backup</button>}
    {canContinue && !alreadySaved && <button type="button" className="wz-ghost" disabled={busy} onClick={() => void download()}>Download again</button>}
    {onLater && !alreadySaved && <p className="wz-small"><button type="button" className="wz-text-link" disabled={busy} onClick={onLater}>I’ll do it later</button></p>}
    <details className="wz-details"><summary>Other ways to save</summary>
      {(['operator','guardian'] as const).filter(role => role === 'operator' || !roles || roles.includes('guardian')).map(role => <section key={role} aria-label={`${role} recovery`}>
        <h3 className="wz-small">{role === 'operator' ? 'Your agent’s wallet' : 'Protection wallet'}</h3>
        {(['keystore','passphrase'] as const).map(part => <div key={part} className="console-context">
          <span>{part === 'keystore' ? 'Keystore file' : 'Passphrase'}</span>
          <span aria-label="Hidden">••••••••</span>
          <UtilityButton icon="copy" disabled={busy} aria-label={`Copy ${role} ${part}`} title={`Copy ${role} ${part}`} onClick={() => void copy(role,part)}>Copy</UtilityButton>
        </div>)}
      </section>)}
      <p className="wz-small">Paste into your password manager. The file protects the keys of your agent’s wallet and your protection wallet; nothing here can move funds without you.</p>
    </details>
  </section>;
}
