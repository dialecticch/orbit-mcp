// Orbit's Terms for an install set up before they existed.
// A quiet banner on every console page until they are accepted (it never blocks anything), and the same
// Terms line and button inside the checkout card, where a paid plan needs them first. Both accept through
// the existing owner route (`POST /api/owner/access-code` with the Terms only), exactly like first setup.
import {useState} from 'react';
import {TOKEN,type TermsStatus} from '../api';
import {Notice} from './ui';
import {forgetReads} from '../sharedReads';
import {TermsWords} from '../termsWords';

/** The banner's words, exactly (`terms::PENDING_BANNER`). */
export const TERMS_BANNER='Please review and accept Orbit’s Terms';
/** The page button, exactly (`terms::PAGE_BUTTON`). */
export const TERMS_ACCEPT='Accept Terms and continue';
const TRY_AGAIN='Orbit couldn’t save that. Try again.';

/** Accept the Terms the page showed (their version and hash); `null` when recorded, else the plain words. */
export async function acceptTerms(terms:Pick<TermsStatus,'terms_version'|'text_hash'>,f:typeof fetch=fetch):Promise<string|null> {
 try{
  const res=await f('/api/owner/access-code',{method:'POST',headers:{Authorization:`Bearer ${TOKEN}`,'Content-Type':'application/json'},
   body:JSON.stringify({code:'',terms:{terms_version:terms.terms_version,text_hash:terms.text_hash}})});
  const b=await res.json().catch(()=>({})) as {state?:string;message?:string};
  if(b.state!=='accepted')return b.message||TRY_AGAIN;
  forgetReads();return null;
 }catch{return 'Orbit couldn’t be reached. Try again.';}
}

/** Orbit's Terms text as served; each address inside it shows as a linked word (`termsWords.tsx`). */
export function TermsText({terms}:{terms:Pick<TermsStatus,'owner_words'|'terms_url'|'privacy_url'>}) {
 return <TermsWords terms={terms}/>;
}

/** The Terms line and its one button; `onAccepted` runs once they are recorded. */
export function TermsAccept({terms,onAccepted,accept=acceptTerms}:{terms:TermsStatus;onAccepted:()=>void;accept?:typeof acceptTerms}) {
 const [busy,setBusy]=useState(false),[say,setSay]=useState<string|null>(null);
 const press=async()=>{setBusy(true);setSay(null);try{const r=await accept(terms);if(r===null)onAccepted();else setSay(r);}finally{setBusy(false);}};
 return <span className="v-co" data-terms-accept data-terms-version={terms.terms_version}>
  <span className="v-small"><TermsText terms={terms}/></span>
  <span className="v-pk-tags"><button type="button" className="v-btn primary" disabled={busy} onClick={()=>void press()}>{busy?'Working…':TERMS_ACCEPT}</button></span>
  {say&&<span className="v-small" role="status">{say}</span>}
 </span>;
}

/** The quiet banner: shown while Orbit says the Terms are pending; gone once accepted. Never blocks the page. */
/** Whether the banner shows. */
export const termsPending=(terms:TermsStatus|null|undefined):terms is TermsStatus=>!!terms&&terms.pending!==false;
export function TermsBanner({terms,onAccepted,accept=acceptTerms}:{terms:TermsStatus|null|undefined;onAccepted:()=>void;accept?:typeof acceptTerms}) {
 const [done,setDone]=useState(false);
 if(!termsPending(terms)||done)return null;
 return <div data-terms-banner><Notice><strong className="v-pk-strong">{TERMS_BANNER}</strong>{' '}
  <TermsAccept terms={terms} accept={accept} onAccepted={()=>{setDone(true);onAccepted();}}/></Notice></div>;
}
