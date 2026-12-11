/** Secret-bearing bytes stay in this component's memory, never status/storage. */
export interface RecoveryDelivery { id: string; bytes: string }

/** The keys this computer keeps, by role; null when Orbit didn't say (an older Orbit, or unreadable). */
export type RecoveryRoles = ('operator'|'guardian')[] | null;
export async function recoveryStatus(token:string,request:typeof fetch=fetch):Promise<{delivery_revision:string|null;saved_by_user:boolean;retryable:boolean;reason:string|null;downloaded_unix:number|null;roles:RecoveryRoles}> {
  const response=await request('/api/recovery/status',{headers:{Authorization:`Bearer ${token}`},cache:'no-store'});
  if(!response.ok)throw new Error('Could not check the saved backup delivery. Reopen Recovery to retry.');
  const status=await response.json();
  return {delivery_revision:status.can_acknowledge===true&&status.saved_by_user===false&&typeof status.delivery_revision==='string'&&/^[0-9a-f]{64}$/.test(status.delivery_revision)?status.delivery_revision:null,
    saved_by_user:status.saved_by_user===true,retryable:status.retryable===true,reason:typeof status.reason==='string'?status.reason:null,downloaded_unix:Number.isSafeInteger(status.downloaded_unix)&&status.downloaded_unix>0?status.downloaded_unix:null,
    roles:Array.isArray(status.roles)&&status.roles.every((r:unknown)=>r==='operator'||r==='guardian')?status.roles:null};
}

export async function prepareRecovery(token: string, request: typeof fetch = fetch): Promise<RecoveryDelivery> {
  const response = await request('/api/recovery/download', {
    // The browser guards: the page always sends JSON, so a cross-site form cannot.
    method: 'POST', headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' }, body: '{}', cache: 'no-store',
  });
  if (!response.ok) throw new Error('Could not prepare credentials. Try again.');
  const id = response.headers.get('x-recovery-id');
  const bytes = await response.text();
  let bundle;
  try { bundle = JSON.parse(bytes); } catch { throw new Error('The backup is incomplete. Try again.'); }
  const keys = bundle?.keys;
  if (!id || bundle?.format !== 'makinax-recovery-v1' || !Array.isArray(keys) || !keys.length ||
      new Set(keys.map(k => k?.role)).size !== keys.length ||
      keys.some(k => !['operator', 'guardian'].includes(k?.role) ||
        typeof k?.address !== 'string' || !/^0x[0-9a-fA-F]{40}$/.test(k.address) ||
        !k?.keystore || typeof k.keystore !== 'object' || Array.isArray(k.keystore) ||
        typeof k?.passphrase !== 'string' || !k.passphrase.length)) {
    // A protection wallet kept on another device has no key here: the agent's key alone is complete.
    throw new Error('The backup is incomplete. Try again.');
  }
  return { id, bytes };
}

/** The roles a prepared backup holds. */
export function deliveryRoles(delivery: RecoveryDelivery): RecoveryRoles {
  try { return JSON.parse(delivery.bytes).keys.map((key: {role:'operator'|'guardian'}) => key.role); } catch { return null; }
}

export function recoveryPart(delivery: RecoveryDelivery, role: 'operator' | 'guardian', part: 'keystore' | 'passphrase'): string {
  const entry = JSON.parse(delivery.bytes).keys.find((key: {role:string}) => key.role === role);
  if (!entry) throw new Error('That recovery key is unavailable on this host.');
  return part === 'keystore' ? JSON.stringify(entry.keystore, null, 2) : entry.passphrase;
}

export async function copyRecoveryPart(delivery: RecoveryDelivery, role: 'operator' | 'guardian', part: 'keystore' | 'passphrase', clipboard: Pick<Clipboard, 'writeText'> | undefined): Promise<void> {
  if (!clipboard) throw new Error('Clipboard unavailable. Download the backup instead.');
  const value = recoveryPart(delivery, role, part);
  try { await clipboard.writeText(value); }
  catch { throw new Error('Could not copy. Download the backup instead.'); }
}

export function recoveryBlob(delivery: RecoveryDelivery): Blob {
  return new Blob([delivery.bytes], { type: 'application/json' });
}
