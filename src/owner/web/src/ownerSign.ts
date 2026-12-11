// DIA-3418: a page action that approves, loosens or releases a secret needs the owner's wallet, not
// only this page's token (any program running as you can read the token). The server refuses such a
// request with 403 `owner_signature_required`. This wrapper then asks the owner to confirm (the
// confirm card signs in place with the connected wallet, or on the public signing page) and repeats
// exactly the same request, once, with the signature. One place for every caller: window.fetch.
import {TOKEN} from './api';

export const OWNER_SIGNATURE_HEADER = 'x-orbit-owner-signature';
export const OWNER_SIGN_BEGIN = '/api/owner-sign/begin';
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
  const headers = new Headers(init?.headers);
  headers.set(OWNER_SIGNATURE_HEADER, proof);
  return nativeFetch(input, {...init, headers});
}

/** Route every same-page POST through the wrapper. Called once at boot, before any request. */
export function installOwnerSign() {
  if (typeof window === 'undefined') return;
  const w = window as unknown as {fetch: typeof fetch & {ownerSign?: boolean}; __orbitNativeFetch?: typeof fetch};
  if (w.fetch.ownerSign) return;
  w.__orbitNativeFetch = w.fetch.bind(window);
  w.fetch = Object.assign(ownerSignFetch, {ownerSign: true});
}
