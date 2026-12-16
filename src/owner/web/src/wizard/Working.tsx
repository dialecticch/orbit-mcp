import { chainName } from "../console/ChainIcon";
import { QuietChecking } from "./QuietChecking";
import { AddressInline } from "./Address";
import type { Stage } from "./types";
import { stageTitle } from "./Stepper";

/// The one line a row says about itself, beyond its label. Only states that carry a fact of their own get one.
export function rowNote(st: Stage): string | null {
  switch (st.status.kind) {
    case "active":
      return "running now";
    case "waiting":
      // The stage's `on` sentence is the agent's; the owner reads plain words.
      return st.status.actor === "user" ? "waiting for you" : "waiting";
    case "skipped":
      return `skipped — ${st.status.reason}`;
    case "failed":
      return st.status.reason;
    case "could_not_observe":
      return `could not check — ${st.status.why}`;
    case "contradicted":
      return "this machine's receipt and the chain disagree — see the card above";
    case "done":
    case "pending":
      return null;
  }
  const unhandled: never = st.status;
  return unhandled;
}

/** One visible list in server order. Only a live active marker animates. */
export function PreparationProgress({ stage, stages: all, running = false, packageAccess }: { stage: Stage; stages: Stage[]; running?: boolean; packageAccess?: "pending" | "active" | "done" }) {
  // A skipped step needs nothing and happens nowhere (the module, for one, is created inside the setup you approve), so it isn't listed.
  // The list is the run Orbit does by itself. Steps after the current one that need the owner's signature are
  // left off; they get their own screens when they come.
  const at = all.findIndex(s => s.id === stage.id);
  // The module is created inside the setup the owner approves, so until then it isn't listed either.
  const listed = all.filter((s, i) => s.status.kind !== "skipped" && !(s.id === "module_deployed" && s.status.kind !== "done") && (i <= at || s.authority !== "needs_owner_signature"));
  // The package-access payment, folded into funding, runs as one more row right after the handover.
  const accessRow = packageAccess ? { id: "package_access", label: "Package access", authority: "auto", receipt: null,
    status: { kind: packageAccess === "done" ? "done" : packageAccess === "active" ? "active" : "pending" } } as unknown as Stage : null;
  const handover = listed.findIndex(s => s.id === "ownership_transferred");
  const stages = accessRow ? [...listed.slice(0, handover + 1), accessRow, ...listed.slice(handover + 1)] : listed;
  // While a run this page started is in flight, the current row reads as running even before Orbit reports it.
  const shown = (st: Stage): Stage["status"]["kind"] => running && st.id === stage.id && ["pending", "waiting"].includes(st.status.kind) ? "active" : st.status.kind;
  const finished = stages.filter(s => ["done", "skipped"].includes(s.status.kind)).length;
  const moving = stages.some(s => shown(s) === "active");
  // Half a row for the one in flight, so the bar visibly moves while it runs.
  const pct = stages.length ? Math.min(100, Math.round((finished + (moving ? 0.5 : 0)) / stages.length * 100)) : 0;
  // A later stage cannot demand action while an earlier one is still open; the order is the rail's.
  const blocked = (st: Stage) => stages.slice(0, stages.findIndex(s => s.id === st.id)).some(s => !["done", "skipped"].includes(s.status.kind));
  const status = (st: Stage) => {
    switch (st.status.kind) {
      case "done": return "Complete";
      case "skipped": return "Skipped";
      case "active": return "Running…";
      case "pending": return "Up next";
      case "waiting": return st.status.actor === "user" ? (blocked(st) ? "Up next" : "Action required") : "Waiting for service";
      // A step that can't be read while an earlier one is still open is simply up next.
      case "could_not_observe": return blocked(st) ? "Up next" : "Status unavailable";
      case "failed": return "Failed";
      case "contradicted": return "Evidence mismatch";
    }
  };
  return <>
    <div className="wz-progress-bar" data-moving={moving || undefined} role="progressbar" aria-label="Setup progress" aria-valuemin={0} aria-valuemax={100} aria-valuenow={pct}><span style={{ width: `${pct}%` }}/></div>
    <ol className="wz-preparation" aria-label="Setup stages">
      {stages.map(st => <li key={st.id} data-row={st.id} data-status={shown(st)} aria-current={st.id === stage.id ? "step" : undefined}>
        <span className="wz-stage-mark" aria-hidden="true" data-mark={st.status.kind === "done" || st.status.kind === "skipped" ? st.status.kind : undefined}>{st.status.kind === "done" || st.status.kind === "skipped" ? "" : st.status.kind === "failed" || st.status.kind === "contradicted" ? "!" : st.status.kind === "could_not_observe" && !blocked(st) ? "?" : ""}</span>
        <span className="wz-row-label">{stageTitle(st)}</span>
        <span className="wz-stage-status">{shown(st) === "active" ? "Running…" : status(st)}</span>
      </li>)}
    </ol>
  </>;
}

/// The mandate step before anything exists to sign. The owner is told
/// what is still being prepared, and by whom, never asked to sign.
export const LIMITS_NOT_DRAFTED =
  "Next, Orbit drafts your agent’s limits from your answers. There is nothing to sign yet; continue setup and you’ll review them before signing.";

/// The idle card's line when the page offers no Continue: never tell the owner to continue without a way to.
/// The same sentence the plain waiting card already uses.
export const NOTHING_TO_CONTINUE = "Orbit is waiting for this step to finish. This page updates by itself.";

/// The create screen, before its one click. The operator's gas has arrived (the create stage follows a funded operator), so it
/// says so and the owner starts setup. The click stays the go-ahead; funding is never consent.
// The network is named from the setup's own chain (add-network creates on Ethereum or HyperEVM too), never assumed.
export const GAS_ARRIVED_TITLE = "Your agent’s wallet is funded.";
export const startLede = (chain: string | null) => `Orbit can create your Orbit wallet on ${chain ? chainName(chain).replace(/ mainnet$/, "") : "your network"} now. Nothing else is needed from you until you approve the setup.`;
/// When Continue setup is the only way forward, the page says so, rather than implying it will move on by itself.
/// Creating the wallet and the limits step keep their own words.
export const GO_AHEAD = "The next step needs your go-ahead. Continue setup when you’re ready.";
export const goAheadLede = (active: Stage | undefined, canRun: boolean, running: boolean): string | undefined =>
  active && canRun && !running && !["safe_deployed", "operator_ready", "mandate_signed", "module_deployed"].includes(active.id) ? GO_AHEAD : undefined;
/// While setup runs on its own: nothing to do, and the list shows it moving.
export const RUNNING_LEDE = "Nothing for you to do. Keep this page open; each step finishes on its own.";

/** The lede while Orbit's last setup run is still being read; the screen is this one quiet line. */
export const CHECKING_SETUP = "Checking your setup…";
export function Working({ stage, lede, running = false, chain, owners, received = null }: { stage: Stage; stages: Stage[]; chain: string | null; justDone?: Stage; lede?: string; running?: boolean;
  /** The gas the agent's wallet received, as Orbit read it ("0.00073 ETH"). */ received?: string | null;
  /** Who will own the wallet, shown in full before the click that starts the irreversible run. */ owners?: string[] | null }) {
  const limitsNext = stage.id === "mandate_signed" && stage.status.kind === "pending";
  const busy = running || stage.status.kind === "active";
  // Right after funding (Orbit still confirming the gas) is the same moment as creating: the gas has arrived.
  const create = stage.id === "safe_deployed" || (stage.id === "operator_ready" && stage.status.kind === "pending");
  if (!busy && lede === CHECKING_SETUP) return <QuietChecking chain={chain ?? ""} />;
  // Before the wallet is recorded, "arrived" is said only with gas Orbit actually read; otherwise it checks.
  const unread = create && stage.id === "operator_ready" && !received;
  if (unread && !busy && !lede) return <section className="wz-stop wz-working" data-stop="working" data-gas-unread="">
    <h2 className="wz-h">Checking your agent’s wallet.</h2>
    <p className="wz-lede" role="status">{`Orbit is checking that your payment reached your agent’s wallet on ${chain ? chainName(chain).replace(/ mainnet$/, "") : "your network"}. This page updates by itself.`}</p>
  </section>;
  return <section className="wz-stop wz-working" data-stop="working">
    <h2 className="wz-h">{busy ? (create ? "Creating your Orbit wallet." : "Setting up your Orbit wallet.") : create ? (lede ? "Your Orbit wallet isn’t created yet." : GAS_ARRIVED_TITLE) : "Getting your wallet ready."}</h2>
    <p className="wz-lede" role="status">{busy ? RUNNING_LEDE
      : lede ?? (limitsNext ? LIMITS_NOT_DRAFTED : create ? startLede(chain) : "Orbit is ready for the next step.")}</p>
    {create && !busy && !lede && received && <p className="quiet-gas">{`${received} received`}</p>}
    {create && !busy && !lede && owners && owners.length > 0 && <div className="wz-owner-confirm"><p className="wz-small wz-muted">Your Orbit wallet will be owned by:</p>{owners.map(o => <div key={o}><AddressInline value={o} chain={chain} /></div>)}</div>}
  </section>;
}

const finishRow=(id:string,label:string,active:boolean,done:boolean)=>({id,label,authority:'auto',receipt:null,status:{kind:done?'done':active?'active':'pending'}}) as unknown as Stage;
/** After the setup transaction runs, the rest finishes by itself: activate the setup, then turn on protection. */
export function FinishingList({activated,protection}:{activated:boolean;protection:'pending'|'active'|'done'}){
 const activate=finishRow('finish_activate','Activate your setup',!activated,activated);
 const protect=finishRow('finish_protect','Turn on protection',activated&&protection==='active',protection==='done');
 return <section className="wz-stop wz-working" data-stop="finishing" data-protection-row={protection}>
  <h2 className="wz-h">Finishing your setup.</h2>
  <p className="wz-lede" role="status">{RUNNING_LEDE}</p>
  <PreparationProgress stage={activated?protect:activate} stages={[activate,protect]}/>
 </section>;
}
