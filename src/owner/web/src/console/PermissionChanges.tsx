import {Address} from '../wizard/Address';
import {gasEvery} from '../wizard/gasEvery';
export type TransferPermission =
 | {kind:'native_fixed';recipient:string;role:string|null;wrapped_token:string;forwarder:string;amount_base_units:string;min_interval_seconds?:number|null}
 | {kind:'erc20';recipient:string;token:string};
export interface PermissionSnapshot {root:string;transfers:TransferPermission[];unverified_actions:string[]}
export interface PermissionReview {before:PermissionSnapshot;requested:PermissionSnapshot;native_symbol:string|null;gas_revision:string|null;erc20_revision:string|null}
const key=(p:TransferPermission)=>JSON.stringify([p.kind,p.recipient.toLowerCase(),p.kind==='erc20'?p.token.toLowerCase():p.wrapped_token.toLowerCase(),p.kind==='native_fixed'?p.forwarder.toLowerCase():'']);
function fixedAmount(raw:string,symbol:string|null):string {
 if(!/^(0|[1-9][0-9]*)$/.test(raw))return 'Amount unavailable';
 if(!symbol)return `${raw} base units per call`;
 const amount=BigInt(raw),scale=10n**18n,fraction=String(amount%scale).padStart(18,'0').replace(/0+$/,'');
 return `${amount/scale}${fraction?'.'+fraction:''} ${symbol} per call`;
}
function amounts(entries:TransferPermission[],symbol:string|null):string {
 if(!entries.length)return 'No permission';
 if(entries[0].kind==='erc20')return 'Amount chosen per call · Repeatable';
 return [...new Set(entries.flatMap(p=>p.kind==='native_fixed'?[fixedAmount(p.amount_base_units,symbol)+(p.min_interval_seconds?`, at most once every ${gasEvery(p.min_interval_seconds)}`:'')]:[]))].sort().join('; ');
}
export function PermissionChanges({review}:{review:PermissionReview}) {
 const rows=new Map<string,{entry:TransferPermission;before:TransferPermission[];requested:TransferPermission[]}>();
 for(const side of ['before','requested'] as const)for(const entry of review[side].transfers){const id=key(entry),row=rows.get(id)??{entry,before:[],requested:[]};row[side].push(entry);if(side==='requested')row.entry=entry;rows.set(id,row);}
 const changed=[...rows.values()].filter(row=>amounts(row.before,review.native_symbol)!==amounts(row.requested,review.native_symbol));
 const unknown=[...new Set([...review.before.unverified_actions,...review.requested.unverified_actions])];
 return <section aria-label="Reviewed transfer permissions"><h4>Transfer permissions</h4>
  {changed.length?changed.map((row,i)=><div className="pending-preview-item" key={i}><div><strong>{row.entry.kind==='native_fixed'?`${row.entry.role??'Recipient'} top-up`:'Token transfer'}</strong>
   <dl className="readable-details"><div><dt>Before</dt><dd>{amounts(row.before,review.native_symbol)}</dd></div><div><dt>Requested</dt><dd>{amounts(row.requested,review.native_symbol)}</dd></div></dl>
   <p className="small muted">{row.entry.kind==='native_fixed'?(row.entry.min_interval_seconds?`Fixed amount each call, at most once every ${gasEvery(row.entry.min_interval_seconds)} for this wallet.`:'Fixed amount each call; repeatable.'):'Token and recipient are fixed. This permission adds no amount or cumulative cap.'}</p>
   <div><dl className="readable-details"><div><dt>Recipient</dt><dd><Address value={row.entry.recipient} label="Recipient"/></dd></div><div><dt>{row.entry.kind==='native_fixed'?'Wrapped token':'Token'}</dt><dd><Address value={row.entry.kind==='native_fixed'?row.entry.wrapped_token:row.entry.token} label="Token"/></dd></div>{row.entry.kind==='native_fixed'&&<div><dt>Forwarder</dt><dd><Address value={row.entry.forwarder} label="Forwarder"/></dd></div>}</dl></div>
  </div></div>):<p className="small muted">Decoded transfer permissions are unchanged.</p>}
  {!!unknown.length&&<section role="status"><h4>Other transfer instructions need review</h4><p>These instructions could not be summarized as fixed top-ups or token transfers.</p><ul>{unknown.map(name=><li key={name}>{name}</li>)}</ul></section>}

 </section>;
}
