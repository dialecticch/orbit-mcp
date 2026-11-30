import {addressUrl} from '../wizard/Address';
/** An address in full, linked to its block explorer page when the network has one. */
export function AddressLink({chain,value}:{chain:string|number|null;value:string}) {
 const href=addressUrl(chain,value);
 return href?<a className="v-addr v-link" href={href} target="_blank" rel="noreferrer">{value}<span className="v-sr"> (opens the block explorer)</span></a>:<span className="v-addr">{value}</span>;
}
