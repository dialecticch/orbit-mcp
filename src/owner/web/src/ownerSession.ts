// sessionStorage is isolated by origin (including port), unlike cookies.
// Never put the owner bearer in a cookie or send it on automatic navigation.
const SESSION_KEY = 'makinax:owner-session';

/// The launch redirect carries the token in the URL FRAGMENT (`#token=`),
/// which never reaches a server, a log or a Referer. An old `?token=` link is
/// still accepted. Either way the token is read once and stripped from the
/// address bar, keeping the rest of the deep link.
export function captureOwnerToken(): string {
  if (typeof location === 'undefined') return '';
  const url = new URL(location.href);
  const hash = new URLSearchParams(url.hash.replace(/^#/, ''));
  const fromHash = hash.get('token');
  const fromQuery = url.searchParams.get('token');
  const offered = fromHash ?? fromQuery;
  let token = offered ?? '';
  try {
    if (offered !== null) sessionStorage.setItem(SESSION_KEY, offered);
    else token = sessionStorage.getItem(SESSION_KEY) ?? '';
  } catch {
    // Restricted storage still permits this visit with the in-memory token.
    // A reload then requires reopening the authenticated owner link.
  }
  if (fromHash !== null || fromQuery !== null) {
    url.searchParams.delete('token');
    hash.delete('token');
    // Keep other fragment content as it was written (e.g. `#review`).
    const rest = hash.toString().replace(/=(?=&|$)/g, '');
    url.hash = rest ? `#${rest}` : '';
    history.replaceState(history.state, '', `${url.pathname}${url.search}${url.hash}`);
  }
  return token;
}
