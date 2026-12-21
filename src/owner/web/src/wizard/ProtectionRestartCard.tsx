// Protection ran here before and needs the owner: it stopped (Orbit's `needs_restart`), or it runs without completing a
// check (`watchdog_stuck`). Headline, Orbit's reason and one button. The button is the protection panel's own: a stopped
// watchdog is started (prepare_watchdog), a running one is restarted after its review (restart_watchdog). Nothing is sent
// without a press.
import {useRef} from 'react';
import type {ProtectionStatus} from '../api';
import type {SafeScope} from '../console/ownerNavigation';
import {WatchdogPanel} from '../console/WatchdogPanel';

export function protectionNeedsRestart(p:ProtectionStatus|null|undefined):boolean {
 return !!p&&!p.ready&&(p.state==='needs_restart'||p.turned_off===true||p.status==='watchdog_stuck');
}
/** Whether the restart card shows. A watchdog that is briefly stopped right after this page's own request is that request
 *  at work, not a card; once the card has shown for a wallet, what follows (the start, the first report) is never
 *  "Finishing your setup." again (`seen`). */
export function useRestartCard(key:string,p:ProtectionStatus|null|undefined,sentByUs:boolean):{show:boolean;seen:boolean} {
 const seen=useRef<string|null>(null);
 const show=protectionNeedsRestart(p)&&(seen.current===key||!sentByUs||onlyByPress(p));
 if(show)seen.current=key;
 return {show,seen:seen.current===key};
}
export const PROTECTION_STUCK_TITLE='Protection isn’t checking your wallet.';
export const PROTECTION_STOPPED_TITLE='Protection isn’t running.';
export const PROTECTION_TURNED_OFF_TITLE='Protection is turned off.';
/** Only the person's own press may start protection: they turned it off, or it runs without completing a check. */
export const onlyByPress=(p:ProtectionStatus|null|undefined):boolean=>p?.turned_off===true||p?.status==='watchdog_stuck';
/** The page starts or pays nothing by itself then, nor before Orbit's protection status is read: it may say turned off. */
export const holdAutoStart=(p:ProtectionStatus|null|undefined):boolean=>!p||onlyByPress(p);
export function ProtectionRestartCard({scope,status,onOn}:{scope:SafeScope;status:ProtectionStatus;/** The panel read protection as on. */onOn:()=>void}) {
 return <section className="wz-stop" data-stop="watchdog-plan" data-protection-status={status.status} data-protection-restart>
  <h2 className="wz-h">{status.status==='watchdog_stuck'?PROTECTION_STUCK_TITLE:status.turned_off?PROTECTION_TURNED_OFF_TITLE:PROTECTION_STOPPED_TITLE}</h2>
  <p className="wz-lede" role="status">{status.reason}</p>
  <WatchdogPanel compact onOn={onOn} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:scope.chainId}}/>
 </section>;
}
