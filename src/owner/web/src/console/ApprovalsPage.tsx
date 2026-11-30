// The Approvals page (route page 'approvals'): layout only. App.tsx builds every tool on it (BatchPanel,
// TargetsPanel, MandatePanel, the pending proposals, GlobalMandatePanel, and SignCeremony or the review adapter
// for a review link) and passes them in; this file adds the page head, the cards and a notice pointing to "Changes to approve".
import type {ReactNode} from 'react';
import {Card,CardHead,Notice,PageHead} from './ui';
import './ui/pages-approvals.css';

export interface ApprovalsPageProps {
 /** Back to where the owner came from, when the link carried it. */
 onReturn?:()=>void;
 /** Opens "Changes to approve". */
 onOpenChanges:()=>void;
 /** A review link (proposal or saved review): only this is shown. */
 review?:ReactNode;
 /** The tools, in display order. Absent ones are skipped. */
 batch?:ReactNode;targets?:ReactNode;noSafe?:ReactNode;mandate:ReactNode;pending:ReactNode;globalMandate:ReactNode;
}
export function ApprovalsPage({onReturn,onOpenChanges,review,batch,targets,noSafe,mandate,pending,globalMandate}:ApprovalsPageProps) {
 return <div className="v-approvals-page" data-page="approvals">
  <PageHead title="Approvals" actions={onReturn&&<button type="button" className="v-btn ghost" onClick={onReturn}>Return to previous page</button>}/>
  <Notice action={<button type="button" className="v-btn" onClick={onOpenChanges}>Open Changes to approve</button>}>Changes waiting for your approval now collect in Changes to approve, so you approve them together. The tools below stay here.</Notice>
  {review?<Card as="section" aria-label="Review" className="v-approvals-review"><div className="v-card-body v-legacy">{review}</div></Card>:<>
   <Card as="section" aria-labelledby="ap-batch"><CardHead id="ap-batch" title="Wallet configuration" sub={noSafe}/>{batch&&<div className="v-card-body v-legacy">{batch}</div>}</Card>
   {targets&&<Card as="section" className="v-approvals-more"><div className="v-card-body v-legacy">{targets}</div></Card>}
   <Card as="section" className="v-approvals-more"><div className="v-card-body v-legacy">{mandate}</div></Card>
   <Card as="section" className="v-approvals-pending"><div className="v-card-body v-legacy">{pending}</div></Card>
   <Card as="section" className="v-approvals-global"><div className="v-card-body v-legacy">{globalMandate}</div></Card>
  </>}
 </div>;
}
