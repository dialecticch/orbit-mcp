// A permission update your agent prepared (compose_root) waits for the owner; Pending changes shows it with the Safe
// app link and the file to import, exactly as Orbit saved its review.
import type {OnboardingStatus} from '../api';
import {checkoutSafeUrl} from './PendingChangesPanel';

export type RootUpdateHandoff=Extract<NonNullable<NonNullable<OnboardingStatus['batch_prerequisites']>['root_update']>,{state:'waiting'}>;

/** The waiting update for `safe` in this status, or null. */
export function waitingRootUpdate(status:OnboardingStatus|null,safe:string):RootUpdateHandoff|null{
 const p=status?.batch_prerequisites;
 return status?.safe===safe&&p?.machine===safe&&p.root_update?.state==='waiting'&&p.root_update.tx_builder_json!=null?p.root_update:null;
}

export function PendingRootUpdateCard({update,safe}:{update:RootUpdateHandoff;safe:string}){
 const link=checkoutSafeUrl(update.primary_action?.url);
 const download=()=>{const url=URL.createObjectURL(new Blob([JSON.stringify(update.tx_builder_json,null,2)],{type:'application/json'}));const a=document.createElement('a');a.href=url;a.download=`${safe}-permission-update.json`;a.click();setTimeout(()=>URL.revokeObjectURL(url),1000);};
 return <section className="pending-root-update" data-pending="root-update">
  <h3>A permission update is waiting for you.</h3>
  {update.owner_sentence?<p data-update-sentence>{update.owner_sentence}</p>:null}
  <p>Your agent prepared it. Approve it in your Safe app; nothing changes until you do.</p>
  <p className="small muted">In the Safe app, open Transaction Builder and import the file.</p>
  <div className="actions">
   {link&&<a className="primary" href={link} target="_blank" rel="noreferrer">Open Safe app</a>}
   <button className={link?undefined:'primary'} onClick={download}>Download the file</button>
  </div>
 </section>;
}
