// Money moving between networks, from `health_check.reliability.bridge_transfers`.
// Overview shows one line per transfer still on its way, in Orbit's own words (`words`, `why`), plus who
// claims it (`claimed_by_words`) and, only when nobody can, what to do (`next`). Nothing to sign here: a
// claim needs no owner signature. Shown only while a transfer is in flight; a finished one ("claimed") is not.
import {chainName} from './ChainIcon';
import {Card,CardHead} from './ui';

export interface Transfer {id:string;from:string;to:string;words:string;why:string|null;claimedBy:string|null;next:string|null}

const text=(v:unknown):string|null=>typeof v==='string'&&v.trim()?v.trim():null;

/** The transfers still on their way in a `health_check` answer, in Orbit's order. A malformed row is skipped. */
export function transfersOf(health:unknown):Transfer[] {
 const rows=(health as {reliability?:{bridge_transfers?:unknown}}|null)?.reliability?.bridge_transfers;
 if(!Array.isArray(rows))return [];
 return rows.flatMap(r=>{
  const row=r as Record<string,unknown>|null;
  const id=text(row?.op_id),from=text(row?.from),to=text(row?.to),words=text(row?.words),state=text(row?.state);
  if(!id||!from||!to||!words||state==='claimed')return [];
  return [{id,from,to,words,why:text(row?.why),claimedBy:text(row?.claimed_by_words),next:text(row?.next)}];
 });
}

/** One line per transfer still on its way. Nothing when none is. */
export function TransfersSection({transfers}:{transfers:Transfer[]|null}) {
 if(!transfers?.length)return null;
 const one=transfers.length===1?transfers[0]:null;
 const title=one?`Moving money to ${chainName(one.to)}`:'Money moving between networks';
 // Who claims them, said once when every transfer has the same claimer and nobody needs to act.
 const shared=transfers.every(t=>!t.next&&t.claimedBy&&t.claimedBy===transfers[0].claimedBy)?transfers[0].claimedBy:null;
 return <Card as="section" className="v-span-3 v-transfers" aria-labelledby="transfers-title" data-transfers="">
  <CardHead id="transfers-title" title={title} sub={shared??undefined}/>
  <div className="v-card-body">
   <ul className="op-onchain-lines">{transfers.map(t=><li key={t.id} data-transfer={t.id}>
    <span>
     {!one&&<strong>{`${chainName(t.from)} to ${chainName(t.to)}: `}</strong>}
     {t.words}{t.why&&<> {t.why}</>}
     {!shared&&t.claimedBy&&!t.next&&<span className="small muted"> {t.claimedBy}</span>}
    </span>
    {t.next&&<p className="small">{t.claimedBy&&<>{t.claimedBy} </>}{t.next}</p>}
   </li>)}</ul>
  </div>
 </Card>;
}
