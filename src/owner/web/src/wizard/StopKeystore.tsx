// STOP: the agent has no key yet, and this screen is where it gets one.
//
// `operator_ready` with no operator address is the one stop on the recommended path where the machine knows exactly what is
// missing and can make it in a click. Routed on the rail's structured `operator` field, never on `status.why`.
//
// Creating the wallet returns public metadata only, never the passphrase or the keystore. The backup screen that follows
// fetches them through the recovery route, and only when a person clicks Copy or Download.

import { useEffect, useRef, useState } from "react";
import { Trouble } from "./Trouble";
import { RecoveryBackup, forgetBackupShown, rememberBackupShown } from "./RecoveryBackup";
import { SetAsideOffer } from "./SetAsideWallets";

import { keystoreStopActions } from "./keystoreStop";

interface Created {
  role: string;
  address: string;
  keystore: string;
  signer_wired: boolean;
  next: string;
}

/** The wallet just created, held in memory (public metadata only) until the owner saves its backup and Orbit
 *  has reconnected it, so the backup screen survives this screen unmounting when Orbit reports the new wallet. */
let heldBackup: Created | null = null, heldReconnect = false;
export const keystoreBackupPending = () => heldBackup !== null || heldReconnect;
export const clearKeystoreBackup = () => { heldBackup = null; heldReconnect = false; };

/** How long Orbit may take to show the reconnected wallet (its slowest status read) before the screen says it hasn't. */
export const RECONNECT_SHOWN_MS = 45_000;

export function StopKeystore({
  onCreated,
  onPauseUpdates,
  existingKey = false,
  locked = false,
  onSetAside,
  backupCanWait = false,
  chain,
}: {
  /// The setup's network, so a reload comes back to this backup screen.
  chain?: string;
  /// Orbit says the backup doesn't hold setup up; the owner may put it off (it's asked again at the end).
  backupCanWait?: boolean;
  existingKey?: boolean;
  /// The saved wallet has no passphrase Orbit can use. Reconnecting
  /// cannot work, so the screen says so instead of "Activating…" forever.
  locked?: boolean;
  /// Offered set-aside of never-used old wallets; the wizard shows the
  /// server's confirmation, then continues as a fresh setup.
  onSetAside?: (message: string) => void;
  onCreated: () => void;
  onPauseUpdates?: (paused: boolean) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [created, setCreatedState] = useState<Created | null>(() => heldBackup);
  const setCreated = (c: Created | null) => { if (c) { heldBackup = c; if (chain) rememberBackupShown(chain); } setCreatedState(c); };
  const [acknowledged, setAcknowledged] = useState(() => heldReconnect);
  // "Check again" also re-reads whether the old wallets can be set aside.
  const [walletCheck, setWalletCheck] = useState(0);

  const create = async () => {
    setBusy(true);
    setError(null);
    onPauseUpdates?.(true);
    try {
      // Imported at click time, not module load: `api` reads `location`, and the wizard's modules must import cleanly outside a browser.
      const { consoleCall } = await import("../api");
      const r = await consoleCall<Created>("create_operator_keystore", {});
      setCreated(r);
    } catch (e) {
      // The tool's own refusal, verbatim: an existing keystore is never clobbered and the sentence says why.
      setError((e as Error).message);
      onPauseUpdates?.(false);
    } finally {
      setBusy(false);
    }
  };

  // Orbit can answer that nothing is wrong and still not have the wallet live. The screen goes once it does; a screen
  // still here after a while says so and offers Try again, instead of "Activating…" for good.
  const shown = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(shown.current), []);
  const resume = async () => {
    clearTimeout(shown.current);
    setBusy(true); setError(null);
    try {
      const { consoleCall } = await import("../api");
      const report = await consoleCall<{ config: string; error?: string; signer?: { reloaded?: boolean; wallet_built?: boolean; error?: string } }>("refresh_state", {});
      if (report.error || report.signer?.error) throw new Error(report.error || report.signer?.error);
      if (!["reloaded", "unchanged"].includes(report.config)) throw new Error("Orbit could not reload its configuration.");
      if (report.signer?.reloaded && !report.signer.wallet_built) throw new Error("The wallet is not active. Check the signer configuration.");
      heldBackup = null; heldReconnect = false;
      shown.current = setTimeout(() => setError("The wallet is not active."), RECONNECT_SHOWN_MS);
      onCreated();
    } catch (e) { setError((e as Error).message); }
    finally { setBusy(false); }
  };
  // The reconnect is pure mechanics (reload Orbit's signer), so it runs by itself once the backup is acknowledged, or on
  // arrival with a saved key; a person sees it only when it fails, as one sentence with Try again.
  const recovering = acknowledged || existingKey;
  const started = useRef(false);
  useEffect(() => {
    if (!recovering || locked || started.current) return;
    started.current = true;
    void resume();
  // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [recovering]);
  // Creation and backup are one screen; the reconnect runs by itself after the acknowledgement.
  const acknowledge = () => { heldBackup = null; heldReconnect = true; setCreated(null); onPauseUpdates?.(false); setAcknowledged(true); };
  if (created) return <RecoveryBackup afterCreate onSaved={acknowledge} onLater={backupCanWait ? () => { if (chain) forgetBackupShown(chain); acknowledge(); } : undefined} />;
  if (recovering && locked) return <section className="wz-stop" data-stop="keystore-locked">
    <h2 className="wz-h">Orbit can’t unlock your agent’s saved wallet.</h2>
    <p className="wz-lede" role="status">The password file for this wallet is missing on this computer, so Orbit can’t use it. Nothing was sent.</p>
    <p className="wz-small">{onSetAside ? "Restore the file from your backup, then check again."
      : "Restore the file from your backup, then check again. Or ask your agent to help you start with a new wallet."}</p>
    <button className="wz-primary" disabled={busy} onClick={() => { setWalletCheck(n => n + 1); void resume(); }}>{busy ? "Checking…" : "Check again"}</button>
    {onSetAside && <SetAsideOffer onSetAside={onSetAside} revision={walletCheck} />}
  </section>;
  return <section className="wz-stop" data-stop="keystore" data-reconnecting={recovering || undefined}>
    <h2 className="wz-h">{recovering ? "Reconnecting your agent wallet." : "Create your agent’s wallet."}</h2>
    <p className="wz-lede" role="status">{recovering ? (busy ? "Your key is saved. Activating it in Orbit…" : error ? "Your key is saved, but Orbit has not activated it yet." : "Your key is saved. Activating it in Orbit…") : "It’s created on this computer and never leaves it. You’ll save a backup next."}</p>
    {!recovering && <div className="actions"><button className="wz-primary" disabled={busy} onClick={create} data-action="create-operator-keystore">{busy ? "Creating…" : "Create my agent’s wallet"}</button></div>}
    {error && <Trouble sentence={recovering ? "Your agent wallet could not be reconnected." : "Your agent wallet could not be created."} primary={recovering ? {label: "Try again", onClick: () => void resume(), disabled: busy} : undefined}/>}

  </section>;

}

export { keystoreStopActions };
