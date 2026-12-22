import {callOrbit} from '../transport';
import {useEffect,useRef,useState,type ReactNode} from 'react';
import type {AccessCodeAnswer,AccessCodeRequest,AccessCodeStatus,OnboardingStatus,TermsStatus} from '../api';
import {TermsWords} from '../termsWords';
import {statusArgs} from './statusSource';
import {ResidenceWords,isResidenceCode} from '../residenceWords';

/// While Orbit says an access code is needed, setup opens on this one question: one field, one button, Orbit's own sentence for
/// every answer; on accepted the normal first step follows. If the status can't be read, setup's own screens show (setup actions
/// refuse with access_code_needed until a code is accepted).
/// The same screen carries Orbit's Terms (verbatim, with the link) and the one button "Accept Terms and continue"; that click
/// accepts them. No extra screen, no tick box.
/** How long after a status read ended without an answer it is tried again, so a code Orbit needs is still asked. A read that is
 *  still open is never cut for the next one: on a poor connection an answer takes up to 30 s. */
export const ACCESS_RECHECK_MS=5000;
/** How long one status read may take before it counts as ended. */
export const ACCESS_READ_MS=45_000;
/** The page button, exactly. */
export const TERMS_BUTTON='Accept Terms and continue';
export function AccessCodeGate({chain,token,children,source}:{chain:string;token:string;children:ReactNode;/** When adding a network, the source wallet (named with the chain). */source?:string}){
 const [needed,setNeeded]=useState<boolean|null>(null);
 const [codeNeeded,setCodeNeeded]=useState(true);
 const [terms,setTerms]=useState<TermsStatus|null>(null);
 // An older install recorded its code before the Terms existed; it gets the one-time Terms-only screen.
 const [codeStored,setCodeStored]=useState(false);
 // Orbit's sentence when the last code check was refused for the country; it stands in place of the question.
 const [refused,setRefused]=useState<string|null>(null);
 // Until a read has answered, setup opens (never held up) but the read is tried again by itself.
 const [answered,setAnswered]=useState(false),[round,setRound]=useState(0);
 useEffect(()=>{
  const controller=new AbortController();let left=false,got=answered,again:ReturnType<typeof setTimeout>|undefined;
  const ended=()=>{clearTimeout(limit);if(!left&&!got&&!again)again=setTimeout(()=>setRound(n=>n+1),ACCESS_RECHECK_MS);};
  const limit=setTimeout(()=>{controller.abort();ended();},ACCESS_READ_MS);
  callOrbit('/api/console/get_onboarding_status',{method:'POST',signal:controller.signal,headers:{Authorization:`Bearer ${token}`,'Content-Type':'application/json'},body:JSON.stringify(statusArgs(chain,undefined,source))})
   .then(r=>r.ok?r.json() as Promise<OnboardingStatus>:null)
   .then(body=>{if(left)return;if(body?.access_code){got=true;setAnswered(true);}
    const ask=body?.access_code?.needed===true||body?.terms?.needed===true;
    if(body?.access_code)setRefused(countryRefusal(body.access_code));
    if(ask){setCodeNeeded(body?.access_code?.needed===true);setTerms(body?.terms?.needed?body.terms:null);setCodeStored(!!body?.access_code?.masked);}
    setNeeded(n=>ask?true:n===null?false:n);})
   .catch(()=>{if(!controller.signal.aborted)setNeeded(false);})
   .finally(ended);
  // A slow status read never holds setup up: after 4 s setup opens, and the read still gates it if it answers "needed".
  const slow=setTimeout(()=>setNeeded(n=>n===null?false:n),4000);
  return()=>{left=true;clearTimeout(slow);clearTimeout(limit);clearTimeout(again);controller.abort();};
 },[chain,token,source,round]);
 if(needed===null)return <section className="wizard-loading"><p className="muted" role="status">Opening setup…</p></section>;
 if(!needed)return <>{children}</>;
 // No access-code step (early access off): the Terms ride on the first setup screen that exists.
 if(!codeNeeded&&!codeStored&&terms)return <TermsOnFirstScreen token={token} terms={terms} onAccepted={()=>setNeeded(false)}>{children}</TermsOnFirstScreen>;
 return <AccessCodeStep token={token} terms={terms} codeNeeded={codeNeeded} refused={refused} onAccepted={()=>setNeeded(false)} onLifted={()=>setRound(n=>n+1)}/>;
}

/** Orbit's sentence when its status says the last code check was refused for the country; null otherwise. */
export const countryRefusal=(status?:AccessCodeStatus|null):string|null=>status?.state==='country_not_supported'&&status.message?status.message:null;

/** Orbit's Terms text as served; each address inside it shows as a linked word (`termsWords.tsx`), never as a raw web address. */
export {TERMS_LINK_WORD} from '../termsWords';
/** The plain route for someone without a code (the flow can't continue without one). */
export const NO_CODE_LINE='No code yet? Setup needs one while Orbit is in early access. Ask the Orbit team for a code, then enter it here.';
export function TermsLine({terms}:{terms:TermsStatus}){
 return <p className="wz-small wz-muted" data-terms-version={terms.terms_version} data-terms-hash={terms.text_hash}>
  <TermsWords terms={terms} rel="noreferrer"/>
 </p>;
}

/** The Terms line and "Accept Terms and continue" on top of the first setup screen; the screen below waits
 *  (inert) until the owner accepts, so no step runs before the Terms. No screen of its own. */
export function TermsOnFirstScreen({token,terms,onAccepted,children}:{token:string;terms:TermsStatus;onAccepted:()=>void;children:ReactNode}){
 const [busy,setBusy]=useState(false),[message,setMessage]=useState<string|null>(null);
 const accept=async()=>{
  setBusy(true);setMessage(null);
  try{
   const request:AccessCodeRequest={code:'',terms:{terms_version:terms.terms_version,text_hash:terms.text_hash}};
   const response=await callOrbit('/api/owner/access-code',{method:'POST',headers:{Authorization:`Bearer ${token}`,'Content-Type':'application/json'},body:JSON.stringify(request)});
   const answer=await response.json() as AccessCodeAnswer;
   if(answer.state==='accepted'){onAccepted();return;}
   setMessage(answer.message||'Orbit couldn’t save that. Try again.');
  }catch{setMessage('Orbit couldn’t be reached. Try again.');}
  finally{setBusy(false);}
 };
 // The same quiet card as the access-code step, not loose lines on the page.
 return <>
  <section className="wz-stop" data-stop="terms">
   <h2 className="wz-h">Orbit’s Terms</h2>
   <div className="wz-field" data-terms-first-screen>
    <TermsLine terms={terms}/>
    <div className="wz-actions"><button className="wz-primary" disabled={busy} onClick={()=>void accept()}>{busy?'Checking…':TERMS_BUTTON}</button></div>
    {message&&<p className="wz-small" role="status">{message}</p>}
   </div>
  </section>
  {/* React 18 has no `inert` prop type; the empty-string attribute is the DOM's own form. */}
  <div {...({inert:''} as Record<string,string>)} aria-disabled="true">{children}</div>
 </>;
}

/** Also asked by the setup page itself, before any network is chosen. With `terms`, the Terms
 *  and "Accept Terms and continue" sit on this screen; without a code to ask (`codeNeeded` false), only the Terms.
 *  `refused` is Orbit's sentence when its status says the last code check was refused for the country: the sentence stands
 *  alone (no field, no button, no Terms), also after a reload. Orbit is asked again once each time the screen opens; when the
 *  answer has changed, `onLifted` re-reads the status and the normal screen follows. */
export function AccessCodeStep({token,onAccepted,terms,codeNeeded=true,refused,onLifted}:{token:string;onAccepted:()=>void;terms?:TermsStatus|null;codeNeeded?:boolean;refused?:string|null;onLifted?:()=>void}){
 const [code,setCode]=useState('');
 const [busy,setBusy]=useState(false);
 const [message,setMessage]=useState<string|null>(null);
 // The catalog asks the owner to confirm their country first: Orbit's sentence with its link; the code stays in the field.
 const [residence,setResidence]=useState<{message:string;link?:string}|null>(null);
 // Setup can't start from this country: Orbit's sentence stands alone.
 const [unavailable,setUnavailable]=useState<string|null>(refused??null);
 useEffect(()=>{setUnavailable(refused??null);},[refused]);
 const withTerms=!!terms?.needed;
 const post=async(request:AccessCodeRequest)=>{
  const response=await callOrbit('/api/owner/access-code',{method:'POST',headers:{Authorization:`Bearer ${token}`,'Content-Type':'application/json'},body:JSON.stringify(request)});
  return await response.json() as AccessCodeAnswer;
 };
 // A refusal Orbit remembered is asked again once per opening of this screen (never in a loop), without anything typed.
 const asked=useRef(false);
 useEffect(()=>{
  if(!refused||asked.current)return;
  asked.current=true;
  let live=true;
  void post({code:''}).then(answer=>{
   if(!live||!answer?.state||answer.state==='country_not_supported'||answer.state==='try_later'||answer.state==='slow_down')return;
   setUnavailable(null);
   // Accepted with no Terms left to ask: setup goes on. Otherwise the status says what this screen shows next.
   if(answer.state==='accepted'&&!withTerms)onAccepted();else (onLifted??onAccepted)();
  }).catch(()=>{});
  return()=>{live=false;};
 },[refused]);
 const submit=async(e:{preventDefault():void})=>{
  e.preventDefault();
  const typed=code.trim();
  if(codeNeeded&&!typed){setMessage('Enter your access code.');return;}
  setBusy(true);setMessage(null);setResidence(null);
  try{
   const request:AccessCodeRequest={code:codeNeeded?typed:''};
   if(withTerms)request.terms={terms_version:terms!.terms_version,text_hash:terms!.text_hash};
   const answer=await post(request);
   if(answer.state==='accepted'){onAccepted();return;}
   if(answer.state==='country_not_supported'&&answer.message){asked.current=true;setUnavailable(answer.message);return;}
   if(isResidenceCode(answer.state)&&answer.message){setResidence({message:answer.message,link:answer.link});return;}
   setMessage(answer.message||'That code didn’t work. Check it and try again.');
  }catch{setMessage('Orbit couldn’t be reached. Try again.');}
  finally{setBusy(false);}
 };
 if(unavailable)return <section className="wz-stop" data-stop="access-code" data-access-state="country_not_supported">
  <p className="wz-lede" role="status">{unavailable}</p>
 </section>;
 return <section className="wz-stop" data-stop="access-code">
  <h2 className="wz-h">{codeNeeded?'Do you have an Orbit access code?':'Orbit’s Terms'}</h2>
  <form className="wz-field" onSubmit={submit} noValidate>
   {codeNeeded&&<label className="wz-label sr-only" htmlFor="orbit-access-code">Access code</label>}
   <div className="wz-actions">
    {codeNeeded&&<input id="orbit-access-code" className="wz-input" value={code} onChange={e=>setCode(e.target.value)} placeholder="ORB-XXXX-XXXX" autoComplete="one-time-code" autoCapitalize="characters" spellCheck={false} disabled={busy} autoFocus/>}
    <button className="wz-primary" type="submit" disabled={busy}>{busy?'Checking…':withTerms?TERMS_BUTTON:'Continue'}</button>
   </div>
   {withTerms&&<TermsLine terms={terms!}/>}
   {residence&&<ResidenceWords message={residence.message} link={residence.link}/>}
   {message&&<p className="wz-small" role="status">{message}</p>}
   {codeNeeded&&<p className="wz-small wz-muted" data-no-code>{NO_CODE_LINE}</p>}
  </form>
 </section>;
}
