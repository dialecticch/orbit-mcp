import {getAddress} from 'viem';

/** A wallet the check compares against: one of the person's own Orbit wallets, or one already on a send list. */
export interface KnownWallet {address:string;kind:'own'|'listed';network?:string;id?:string}

export type AddressCode =
 |'empty'            // nothing typed
 |'partial'          // 0x and fewer than 40 hex characters so far; `length` says how many
 |'no_0x'            // does not start with 0x
 |'bad_characters'   // something other than 0-9 a-f after 0x
 |'too_long'         // more than 40 characters after 0x
 |'zero_address'     // 0x000…0
 |'checksum_typo'    // mixed case that fails EIP-55: a character was changed
 |'own_wallet'       // one of the person's own Orbit wallets
 |'already_listed'   // already on this network's list
 |'look_alike'       // same first 4 and last 4 after 0x as a known wallet, but a different address
 |'ok';

export interface AddressResult {
 code:AddressCode;
 /** refused: can't be used. confirm: usable only after the person compares (look-alike). ok: usable. typing: not finished. */
 verdict:'typing'|'refused'|'confirm'|'ok';
 /** Lowercase 0x address once it is well formed. */
 address?:string;
 /** Checksummed form, for showing it in full. */
 display?:string;
 /** partial: how many hex characters after 0x so far. too_long: how many there are. */
 length?:number;
 /** own_wallet, already_listed, look_alike: the wallet it matched. */
 match?:KnownWallet;
 /** look_alike: positions (0-41 in the 0x string) where the two differ, for marking. */
 differs?:number[];
 /** ok: other networks where this address is already listed (same limits apply there). */
 alsoListedOn?:string[];
}

const lower=(a:string)=>a.trim().toLowerCase();

/** Shape only, no network: the order matches the draft (settings4 form0x). */
export function addressShape(raw:string):AddressResult {
 const t=raw.trim(),h=t.slice(2);
 if(!t)return {code:'empty',verdict:'typing'};
 if(!/^0(x|$)/i.test(t))return {code:'no_0x',verdict:'refused'};
 if(/[^0-9a-f]/i.test(h))return {code:'bad_characters',verdict:'refused'};
 if(h.length<40)return {code:'partial',verdict:'typing',length:h.length};
 if(h.length>40)return {code:'too_long',verdict:'refused',length:h.length};
 if(/^0+$/.test(h))return {code:'zero_address',verdict:'refused'};
 const a='0x'+h.toLowerCase(),display=getAddress(a);
 if(/[a-f]/.test(h)&&/[A-F]/.test(h)&&display.slice(2)!==h)return {code:'checksum_typo',verdict:'refused'};
 return {code:'ok',verdict:'ok',address:a,display};
}

/** Positions where two 0x addresses differ, ignoring case. */
export function differences(a:string,b:string):number[] {
 const x=lower(a),y=lower(b),out:number[]=[];
 for(let i=0;i<Math.max(x.length,y.length);i++)if(x[i]!==y[i])out.push(i);
 return out;
}
const looksLike=(a:string,b:string)=>a!==b&&a.slice(2,6)===b.slice(2,6)&&a.slice(-4)===b.slice(-4);

/** The full check for a receiving wallet on `network`. `known` holds the person's own Orbit wallets (all networks)
 * and every listed wallet (with its network). Order: shape, own wallet, already listed here, look-alike, ok. */
export function checkReceivingAddress(raw:string,network:string,known:KnownWallet[]):AddressResult {
 const s=addressShape(raw);
 if(s.code!=='ok')return s;
 const a=s.address!;
 const own=known.find(k=>k.kind==='own'&&lower(k.address)===a);
 if(own)return {...s,code:'own_wallet',verdict:'refused',match:own};
 const here=known.find(k=>k.kind==='listed'&&k.network===network&&lower(k.address)===a);
 if(here)return {...s,code:'already_listed',verdict:'refused',match:here};
 const like=known.find(k=>looksLike(lower(k.address),a));
 if(like)return {...s,code:'look_alike',verdict:'confirm',match:like,differs:differences(a,like.address)};
 const also=[...new Set(known.filter(k=>k.kind==='listed'&&k.network!==network&&lower(k.address)===a).map(k=>k.network!))];
 return also.length?{...s,alsoListedOn:also}:s;
}
