import type {OnboardingStatus} from '../api';
import {setupLocallyActive} from '../wizard/readiness';
import type {SafeScope} from './ownerNavigation';

/** The first setup is done and a later change the owner executed is being finished by Orbit
 *  itself. That is not "finish setting up": nothing is asked of the owner. */
export function orbitFinishingChange(status:OnboardingStatus|null|undefined):boolean {
 return status?.batch_prerequisites?.root_update?.state==='executed';
}
const setupActive=(status:OnboardingStatus):boolean=>setupLocallyActive(status.batch_prerequisites)||orbitFinishingChange(status);
type SetupFacts={first_setup_complete?:boolean|null;execution_confirmed?:boolean|null};
/** The server's own verdict on the FIRST setup, `first_setup_complete`, decides done or open.
 *  `null` (or `execution_confirmed: null`) is a read that failed: neither done nor open. Without the field (an older
 *  Orbit) the old readiness facts decide. */
export type SetupRead='done'|'open'|'unread';
export function setupRead(status:OnboardingStatus):SetupRead {
 const p=status.batch_prerequisites as (SetupFacts|null|undefined);
 if(p?.first_setup_complete===true)return 'done';
 if(p?.first_setup_complete===false)return 'open';
 // null is Orbit's own record saying "not done" while the chain read that could prove otherwise failed
 // (first_setup_complete is true whenever that record says done). The setup is open, so Overview keeps its way back.
 if(p?.first_setup_complete===null)return 'open';
 if(p?.execution_confirmed===null)return 'unread';
 return setupActive(status)?'done':'open';
}
/** A read behind the setup's status failed just now: Overview says "can't check right now", once. With no verdict at
 *  all (an older Orbit) it asks nothing; with Orbit's own "not done" the setup item stays, with its continue action. */
export function setupUnread(status:OnboardingStatus|null|undefined):boolean {
 if(!status)return false;
 const p=status.batch_prerequisites as (SetupFacts|null|undefined);
 return p?.first_setup_complete===null||setupRead(status)==='unread';
}
/** A permission update for this network is waiting for the owner or being finished by Orbit (#368). */
function updateInFlight(status:OnboardingStatus):boolean {
 const state=status.batch_prerequisites?.root_update?.state;
 return state==='waiting'||state==='executed';
}
/** Protection counts as in place: ready, or a read that failed just now (`unknown`), on this wallet's network.
 *  While an update is in flight the status carries no protection block; that is read like `unknown` and never
 *  undoes a finished setup (#368). Without an update, a missing block still means protection isn't set up. */
function protectionHolds(status:OnboardingStatus,scope:SafeScope):boolean {
 const pr=status.protection;
 if(!pr)return updateInFlight(status);
 return (pr.ready===true||pr.status==='unknown')&&pr.chain===scope.chain;
}
/**
 * Setup is finished for this Safe: its own status, protection ready, and the recovery backup saved when one is required.
 * Protection Orbit couldn't check just now (`unknown`, e.g. the network refused a read) doesn't undo a finished setup:
 * Home must not ask the owner to finish setting up a wallet because of one failed read.
 */
export function completedSetupFor(status:OnboardingStatus|null,scope:SafeScope|undefined):boolean {
 const p=status?.batch_prerequisites;
 return !!scope&&status?.safe===scope.safe&&p?.machine===scope.safe&&p.chain===scope.chain&&p.safe_address.toLowerCase()===scope.address.toLowerCase()&&setupRead(status)!=='open'&&protectionHolds(status,scope)&&!(status.recovery_backup?.required&&!status.recovery_backup.saved_by_user);
}

/** The one step still open for this Safe, or null when nothing is: the setup itself first, then protection,
 *  then the recovery backup. A status that isn't this Safe's (or isn't read) says nothing. */
export type OpenSetupStep='setup'|'protection'|'backup';
export function openSetupStep(status:OnboardingStatus|null,scope:SafeScope|undefined):OpenSetupStep|null {
 const p=status?.batch_prerequisites;
 if(!scope||!status||status.safe!==scope.safe||!p||p.machine!==scope.safe)return null;
 const read=setupRead(status);
 if(read==='unread')return null;
 if(read==='open')return 'setup';
 if(!protectionHolds(status,scope))return 'protection';
 if(status.recovery_backup?.required&&!status.recovery_backup.saved_by_user)return 'backup';
 return null;
}

/** Overview's "Open protection" (and Settings' Turn on) go to the setup's protection step, which shows
 *  the top-up with its amounts, whenever that step is the one open for this wallet. */
export function protectionOpensSetup(statuses:readonly (OnboardingStatus|null)[]|null|undefined,scopes:readonly SafeScope[],at:SafeScope|undefined):boolean {
 if(!statuses||!at)return false;
 const i=scopes.findIndex(s=>s.safe===at.safe);
 return i>=0&&openSetupStep(statuses[i]??null,at)==='protection';
}
