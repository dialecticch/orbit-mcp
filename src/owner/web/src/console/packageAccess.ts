import type { BillingStatus } from '../api';
export interface PendingInstall { safe: string; chainId: number; packageId: string; name: string; curator: string; tier: string }
export type PackageAccess = 'entitled' | 'unpaid' | 'unknown' | 'mismatch';
export function packageAccess(status: BillingStatus | null, safe: string, curator: string, tier: string): PackageAccess {
  if (!status || status.safe !== safe) return 'unknown';
  const accounts = status.curators.filter(c => c.curator === curator);
  if (accounts.length !== 1) return 'unknown';
  const c = accounts[0];
  if (c.safe_binding?.matches === false) return 'mismatch';
  if (c.read !== 'reported' || c.safe_binding?.matches !== true || c.package_access?.status !== 'verified') return 'unknown';
  const required = tier === 'pro' ? 2 : tier === 'basic' ? 1 : tier === 'free' ? 0 : null;
  const rank = c.package_access.rank;
  if (required === null || typeof rank !== 'number' || !Number.isInteger(rank) || rank < 0 || rank > 2) return 'unknown';
  if (rank >= required) return 'entitled';
  if (['sending','pending','awaiting_index','unknown'].includes(c.payment_progress?.state ?? '')) return 'unknown';
  return 'unpaid';
}
