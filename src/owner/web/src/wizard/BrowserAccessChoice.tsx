import { useState } from "react";
import { RecoveryBackup } from "./RecoveryBackup";

export function BrowserAccessChoice({ surface, onChoose }: {
  surface?: "wizard" | "chat" | null;
  onChoose: (surface: "wizard" | "chat") => Promise<void>;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [recovery, setRecovery] = useState(false);
  const choose = async (choice: "wizard" | "chat") => {
    setBusy(true); setError(null);
    try { await onChoose(choice); }
    catch (e) { setError((e as Error).message); }
    finally { setBusy(false); }
  };
  if (recovery) return <section className="wz-stop">
    <RecoveryBackup onSaved={() => setRecovery(false)} />
    <button onClick={() => setRecovery(false)}>Back to setup</button>
  </section>;
  return <section className="wz-stop">
    <h2 className="wz-h">{surface === "chat" ? "Continue in your chat" : "How would you like to set up?"}</h2>
    <p className="wz-lede">{surface === "chat" ? "Your progress is saved. Return to your agent to continue." : "Use the browser wizard or continue in chat."}</p>
    <p className="wz-small">On a remote host or VM, the link may need a private connection. If it does not open, continue in chat.</p>
    <div className="wz-actions">
      <button disabled={busy} onClick={() => void choose("wizard")}>Use wizard</button>
      {surface !== "chat" && <button disabled={busy} onClick={() => void choose("chat")}>Continue in chat</button>}
      {surface === "chat" && <button disabled={busy} onClick={() => setRecovery(true)}>Recovery backup</button>}
    </div>
    {error && <p role="alert">{error}</p>}
  </section>;
}
