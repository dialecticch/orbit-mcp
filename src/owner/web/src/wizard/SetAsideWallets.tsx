// When Orbit can't unlock the saved agent wallet, the owner may set the old wallets aside and start fresh, but only
// when the server confirms every saved wallet was never used. The page shows the server's words as they are; the click
// goes to an owner-only route that re-checks everything, never decided here.

import {callOrbit} from '../transport';
import { useEffect, useState } from "react";

interface Check {
  offer: boolean;
  verdict: "never_used" | "used" | "unconfirmed" | null;
  message: string;
}

interface Done {
  message: string;
}

export const SET_ASIDE_ROUTE = "/api/onboarding/set-aside-wallets";

// Shown when the check itself could not be read: nothing can be offered.
const NOT_CONFIRMED = "Orbit couldn’t confirm the wallets saved on this computer were never used, so it won’t set them aside.";
const NOT_REACHED = "Orbit couldn’t confirm the wallets were set aside. Check again in a moment.";

/// The owner route: owner token, same origin (the browser sends it). A
/// refusal carries its typed code and the server's plain words.
async function postSetAside(): Promise<Done> {
  const { TOKEN } = await import("../api");
  const res = await callOrbit(SET_ASIDE_ROUTE, {
    method: "POST",
    headers: { Authorization: `Bearer ${TOKEN}`, "Content-Type": "application/json" },
    cache: "no-store",
    body: "{}",
  });
  const body = await res.json().catch(() => ({}));
  if (!res.ok) throw Object.assign(new Error(body?.error ?? ""), { data: body?.data });
  return body as Done;
}

/// `revision` changes when the owner presses "Check again": the wallets are
/// read again and an earlier refusal is cleared.
export function SetAsideOffer({ onSetAside, revision = 0 }: { onSetAside: (message: string) => void; revision?: number }) {
  const [check, setCheck] = useState<Check | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let live = true;
    setFailed(null);
    setCheck(null);
    void (async () => {
      try {
        const { consoleCall } = await import("../api");
        const r = await consoleCall<Check>("check_unused_wallets", {});
        if (live) setCheck(r);
      } catch {
        if (live) setFailed(NOT_CONFIRMED);
      }
    })();
    return () => { live = false; };
  }, [revision]);

  const setAside = async () => {
    setBusy(true);
    setFailed(null);
    try {
      const r = await postSetAside();
      onSetAside(r.message);
    } catch (e) {
      // A typed refusal carries the server's plain words (it re-read
      // everything). Anything else is a failed request, said without detail.
      const typed = (e as { data?: { code?: string } }).data?.code;
      setFailed(typed && (e as Error).message ? (e as Error).message : NOT_REACHED);
      setCheck(null);
    } finally {
      setBusy(false);
    }
  };

  if (failed) return <p className="wz-small" data-set-aside="refused">{failed}</p>;
  if (!check || !check.verdict) return null;
  if (!check.offer) return <p className="wz-small" data-set-aside={check.verdict}>{check.message}</p>;
  return <>
    <p className="wz-small" data-set-aside="offer">{check.message}</p>
    <button className="wz-ghost" disabled={busy} onClick={() => void setAside()} data-action="set-aside-wallets">
      {busy ? "Setting aside…" : "Set aside and start fresh"}
    </button>
  </>;
}

export function SetAsideDone({ message, onContinue }: { message: string; onContinue: () => void }) {
  return <section className="wz-stop" data-stop="wallets-set-aside">
    <h2 className="wz-h">Your old wallets are set aside.</h2>
    <p className="wz-lede" role="status">{message}</p>
    <button className="wz-primary" onClick={onContinue}>Continue</button>
  </section>;
}
