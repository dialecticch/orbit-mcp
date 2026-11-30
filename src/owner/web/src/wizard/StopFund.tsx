import { useContext, useEffect, useState } from "react";
import { StatusSource, statusArgs } from "./statusSource";
import { formatEther } from "viem";
import { FundingDestination } from "./FundingDestination";
import { FundFromWalletWhenAvailable } from "./FundFromWallet";
import { downloadBackupPackage, type RecoveryBackup } from "./backupPackage";

/** The package-access fee as the owner was asked to fund it, kept per network and operator wallet. The auto-pay
 *  cap is this figure, not whatever the live field says later (it may change or go null on purpose after funding). */
const fundedKey = (chain: string, operator: string) => `orbit:access-funded:${chain}:${operator.toLowerCase()}`;
export function rememberFundedAccess(chain: string, operator: string, wei: string): void {
  try { localStorage.setItem(fundedKey(chain, operator), wei); } catch { /* the live figure is the fallback */ }
}
export function fundedAccess(chain: string, operator: string | null | undefined): string | null {
  if (!operator) return null;
  try { const v = localStorage.getItem(fundedKey(chain, operator)); return v && /^\d+$/.test(v) ? v : null; } catch { return null; }
}
export function pollLine(lastSeen: string | null): string {
  return lastSeen ? `Last balance check: ${lastSeen}. Updates automatically.` : "Waiting for the first balance check…";
}

export interface Funding {
  chain: string;
  recommended_initial_wei?: string;
  recommendation_asset?: string;
  recommendation_expires_at_ms?: number;
  recommendation_note?: string;
  recommendation_source?: string;
  recommendation_unavailable?: string;
  address?: string;
  asset?: string;
  kind?: string;
  balance_wei?: string;
  reserve_wei?: string;
  shortfall_wei?: string;
  unavailable?: string;
  status?: "estimated" | "partial";
  required_total_wei?: string | null;
  known_required_wei?: string | null;
  known_shortfall_wei?: string | null;
  components?: { name: string; label?: string; amount_wei: string | null; note: string; detail?: string | null }[];
  /** The one clause, naming in words what could not be priced. */
  unpriced_note?: string | null;
  observed_at?: string;
  /** The amount to send, formatted once by Orbit; the agent is told this same figure. */
  send_amount?: string;
  /** Orbit's USD figure for send_amount, only when a price is readable. */
  send_amount_usd?: string | null;
  /** The known shortfall alone, formatted by Orbit, for when the full figure is not usable. */
  known_shortfall_amount?: string;
  /** The package-access fee this figure includes (wei), or null. */
  package_access_included_wei?: string | null;
  /** The block's own note, served as text (ends with the plan sentence); shown verbatim. */
  note?: string | null;
}

export function fundingAmount(funding: Funding | null, chain: string | null, address: string | null): string | null {
  if (!funding || funding.chain !== chain || funding.address?.toLowerCase() !== address?.toLowerCase()
      || funding.kind !== "gas_reserve" || !["ETH", "HYPE"].includes(funding.asset ?? "")
      || !/^\d+$/.test(funding.shortfall_wei ?? "")) return null;
  return formatEther(BigInt(funding.shortfall_wei!));
}

export function fundingMinimum(funding: Funding | null, chain: string | null, address: string | null): string | null {
  if (funding?.status !== "partial" || !/^\d+$/.test(funding.known_shortfall_wei ?? "") || BigInt(funding.known_shortfall_wei!) === 0n) return null;
  return fundingAmount({ ...funding, shortfall_wei: funding.known_shortfall_wei! }, chain, address);
}

/** Display rounding is upwards; exact amounts remain in Funding details. */
export function fundingPrompt(funding: Funding | null, chain: string | null, address: string | null) {
  if (funding?.unavailable) return { amount: null, note: 'Funding estimate unavailable · Check connection and retry' };
  const amount=fundingAmount(funding,chain,address),minimum=fundingMinimum(funding,chain,address);
  const known=amount!==null?BigInt(funding!.shortfall_wei!):minimum!==null?BigInt(funding!.known_shortfall_wei!):null;
  const scoped=funding?.chain===chain&&funding.address?.toLowerCase()===address?.toLowerCase();
  const eth=scoped&&['mainnet','base'].includes(chain??'')&&funding?.recommendation_asset==='ETH'&&funding.recommended_initial_wei==='500000000000000';
  const hype=scoped&&chain==='hyperevm'&&funding?.recommendation_asset==='HYPE'&&funding.recommendation_source==='https://api.hyperliquid.xyz/info'
    &&typeof funding.recommendation_expires_at_ms==='number'&&funding.recommendation_expires_at_ms>Date.now()
    &&funding.recommendation_expires_at_ms<=Date.now()+30_000&&/^\d{1,78}$/.test(funding.recommended_initial_wei??'');
  const suggested=eth?500000000000000n:hype?BigInt(funding!.recommended_initial_wei!):0n;
  const balance=/^\d+$/.test(funding?.balance_wei??'')?BigInt(funding!.balance_wei!):null;
  const starting=suggested>0n&&(balance===null||balance===0n)&&(known===null||known>0n&&known<suggested);
  // The figure is Orbit's own `send_amount`, the one the agent is
  // told; the page formats no second rounding of it. Nothing to send reads 0.
  // A HYPE conversion that has expired shows no figure until the next read.
  const staleHype=scoped&&chain==='hyperevm'&&funding?.recommendation_asset==='HYPE'&&!hype;
  // With the conversion expired or unavailable, the known part still stands, shown as "at least" with the plain reason;
  // with nothing known yet, no figure at all (never "0") and the amount is said to be unknown, as the agent is told.
  const priceGone=scoped&&chain==='hyperevm'&&(staleHype||!!funding?.recommendation_unavailable);
  const known_part=priceGone&&/^\d+(\.\d+)?$/.test(funding?.known_shortfall_amount??'')?funding!.known_shortfall_amount!:null;
  if(known_part)return {amount:`At least ${known_part} ${funding?.asset??'HYPE'}`,note:'HYPE price unavailable · Only the part already known'};
  if(priceGone)return {amount:null,note:'HYPE price unavailable · The amount is not known yet'};
  const orbit=scoped&&!staleHype&&/^\d+(\.\d+)?$/.test(funding?.send_amount??'')?funding!.send_amount!:null;
  const figure=orbit??(known===0n?'0':null);
  const unit=starting?funding?.recommendation_asset:funding?.asset??'native gas';
  return {amount:figure===null?null:`${!starting&&figure!=='0'&&funding?.status==='partial'?'At least ':''}${figure} ${unit}`,
    note:starting?'Suggested starting amount · Current fees may require more':funding?.status==='partial'?'Known additional funding · Some costs unpriced':undefined};
}

export type Backup = RecoveryBackup;

export function StopFund({ address, chain = null, backup, lastSeen, onDone }: {
  address: string | null;
  chain?: string | null;
  backup: Backup | null;
  lastSeen: string | null;
  onDone?: () => void;
}) {
  // Adding a network, the read names the source wallet with the chain.
  const source = useContext(StatusSource);
  const [funding, setFunding] = useState<Funding | null>(null);
  const [checked, setChecked] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (!chain || !address) return;
    let alive = true;
    let timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      try {
        const { consoleCall } = await import("../api");
        const result = await consoleCall<{ operator_funding?: Funding }>("get_onboarding_status", statusArgs(chain, undefined, source), { fresh: true });
        if (!alive) return;
        const current = result.operator_funding ?? null;
        setFunding(current);
        setError(current?.unavailable ?? (current ? null : "The amount isn’t available yet. Checking again…"));
        setChecked(current?.observed_at || current?.shortfall_wei ? new Date().toLocaleTimeString() : null);
      } catch {
        if (!alive) return;
        setFunding(null);
        setError("Could not check the balance. Reconnecting…");
      }
      if (alive) timer = setTimeout(() => void poll(), 5000);
    };
    void poll();
    return () => { alive = false; clearTimeout(timer); };
  }, [chain, address, source]);
  const amount = fundingAmount(funding, chain, address);
  const live = fundingPrompt(funding,chain,address);
  // A check that fails or carries no figure keeps the last figure Orbit gave for this
  // wallet on this network, with a quiet "checking again"; it never blanks. A new figure replaces it.
  const walletKey = `${chain}:${address?.toLowerCase()}`;
  const [kept, setKept] = useState<{ key: string; amount: string } | null>(null);
  useEffect(() => { if (live.amount && amount !== null) setKept({ key: walletKey, amount: live.amount }); }, [live.amount, amount, walletKey]);
  const holding = live.amount === null && kept?.key === walletKey;
  const prompt = holding ? { amount: kept!.amount, note: "Checking again…" } : live;
  const partial = funding?.status === "partial";
  // The plain why, always; the figure's own caveats (partial, still checking, covered) follow as the small note.
  const includesAccess = /^\d+$/.test(funding?.package_access_included_wei ?? "") && BigInt(funding!.package_access_included_wei!) > 0n;
  useEffect(() => { if (includesAccess && chain && address) rememberFundedAccess(chain, address, funding!.package_access_included_wei!); }, [includesAccess, chain, address, funding?.package_access_included_wei]);
  const why = `Your agent’s wallet pays the network fees for creating and setting up your Orbit wallet${includesAccess ? ", and the one-time fee that unlocks your free tier packages" : ""}. Send it the amount below. You can always get this money back with your agent’s wallet backup.`;
  // "About $X" only from Orbit's own USD figure for the amount shown; nothing when it gives none.
  const usdFigure = funding?.chain === chain && funding.address?.toLowerCase() === address?.toLowerCase() && /^\d+(\.\d+)?$/.test(funding.send_amount_usd ?? "") ? funding.send_amount_usd : null;
  const usd = !holding && live.amount && usdFigure ? "About $" + usdFigure : null;
  const state = holding ? prompt.note : usd && !partial && !prompt.note ? usd : partial ? funding?.unpriced_note ?? "Some remaining costs couldn't be priced yet, so this total may be low." : amount === null ? "Checking how much is needed…" : amount === "0" ? "You've sent enough. Continuing…" : prompt.note;
  // Orbit's estimate note (gas prices, unpriced costs) is for the agent; the owner reads the amount and the why.
  return <FundingDestination title="Fund your agent." description={why} address={address} chain={chain} label="Your agent’s wallet" amount={prompt.amount} amountNote={state} status={<>{(holding ? null : error) ?? pollLine(checked ?? lastSeen)}{onDone && <> <button type="button" className="wz-text-link" onClick={onDone}>Check now</button></>}</>}>
    {/* Orbit's live figure only, never one held over from an earlier check. */}
    <FundFromWalletWhenAvailable chain={chain} to={address} amount={holding ? null : live.amount}
      balance={funding?.chain === chain && funding.address?.toLowerCase() === address?.toLowerCase() ? funding.balance_wei ?? null : null}
      validUntilMs={chain === "hyperevm" && funding?.recommendation_asset === "HYPE" && typeof funding.recommendation_expires_at_ms === "number" ? funding.recommendation_expires_at_ms : null}/>
    {backup && address && <button className="wz-ghost" onClick={() => {
      try { downloadBackupPackage(address, backup); } catch { setError("Download failed. Try again without creating another key."); }
    }}>Download backup package</button>}
  </FundingDestination>;
}
