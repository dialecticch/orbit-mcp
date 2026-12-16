import {ChainIcon} from "../console/ChainIcon";
import type { NetworkCapability } from "../api";
import { PhaseSteps } from "./Stepper";
import type { ReactNode } from "react";

const PICKER_CHAINS = ["mainnet", "base", "hyperevm"];
export const networkName = (chain: string) => chain === "mainnet" ? "Ethereum" : chain === "base" ? "Base" : chain === "hyperevm" ? "HyperEVM" : chain;
/** Selectable here. The initial picker also honours Orbit's initial-setup boundary. */
export function networkChoiceEnabled(n: NetworkCapability, adding: boolean): boolean {
  return !n.coming_soon && n.new_setup_available !== false && (adding || n.initial_setup_available !== false);
}
/** Add a network offers only networks with no wallet yet (never the source, never one already added). */
export function addableNetworks(networks: NetworkCapability[], sourceChainId: number, wallets: { chain: string }[]): NetworkCapability[] {
  return networks.filter(n => n.chain_id !== sourceChainId && !wallets.some(w => w.chain === n.chain));
}
/** The rows this picker shows, selectable ones first for the initial choice. */
export function initialNetworkChoices(networks: NetworkCapability[], adding: boolean): NetworkCapability[] {
  const choices = networks.filter(n => PICKER_CHAINS.includes(n.chain) && !n.setup_retired);
  return adding ? choices : [...choices].sort((a, b) => Number(networkChoiceEnabled(b, false)) - Number(networkChoiceEnabled(a, false)));
}

/** The one network a first setup can start on, when there is exactly one (today Base).
 *  The page then doesn't ask; with a real choice it returns null and the question shows. */
export function onlyInitialChoice(networks: NetworkCapability[]): string | null {
  const enabled = initialNetworkChoices(networks, false).filter(n => networkChoiceEnabled(n, false));
  return enabled.length === 1 ? enabled[0].chain : null;
}

export function InitialNetworkChoice({ networks, selected, busy, onSelect, onContinue, adding=false, supersededChain=null, action }: {
  networks: NetworkCapability[]; selected: string; busy: boolean;
  onSelect: (chain: string) => void; onContinue: () => void;
  adding?: boolean; supersededChain?: string | null;
  /** Adding a network: what will happen and its Add button, in place of Continue once a network is picked. */
  action?: ReactNode;
}) {
  const all = initialNetworkChoices(networks, adding);
  // The initial choice shows only where setup can start; the rest are named in one line.
  const choices = adding ? all : all.filter(n => networkChoiceEnabled(n, false));
  const enabledNames = choices.map(n => networkName(n.chain));
  const laterNames = adding ? [] : all.filter(n => n.initial_setup_available === false && !n.coming_soon && n.new_setup_available !== false).map(n => networkName(n.chain));
  const later = laterNames.length ? `You can add ${laterNames.length > 1 ? `${laterNames.slice(0, -1).join(", ")} and ${laterNames[laterNames.length - 1]}` : laterNames[0]} once you're set up.` : null;
  const lede = adding ? "Your agent gets a new Orbit wallet there, owned by you, with the same owners and limits."
    : supersededChain && enabledNames.length === 1 ? `${networkName(supersededChain)} was selected earlier. Initial setup now starts on ${enabledNames[0]}.`
    : later ?? "Choose one network. Add more later.";
  return <section className="wz-stop" data-stop="initial-chain">
    <PhaseSteps phase="Start" addNetwork={adding}/>
    <h2 className="wz-h">{adding ? "Which network would you like to add?" : "Where would you like to start?"}</h2>
    {!adding && <p className="wz-lede">Orbit creates a Safe smart wallet that you control.</p>}
    <p className="wz-small wz-muted">{lede}</p>
    {choices.map(n => {
      const enabled = networkChoiceEnabled(n, adding);
      return <label key={n.chain} className={`wz-choice network-option${enabled ? "" : " is-disabled"}`} aria-disabled={enabled ? undefined : true}>
        <input type="radio" name="initial-network" value={n.chain} checked={selected === n.chain} disabled={busy || !enabled} onChange={() => onSelect(n.chain)} />
        <ChainIcon chain={n.chain}/><span><strong>{networkName(n.chain)}</strong>
          <small>{`Network fees in ${n.native_symbol ?? "its own token"}`}</small></span>
      </label>;
    })}
    {!adding && supersededChain && later && <p className="wz-small wz-muted">{later}</p>}
    {action ?? <button className="wz-primary" disabled={busy || !choices.some(n => n.chain === selected && networkChoiceEnabled(n, adding))} onClick={onContinue}>
      {busy ? "Saving…" : "Continue"}
    </button>}
  </section>;
}
