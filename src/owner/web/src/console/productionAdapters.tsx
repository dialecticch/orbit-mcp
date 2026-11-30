import type {OwnerShellAdapters} from './ownerShellAdapters';
import {WatchdogPanel} from './WatchdogPanel';
import {MandatePanel} from './MandatePanel';

export const productionAdapters:OwnerShellAdapters={
 watchdog:(scope,onProposed)=><WatchdogPanel key={`${scope.safe}:${scope.chainId}:${scope.address}`} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:scope.chainId}} signedPolicy={<MandatePanel settingsView plainRules onProposed={onProposed} fieldFilter={field=>field.field.startsWith('global.circuit_breaker.')&&field.field!=='global.circuit_breaker.enabled'}/>}/>,
};
