// Moves a Safe to more of its plan's layers in one permissions update, with the steps the catalog's "Add" takes for every layer
// at once: the plan is checked first (a plan that doesn't cover a layer goes to the existing plan change), each layer is
// installed (local, nothing signed), and all of them are staged as ONE permissions change, signed once.
import type {BillingStatus, LayerAdd} from '../api';
import type {CheckoutIntent} from './PendingChangesPanel';
import {packageAccess, type PendingInstall} from './packageAccess';

export interface MoveDeps {
 call: <T = unknown>(tool: string, args: Record<string, unknown>) => Promise<T>;
 stage: (intent: CheckoutIntent) => Promise<void>;
 /** The plan change a layer needs first (the existing subscription flow). */
 changePlan: (intent: PendingInstall) => void;
}

export type MoveResult = 'staged' | 'plan_change' | 'nothing';

/** Plain words for a move that couldn't go ahead; nothing was signed. */
export const PLAN_UNREADABLE = 'Your plan couldn’t be checked just now, so nothing was changed. Try again in a moment.';
export const PLAN_OTHER_SAFE = 'Your plan belongs to another wallet, so nothing was changed. Check Billing.';
export const MOVE_FAILED = 'Nothing was changed. Orbit couldn’t prepare the change just now. Try again in a moment.';

export async function moveToLayers(safe: string, chainId: number, adds: LayerAdd[], deps: MoveDeps): Promise<MoveResult> {
 if (!adds.length) return 'nothing';
 const paid = adds.filter(a => a.min_tier === 'basic' || a.min_tier === 'pro');
 if (paid.length) {
  const status = await deps.call<BillingStatus>('get_billing_status', {safe});
  for (const a of paid) {
   const access = packageAccess(status, safe, a.curator, a.min_tier);
   if (access === 'unpaid') {
    deps.changePlan({safe, chainId, packageId: a.package_id, name: a.name, curator: a.curator, tier: a.min_tier});
    return 'plan_change';
   }
   if (access === 'mismatch') throw new Error(PLAN_OTHER_SAFE);
   if (access !== 'entitled') throw new Error(PLAN_UNREADABLE);
  }
 }
 try {
  // A part a stopped move already installed isn't installed again;
  // every part of the move is still staged.
  for (const a of adds) if (!a.installed) await deps.call('install_package', {safe, package_id: a.package_id});
  await deps.stage({kind: 'permission_root', gas_top_up_revision: null, erc20_allowlist_revision: null, package_ids: adds.map(a => a.package_id)});
 } catch {
  throw new Error(MOVE_FAILED);
 }
 return 'staged';
}
