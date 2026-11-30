// Reads the backend may not have yet (pending changes, plans, change plan), plus availability checks for fields added to
// existing reads (package ids, package tokens, checkout approvals).
//
// An Orbit without the read answers "unknown console action" (404); then the
// answer is `{available: false}` and the page says "not available yet". There
// is deliberately no fallback: this module never imports or returns sample data.
import { consoleCall } from "../api";
import type {
  Availability,
  ChangePlan,
  CheckoutApprovals,
  CheckoutStatusV015,
  PackageToken,
  PendingChanges,
  Plans,
  PlansRequest,
} from "./v015";

/** True for the console's "unknown action" answer (`console_dispatch`: unknown action -> 404). */
export function isUnknownAction(e: unknown): boolean {
  return (e as { status?: number } | null)?.status === 404;
}

async function optionalRead<T>(action: string, input: object): Promise<Availability<T>> {
  try {
    return { available: true, data: await consoleCall<T>(action, input) };
  } catch (e) {
    if (isUnknownAction(e)) return { available: false };
    throw e;
  }
}

/** Console/MCP `get_pending_changes`: mandate proposals plus every Safe's checkout draft. */
export const getPendingChanges = () => optionalRead<PendingChanges>("get_pending_changes", {});

/** Console/MCP `get_plans`: signed catalog tiers, the current plan and per-package `min_tier`. */
export const getPlans = (request: PlansRequest) => optionalRead<Plans>("get_plans", { safe: request.safe });

/** Console/MCP `get_change_plan`: the ordered steps the tray renders. */
export const getChangePlan = () => optionalRead<ChangePlan>("get_change_plan", {});

/** A position row's `package_ids`, or unavailable on an Orbit that doesn't send them yet. */
export function positionPackageIds(row: object): Availability<string[]> {
  const ids = (row as { package_ids?: unknown }).package_ids;
  return Array.isArray(ids) ? { available: true, data: ids.filter((x): x is string => typeof x === "string") } : { available: false };
}

/** A `get_package` answer's `tokens`, or unavailable on an Orbit that doesn't send them yet. */
export function packageTokens(detail: object): Availability<PackageToken[]> {
  const tokens = (detail as { tokens?: unknown }).tokens;
  return Array.isArray(tokens) ? { available: true, data: tokens as PackageToken[] } : { available: false };
}

/**
 * A `get_checkout_status` answer's wallet approvals. Unavailable when the field is absent
 * (an older Orbit) or null (the Safe service couldn't be read): the page then skips
 * "1 of your 2 wallets approved" and keeps "Waiting for your wallets in the Safe app".
 */
export function checkoutApprovals(status: Partial<CheckoutStatusV015>): Availability<CheckoutApprovals & { ready_to_run: boolean | null }> {
  const a = status.approvals;
  return a && typeof a.have === "number" && typeof a.need === "number"
    ? { available: true, data: { ...a, ready_to_run: status.ready_to_run ?? null } }
    : { available: false };
}
