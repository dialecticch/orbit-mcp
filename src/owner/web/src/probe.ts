// Tripping the error boundary on purpose.
//
// `?crash=boundary` renders a component that throws during render inside the provider subtree: the same shape as the failure
// the boundary exists for, producing the same fallback a real crash produces.
//
// Safe to ship: it grants no capability, it only removes one (the paste-only fallback the product already supports). It does
// nothing unless the URL asks for it by an exact word, and the route serving this page is token-gated regardless.
export const BOUNDARY_PROBE = "boundary";

/// Was the deliberate boundary trip asked for, by name? Exact-match on purpose: a truthy check (`?crash=1`, `?crash=true`)
/// would make the switch easy to hit by accident and hard to grep for.
export function boundaryProbeRequested(search: string): boolean {
  return new URLSearchParams(search).get("crash") === BOUNDARY_PROBE;
}
