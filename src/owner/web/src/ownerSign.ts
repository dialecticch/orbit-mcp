// DIA-3418: a page action that approves, loosens or releases a secret needs the owner's wallet, not
// only this page's token (any program running as you can read the token). The server refuses such a
// request with 403 `owner_signature_required`. This wrapper then asks the owner to confirm (the
// confirm card signs in place with the connected wallet, or on the public signing page) and repeats
// exactly the same request, once, with the signature. One place for every caller: window.fetch.
import {TOKEN} from './api';

export const OWNER_SIGNATURE_HEADER = 'x-orbit-owner-signature';
export const OWNER_SIGN_BEGIN = '/api/owner-sign/begin';
/** Fired once the owner has signed a request and it is sent again with the signature. `detail.path`. */
export const OWNER_SIGNED_EVENT = 'orbit:owner-signed';
const REQUIRED = 'owner_signature_required';

/** What the confirm card needs to ask, and how it answers: the header value, or `null` when the owner cancels. */
export interface OwnerSignRequest {
  path: string;
  /** The exact body text the request sends ('' when it sends none). */
  body: string;
  resolve: (proof: string | null) => void;
}

type Listener = (r: OwnerSignRequest) => void;
let listener: Listener | null = null;

/** The confirm card registers here; one at a time. */
export function onOwnerSign(l: Listener | null) {
  listener = l;
}

function askOwner(path: string, body: string): Promise<string | null> {
  return new Promise((resolve) => {
    if (!listener) return resolve(null);
    listener({path, body, resolve});
  });
}

/** The question Orbit asks for one request. */
export interface OwnerQuestion {
  sentence: string;
  message_to_sign: string;
  signing_link: string;
  confirm: string;
  expires_at: number;
}

/** The browser's own fetch, never the wrapper (the wrapper keeps it at install). */
function nativeFetch(...args: Parameters<typeof fetch>): Promise<Response> {
  const w = typeof window !== 'undefined' ? (window as unknown as {__orbitNativeFetch?: typeof fetch}) : undefined;
  return (w?.__orbitNativeFetch ?? fetch)(...args);
}

/** Ask Orbit for the question for `path` + `body` (nothing changes). Throws the plain refusal. */
export async function beginOwnerSign(path: string, body: string): Promise<OwnerQuestion> {
  const res = await nativeFetch(OWNER_SIGN_BEGIN, {
    method: 'POST',
    cache: 'no-store',
    headers: {Authorization: `Bearer ${TOKEN}`, 'Content-Type': 'application/json'},
    body: JSON.stringify({path, body}),
  });
  const json = await res.json().catch(() => ({}));
  if (!res.ok || typeof json?.message_to_sign !== 'string' || typeof json?.confirm !== 'string') {
    throw new Error(typeof json?.error === 'string' ? json.error : 'Orbit couldn’t prepare this confirmation. Nothing was changed. Try again.');
  }
  return json as OwnerQuestion;
}

function b64url(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let s = '';
  for (const b of bytes) s += String.fromCharCode(b);
  return btoa(s).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

/** The header value carrying the owner's answer. */
export function ownerProof(q: Pick<OwnerQuestion, 'confirm'>, signature: string, signerAddress?: string): string {
  return b64url(JSON.stringify({
    confirm: q.confirm,
    signature: signature.trim(),
    ...(signerAddress?.trim() ? {signer_address: signerAddress.trim()} : {}),
  }));
}

function samePagePath(input: RequestInfo | URL): string | null {
  const raw = typeof input === 'string' ? input : input instanceof URL ? input.href : null;
  if (raw === null) return null;
  try {
    const url = new URL(raw, window.location.href);
    return url.origin === window.location.origin ? url.pathname : null;
  } catch {
    return null;
  }
}

/** Repeat a request refused for the owner's signature once, with it. Anything else passes through. */
export async function ownerSignFetch(input: RequestInfo | URL, init?: RequestInit): Promise<Response> {
  const first = await nativeFetch(input, init);
  if (first.status !== 403 || (init?.method ?? 'GET').toUpperCase() !== 'POST') return first;
  const body = init?.body == null ? '' : typeof init.body === 'string' ? init.body : null;
  const path = samePagePath(input);
  if (body === null || path === null) return first;
  const code = await first.clone().json().then((b) => b?.code, () => null);
  if (code !== REQUIRED) return first;
  const proof = await askOwner(path, body);
  if (!proof) return first;
  // The owner has signed: the request now goes out with the signature. A caller that waits on it
  // (the review card) can say so from here on, not before.
  // Only a notice: a window without events (some tests stub one) still sends the signed request.
  if (typeof window?.dispatchEvent === 'function') window.dispatchEvent(new CustomEvent(OWNER_SIGNED_EVENT, {detail: {path}}));
  const headers = new Headers(init?.headers);
  headers.set(OWNER_SIGNATURE_HEADER, proof);
  return nativeFetch(input, {...init, headers});
}

// After a reload the open confirm card comes back while its confirmation is still valid (the
// plan's "What the owner sees"). Kept in this tab's sessionStorage: the question Orbit asked (its
// confirm id and words) and the request to send again. Never a signature, never the token. A
// request that carries a credential (an API key, a connection URL) or answers with a file is not
// kept: after a reload the owner starts it again.
const OPEN_KEY = 'orbit:owner-sign-open';
const NOT_KEPT = ['/api/settings/safe-service', '/api/settings/rpcs', '/api/recovery/download'];

/** A confirm card left open, as kept for a reload. */
export interface OpenOwnerSign {
  path: string;
  body: string;
  q: OwnerQuestion;
}

export function keepsAcrossReload(path: string): boolean {
  return path.startsWith('/api/') && !NOT_KEPT.includes(path);
}

function storage(): Storage | null {
  try {
    return typeof sessionStorage === 'undefined' ? null : sessionStorage;
  } catch {
    return null;
  }
}

/** Keep the open card for a reload. Without storage nothing is kept and nothing fails. */
export function keepOpen(open: OpenOwnerSign) {
  if (!keepsAcrossReload(open.path)) return forgetOpen();
  const {sentence, message_to_sign, signing_link, confirm, expires_at} = open.q;
  try {
    storage()?.setItem(OPEN_KEY, JSON.stringify({path: open.path, body: open.body, q: {sentence, message_to_sign, signing_link, confirm, expires_at}}));
  } catch {
    // Full or blocked storage: the card simply won't come back after a reload.
  }
}

export function forgetOpen() {
  try {
    storage()?.removeItem(OPEN_KEY);
  } catch {
    // Nothing kept, nothing to forget.
  }
}

/** The card left open before a reload, if its confirmation is still valid; anything else is dropped. */
export function openAfterReload(now = Date.now()): OpenOwnerSign | null {
  let raw: string | null = null;
  try {
    raw = storage()?.getItem(OPEN_KEY) ?? null;
  } catch {
    return null;
  }
  if (!raw) return null;
  try {
    const o = JSON.parse(raw);
    const q = o?.q;
    const ok =
      typeof o?.path === 'string' && keepsAcrossReload(o.path) && typeof o?.body === 'string' &&
      typeof q?.sentence === 'string' && typeof q?.message_to_sign === 'string' && typeof q?.signing_link === 'string' &&
      typeof q?.confirm === 'string' && typeof q?.expires_at === 'number' && q.expires_at * 1000 > now;
    if (ok) return {path: o.path, body: o.body, q};
  } catch {
    // Unreadable: dropped below.
  }
  forgetOpen();
  return null;
}

/** Send a request kept across a reload, once, with the owner's answer. */
export function sendAgain(open: Pick<OpenOwnerSign, 'path' | 'body'>, proof: string): Promise<Response> {
  return nativeFetch(open.path, {
    method: 'POST',
    cache: 'no-store',
    headers: {Authorization: `Bearer ${TOKEN}`, 'Content-Type': 'application/json', [OWNER_SIGNATURE_HEADER]: proof},
    ...(open.body ? {body: open.body} : {}),
  });
}

/** Route every same-page POST through the wrapper. Called once at boot, before any request. */
export function installOwnerSign() {
  if (typeof window === 'undefined') return;
  const w = window as unknown as {fetch: typeof fetch & {ownerSign?: boolean}; __orbitNativeFetch?: typeof fetch};
  if (w.fetch.ownerSign) return;
  w.__orbitNativeFetch = w.fetch.bind(window);
  w.fetch = Object.assign(ownerSignFetch, {ownerSign: true});
}

/** The connected wallet to name next to a signature it made, or nothing. A plain 65-byte signature is
 *  checked by recovering its key, which needs no name. Any other shape (a smart wallet's wrapped
 *  signature, such as a Coinbase account upgraded under EIP-7702) can only be checked by asking the
 *  account itself, so Orbit is told which account signed. Naming it for plain signatures too would make
 *  Orbit's check depend on a second network connection it doesn't need (F-CB7702). */
export function signerHint(signature: string, connected?: string | null): string | undefined {
  if (!connected) return undefined;
  return /^0x[0-9a-fA-F]{130}$/.test(signature.trim()) ? undefined : connected;
}
