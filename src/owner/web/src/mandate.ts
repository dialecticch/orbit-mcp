// The mandate diff, which the server already computes and stores as JSON. The plain-language rows are rendered by
// `src/owner/rows.rs` through the policy engine's own mandate types and arrive on the proposal as `rows`, so the page shows
// what will be enforced. There is deliberately no TOML parser in this bundle (`there_is_one_plain_language_renderer` fails if
// one returns).

export interface Diff {
  changes?: { field: string; from: string; to: string; loosening?: boolean; tightening?: boolean }[];
  loosenings?: string[];
  tightenings?: string[];
}

/** Null when the diff is missing or can't be read. A missing diff is "unknown", never "nothing changes";
 *  only valid JSON with no changes reads as no change. */
export function parseDiff(diffJson: string | null | undefined): Diff | null {
  if (typeof diffJson !== "string" || !diffJson.trim()) return null;
  try {
    const value: unknown = JSON.parse(diffJson);
    return value && typeof value === "object" && !Array.isArray(value) ? value as Diff : null;
  } catch {
    return null;
  }
}

/** The line for a diff that couldn't be read. */
export const DIFF_UNREADABLE = "What changes couldn’t be read; check All settings below.";
