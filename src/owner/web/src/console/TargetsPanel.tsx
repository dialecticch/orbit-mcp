import {Address} from '../wizard/Address';
import { useEffect, useState } from "react";
import { consoleCall } from "../api";

// Owner-added transfer targets — feature-flagged. The tools say the flag
// state (`enabled` + `flag_note`, verbatim); with the flag OFF the form is
// HIDDEN and the note is shown, because a form whose submit is refused is a
// worse answer than the sentence saying why. With the flag on: label +
// recipient (full checksum address — the tool refuses anything else) + the
// ERC-20 token; the list shows every target with its address IN FULL under
// the consent title the tool itself carries (`section`). Adding a target is
// INERT: it becomes a leaf only in the root the owner signs, and the batch
// review names it under the same title. Removal is the mirror.
interface Target {
  safe: string;
  label: string;
  recipient: string;
  kind: string;
  token?: string;
  added_unix: number;
  added_via: string;
}

interface TargetList {
  safe: string;
  enabled: boolean;
  flag_note: string;
  count: number;
  targets: Target[];
  egress_verbs: string[];
  section: string;
  note: string;
}

export function TargetsPanel({ safe }: { safe: string | null }) {
  const [list, setList] = useState<TargetList | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [tick, setTick] = useState(0);
  const [label, setLabel] = useState("");
  const [recipient, setRecipient] = useState("");
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);

  useEffect(() => {
    if (!safe) return;
    let alive = true;
    consoleCall<TargetList>("list_owner_targets", { safe })
      .then((l) => alive && (setList(l), setError(null)))
      .catch((e) => alive && setError((e as Error).message));
    return () => {
      alive = false;
    };
  }, [safe, tick]);

  const add = async () => {
    if (!safe) return;
    setBusy(true);
    setMsg(null);
    try {
      await consoleCall("add_owner_target", {
        safe,
        label: label.trim(),
        recipient: recipient.trim(),
        kind: "erc20",
        token: token.trim(),
        added_via: "console",
      });
      setLabel("");
      setRecipient("");
      setToken("");
      setTick((t) => t + 1);
    } catch (e) {
      setMsg((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  const remove = async (l: string) => {
    if (!safe) return;
    setBusy(true);
    setMsg(null);
    try {
      await consoleCall("remove_owner_target", { safe, label: l });
      setTick((t) => t + 1);
    } catch (e) {
      setMsg((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <section data-console-panel="targets">
      <h2>{list?.section ?? "Transfer targets you add"}</h2>
      {!safe && <p className="muted small">No wallet is selected.</p>}
      {error && <div className="warn">{error}</div>}
      {list && (
        <div className="card">
          <p className="muted small">{list.flag_note}</p>
          {list.enabled && (
            <>
              <label className="field">
                <span>Label (unique for this wallet, e.g. "USDC — Binance spot")</span>
                <input className="mono" value={label} onChange={(e) => setLabel(e.target.value)} />
              </label>
              <label className="field">
                <span>Recipient — full address, checksum case, exactly as the wallet or explorer shows it</span>
                <input className="mono" placeholder="0x…" value={recipient} onChange={(e) => setRecipient(e.target.value)} />
              </label>
              <label className="field">
                <span>Token to move (checksum case)</span>
                <input className="mono" placeholder="0x…" value={token} onChange={(e) => setToken(e.target.value)} />
              </label>
              <div className="actions">
                <button className="primary" disabled={busy || !label.trim() || !recipient.trim() || !token.trim()} onClick={add}>
                  Add target (inert until you sign the root)
                </button>
              </div>
            </>
          )}
          {msg && <div className="warn">{msg}</div>}
          {list.targets.length === 0 ? (
            <p className="muted small">No targets recorded for {list.safe}.</p>
          ) : (
            <table className="rows">
              <tbody>
                {list.targets.map((t) => (
                  <tr key={t.label} data-owner-target={t.label}>
                    <td className="k">owner:{t.label}</td>
                    <td className="v">
                      <Address value={t.recipient} label="Recipient"/>
                      <div className="muted small">
                        {t.kind}
                        {t.token && <Address value={t.token} label="Token"/>} · added via {t.added_via}
                      </div>
                      {list.enabled && (
                        <button disabled={busy} onClick={() => remove(t.label)}>
                          Remove
                        </button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          <p className="muted small">{list.note}</p>
        </div>
      )}
    </section>
  );
}
