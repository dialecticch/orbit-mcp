// The checkout card (Billing > Change plan > plan). Country first (pre-filled from where the person connects),
// then email, the plan details exactly as the billing service wrote them, the Terms link, and "Subscribe and pay
// <price>"; under it the grey withdrawal line, for every country (the line Orbit sends with the checkout: billing's
// own, or Orbit's when billing sent none; the page never decides it); the address field only when the countries
// disagree. When no checkout is needed (done for this plan, or no billing service), it is a plain Continue.
// Automatic renewal, when Orbit offers it, is one step before all of that (RenewalStep): approved or declined, the
// checkout then starts by itself, and the plan details say whether the payment repeats.
//
// A closed country is said before the email is asked, in billing's words only. The country field stays editable, and a
// different country starts the checkout for it (billing checks it first, and the details shown are those for that country).
// `mode="country"` is Billing's "Country of residence · Change": the country field and "Confirm" (plus the address
// when the countries disagree). Nothing to pay, so no email: billing's own question is shown verbatim (with the
// updated plan details and the 14-day line when the new country is taxed differently).
import {COUNTRIES,countryCode,countryName} from './countries';
import {useEffect,useState,type ReactNode} from 'react';
import {Notice} from './ui';
import {TermsAccept} from './TermsAccept';
import type {TermsStatus} from '../api';
import type {RenewalTerms} from './RenewalStep';
import {READ_LINE,TRY_SHORTLY,payLabel,payPress,startCheckout,type CheckoutAnswer,type CheckoutStart} from './checkout';

/** Only an https link is rendered as a link; anything else stays plain text. */
export const safeLink=(u:string)=>/^https:\/\/[^\s/?#]+/.test(u)&&!/[\s\u0000-\u001f]/.test(u);
const code=(c:string)=>countryCode(c);

type Phase='ask'|'loading'|'continue'|'form'|'closed'|'stop'|'trouble'|'terms'|'renewal';

export function CheckoutCard({safe,tier,price,onReady,onCancel,onStop,start=startCheckout,press=payPress,mode='plan',renewal}:{
  safe:string;tier:'basic'|'pro';price:string|null;onReady:(r?:CheckoutAnswer)=>void;onCancel?:()=>void;
  start?:(safe:string,tier:'basic'|'pro',country?:string)=>Promise<CheckoutStart>;press?:typeof payPress;
  mode?:'plan'|'country';
  /** The automatic-renewal step, shown before the plan details when Orbit offers it; `done` starts the checkout. */
  renewal?:(terms:RenewalTerms,done:()=>void)=>ReactNode;
  /** An answer that ends this card with words only. When given, the caller shows them and the card is not left standing. */
  onStop?:(words:string)=>void;
}) {
  const countryMode=mode==='country';
  const [phase,setPhase]=useState<Phase>(countryMode?'ask':'loading'),[tick,setTick]=useState(0);
  // The country the checkout was asked for (undefined: the pre-filled one).
  const [asked,setAsked]=useState<string|undefined>(undefined),[startedFor,setStartedFor]=useState<string|null>(null);
  const [co,setCo]=useState<CheckoutStart|null>(null),[words,setWords]=useState(''),[hash,setHash]=useState('');
  const [line,setLine]=useState<string|null>(null),[email,setEmail]=useState(''),[country,setCountry]=useState('');
  const [address,setAddress]=useState(''),[needsAddress,setNeedsAddress]=useState(false);
  const [notice,setNotice]=useState<string|null>(null),[say,setSay]=useState(''),[busy,setBusy]=useState(false);
  const [terms,setTerms]=useState<TermsStatus|null>(null),[offer,setOffer]=useState<RenewalTerms|null>(null);
  const stop=(words:string)=>{if(onStop)onStop(words);else{setSay(words);setPhase('stop');}};
  useEffect(()=>{
    if(countryMode&&!asked){setPhase('ask');return;}
    let alive=true;setPhase('loading');setNotice(null);setNeedsAddress(false);
    start(safe,tier,asked).then(s=>{
      if(!alive)return;
      // A paid plan needs Orbit's Terms first; accepted here, the checkout starts again by itself.
      if(s.state==='terms_needed'&&s.terms){setTerms(s.terms);setPhase('terms');return;}
      // Automatic renewal comes before the plan details; answered here, the checkout starts again by itself.
      if(s.state==='renewal_offer'&&s.renewal&&renewal){setOffer({tier:s.renewal.tier,price:s.renewal.max_price_per_period,period_s:s.renewal.period_s,replaces:s.renewal.replaces??null});setPhase('renewal');return;}
      if(!s.needed&&(s.state==='ready'||s.state==='not_needed')){setPhase('continue');return;}
      if(s.state==='closed_market'){setSay(s.owner_words??'');setStartedFor(asked??null);setPhase('closed');return;}
      // Country update: nothing to change, or no paid plan. The words say which.
      // Also a paid plan with no country on file, or one whose payment isn't recorded yet.
      const reason=(s as {reason?:string}).reason;
      if(s.state==='unchanged'||s.state==='no_plan'||s.state==='refused'&&(reason==='no_country_on_file'||reason==='payment_not_recorded')){stop(s.owner_words??'');return;}
      if(s.state!=='started'||!s.owner_words||!s.text_hash||!s.checkout_id){setSay((s as {owner_words?:string}).owner_words??TRY_SHORTLY);setPhase('trouble');return;}
      setCo(s);setWords(countryMode?s.final_question??s.owner_words:s.owner_words);setHash(s.text_hash);setLine(countryMode?null:s.withdrawal_line??null);
      const now=asked??s.prefill_country??s.ip_country??'';
      setStartedFor(code(now));setCountry(c=>asked?countryName(asked):c||(now?countryName(now):''));setPhase('form');
    }).catch(()=>{if(alive){setSay(TRY_SHORTLY);setPhase('trouble');}});
    return()=>{alive=false;};
  },[safe,tier,tick,asked]); // eslint-disable-line react-hooks/exhaustive-deps
  // A different country (two letters) starts the checkout for it, before anything else is sent.
  const changeCountry=(v:string)=>{
    setCountry(v);
    const c=code(v);
    if(c&&c!==startedFor&&!busy)setAsked(c);
  };
  // The button says the word the question asks for.
  const label=countryMode?'Confirm':payLabel(price);
  const pay=async()=>{
    if(!co?.checkout_id||busy)return;setBusy(true);setNotice(null);
    try{
      const details=countryMode
        ?{email:'',country:code(country)??'',billing_address:needsAddress?address:undefined,confirm_reply:'Confirm'}
        :{email,country:code(country)??'',billing_address:needsAddress?address:undefined,withdrawal_reply:line?label:undefined};
      const r=await press({safe,tier,checkoutId:co.checkout_id,textHash:hash,details});
      switch(r.state){
        case 'complete':onReady(r);return;
        case 'needs_address':setNeedsAddress(true);setNotice(r.owner_words??null);return;
        case 'needs_acceptance':
          if(r.changed==='text'&&r.owner_words&&r.text_hash){setWords(r.owner_words);setHash(r.text_hash);setNotice(r.notice??'The plan details changed for the country you chose. Please read them again.');}
          else if(r.withdrawal_line){setLine(r.withdrawal_line);setNotice(READ_LINE);}
          else setNotice(r.owner_words??TRY_SHORTLY);
          return;
        case 'closed_market':setSay(r.owner_words??'');setStartedFor(code(country));setPhase('closed');return;
        case 'not_changed':stop(r.owner_words??'');return;
        // The country question changed since it was shown: the new words, read again.
        case 'question':if(countryMode&&(r.final_question??r.owner_words)){
          // A changed question is said; the same one again (billing's awaiting_confirm) is just shown, no error.
          const q=r.final_question??r.owner_words??'';if(q!==words)setNotice('The details changed. Please read them again, then press Confirm.');setWords(q);return;}
          setNotice(r.owner_words??TRY_SHORTLY);return;
        case 'expired':case 'no_checkout':setTick(t=>t+1);return;
        default:setNotice(r.owner_words??TRY_SHORTLY);
      }
    }finally{setBusy(false);}
  };
  const notNow=onCancel&&<button type="button" className="v-btn ghost" onClick={onCancel}>Not now</button>;
  const countryField=<label className="field"><span>Country you live in</span><input autoComplete="country-name" list="v-countries" value={country} onChange={e=>changeCountry(e.target.value)}/><datalist id="v-countries">{COUNTRIES.map(c=><option key={c.code} value={c.name}/>)}</datalist>{country.trim()&&!code(country)&&<span className="v-small v-muted" data-country-hint>Choose your country from the list.</span>}</label>;
  if(phase==='ask')return <div className="v-co" data-checkout="ask">{countryField}{notNow&&<span className="v-pk-tags">{notNow}</span>}</div>;
  if(phase==='loading')return <p className="v-muted v-small" role="status">Getting your plan details…</p>;
  if(phase==='continue')return <span className="v-pk-tags">{notNow}<button type="button" className="v-btn primary" onClick={()=>onReady()}>Continue</button></span>;
  if(phase==='terms'&&terms)return <div className="v-co" data-checkout="terms"><p className="v-small">Before you choose a paid plan, please accept Orbit’s Terms.</p>
    <TermsAccept terms={terms} onAccepted={()=>{setTerms(null);setTick(t=>t+1);}}/>{notNow&&<span className="v-pk-tags">{notNow}</span>}</div>;
  if(phase==='renewal'&&offer&&renewal)return <div className="v-co" data-checkout="renewal">{renewal(offer,()=>{setOffer(null);setTick(t=>t+1);})}</div>;
  if(phase==='stop')return <Notice data-checkout="stop">{say}</Notice>;
  // Closed: said first; the country field stays editable. No email is asked.
  if(phase==='closed')return <div className="v-co" data-checkout="closed"><Notice>{say}</Notice>{countryField}{notNow&&<span className="v-pk-tags">{notNow}</span>}</div>;
  if(phase==='trouble')return <Notice tone="error" data-checkout="trouble" action={<button type="button" className="v-btn" onClick={()=>setTick(t=>t+1)}>Try again</button>}>{say||TRY_SHORTLY}</Notice>;
  const ready=(countryMode||/\S+@\S+\.\S+/.test(email.trim()))&&!!code(country)&&(!needsAddress||!!address.trim());
  return <div className="v-co" data-checkout="form">
    {countryField}
    {!countryMode&&<label className="field"><span>Email for your confirmation</span><input type="email" autoComplete="email" value={email} onChange={e=>setEmail(e.target.value)}/></label>}
    {needsAddress&&<label className="field" data-checkout-address><span>Billing address in that country</span><textarea rows={3} autoComplete="street-address" value={address} onChange={e=>setAddress(e.target.value)}/></label>}
    <p className="v-small" data-checkout-words style={{whiteSpace:'pre-line'}}>{words}</p>
    {co?.terms_url&&(!countryMode||words.includes(co.terms_url))&&<p className="v-small">{safeLink(co.terms_url)?<a href={co.terms_url} target="_blank" rel="noopener noreferrer">Terms</a>:'Terms'}</p>}
    {notice&&<p role="status" className="v-small" data-checkout-notice>{notice}</p>}
    <span className="v-pk-tags">{notNow}<button type="button" className="v-btn primary" disabled={!ready||busy} onClick={()=>void pay()}>{busy?'Working…':label}</button></span>
    {line&&<p className="v-muted v-small" data-withdrawal-line>{line}</p>}
  </div>;
}
