// DIA-3421: where the protection wallet is kept. On this computer by default (owner decision, 11 Dec);
// keeping it on another device is an optional choice here in Settings. Once a wallet is set up, either
// move is confirmed with the owner's wallet: the server refuses the token alone and ownerSign.ts asks.
import {useState} from 'react';
import {saveGuardianPlace, type GuardianKept, type GuardianMoveStatus, type GuardianPlace as Place} from '../api';

export const KEPT_HERE_TEXT = 'Your protection wallet is kept on this computer.';
export const KEPT_ELSEWHERE_TEXT = 'Your protection wallet is kept on another device.';
/** The same-computer limit, said where the owner chooses. */
export const KEPT_WHY_TEXT = 'On this computer, any program running as you could use it. On another device it can’t, but protection then has to run on that device.';
export const KEPT_NOT_SAVED_TEXT = 'That didn’t save. Nothing was changed. Try again.';

/** The server's own plain sentence when it gave one; a generic one otherwise. */
function said(e: unknown): string {
  const m = e instanceof Error ? e.message : '';
  return m && !/^HTTP \d+$/.test(m) ? m : KEPT_NOT_SAVED_TEXT;
}

/** `move`: the last move and whether the wallet has agreed to it. Until it has, the move isn't in effect
 *  and the server's own sentence says so (and names an old protection wallet that can still pause). */
export function GuardianPlace({machine, kept, move, onDone}: {machine: string; kept: GuardianKept | null | undefined; move?: GuardianMoveStatus; onDone: () => void}) {
  const [editing, setEditing] = useState(false), [address, setAddress] = useState('');
  const [busy, setBusy] = useState(false), [error, setError] = useState<string | null>(null);
  // The move saved but its approval couldn't be added to Pending changes: the server's sentence, and a retry.
  const [notStaged, setNotStaged] = useState<{text: string; place: Place} | null>(null);
  if (!kept) return null;
  const save = async (place: Place) => {
    if (busy) return;
    setBusy(true); setError(null);
    try {
      const done = await saveGuardianPlace(machine, place);
      setNotStaged(done.safe_change?.needed && done.safe_change.staged === false ? {text: done.tell_the_user, place} : null);
      setEditing(false); setAddress(''); onDone();
    }
    catch (e) { setError(said(e)); }
    finally { setBusy(false); }
  };
  const valid = /^0x[0-9a-fA-F]{40}$/.test(address.trim());
  return <section data-guardian-kept={kept}><h4>Protection wallet</h4>
    <p>{kept === 'this_computer' ? KEPT_HERE_TEXT : KEPT_ELSEWHERE_TEXT}</p>
    {kept === 'this_computer' && !editing && <button disabled={busy} onClick={() => { setEditing(true); setError(null); }}>Keep it on another device</button>}
    {kept === 'this_computer' && editing && <>
      <p className="small">{KEPT_WHY_TEXT}</p>
      <label className="field"><span>Address of the wallet on your other device</span><input disabled={busy} spellCheck={false} autoComplete="off" value={address} onChange={e => setAddress(e.target.value)} placeholder="0x…"/></label>
      <div className="actions"><button className="primary" disabled={busy || !valid} onClick={() => void save({kept_on: 'another_device', guardian_address: address.trim()})}>{busy ? 'Saving…' : 'Save'}</button>
        <button disabled={busy} onClick={() => { setEditing(false); setAddress(''); setError(null); }}>Cancel</button></div>
    </>}
    {kept === 'another_device' && <button disabled={busy} onClick={() => void save({kept_on: 'this_computer'})}>{busy ? 'Saving…' : 'Keep it on this computer'}</button>}
    {notStaged ? <><p role="status">{notStaged.text}</p><button disabled={busy} onClick={() => void save(notStaged.place)}>Try again</button></>
      : move?.tell_the_user && <p role="status">{move.tell_the_user}</p>}
    {error && <p role="alert">{error}</p>}
  </section>;
}
