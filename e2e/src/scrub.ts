/**
 * Every string the harness writes (errors, findings, logs, attachments,
 * fixme symptoms) goes through `scrub` first. The upstream RPC URLs may carry
 * a provider key and this repo's nightly artifacts are public, so:
 *
 * - any value of the RPC variables is replaced by `<rpc>`, wherever it sits;
 * - any http(s) URL that is not loopback (127.0.0.1, localhost, [::1]) is
 *   replaced by `<rpc>` too, so a key also never leaks in a form the first
 *   rule misses (re-encoded, trimmed, or a different upstream).
 *
 * Loopback URLs stay: they name the harness's own relays and the owner page.
 */
export const RPC_VARS = ['ORBIT_E2E_RPC_BASE', 'ORBIT_E2E_RPC_MAINNET', 'ORBIT_E2E_RPC_HYPEREVM'] as const;

// A URL runs to whitespace, a quote, a bracket that closes it, or a comma/semicolon; a trailing period is prose.
const URL_RE = /\bhttps?:\/\/[^\s"'<>`)}{,;]+/gi;
const LOOPBACK = /^https?:\/\/(?:127\.0\.0\.1|localhost|\[::1\])(?::\d+)?(?:[/?#]|$)/i;

export function scrub(text: string, env: NodeJS.ProcessEnv = process.env): string {
  let out = String(text);
  const secrets = RPC_VARS.map(v => env[v]).filter((v): v is string => !!v && v.trim().length > 0);
  // Longest first, so a value containing another is replaced whole.
  for (const s of secrets.sort((a, b) => b.length - a.length)) out = out.split(s).join('<rpc>');
  return out.replace(URL_RE, m => {
    const trail = /[.]+$/.exec(m)?.[0] ?? '';
    const u = m.slice(0, m.length - trail.length);
    return (LOOPBACK.test(u) ? u : '<rpc>') + trail;
  });
}
