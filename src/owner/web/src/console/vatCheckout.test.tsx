// The checkout card, the direct browser submit, the cooldown after a checkout, and the payment rows' receipt and invoice.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {describe,expect,it,vi} from 'vitest';
import {CheckoutCard} from './CheckoutCard';
import {ReceiptDialog} from './ReceiptDialog';
import {BillingView,CountryRow,PaymentDocs,paymentLines} from './BillingPage';
import {TRY_SHORTLY,payPress,type CheckoutAnswer,type CheckoutStart} from './checkout';

const LINE='By paying, you ask for your plan to start now. If you withdraw within 14 days, you pay only for the days used and we refund the rest.';
const WORDS='Basic plan: 20 USDC every 30 days, VAT included.\nTerms (version 1): https://orbit.example.invalid/terms/1';
const started=(over:Partial<CheckoutStart>={}):CheckoutStart=>({needed:true,state:'started',checkout_id:'c-1',tier:'basic',owner_words:WORDS,text_hash:'aa',terms_url:'https://orbit.example.invalid/terms/1',withdrawal_line:LINE,ip_country:'DE',prefill_country:'DE',closed:false,...over});
const text=(v:ReactTestRenderer)=>JSON.stringify(v.toJSON());
const button=(v:ReactTestRenderer,label:RegExp)=>v.root.findAllByType('button').find(b=>label.test(b.children.join('')))!;
/** The country row's own line: pressing it opens the change, as Change did. */
const countryRow=(v:ReactTestRenderer)=>v.root.findAll(n=>n.type==='button'&&n.props.className==='v-rh'&&n.parent?.props['data-row']==='country')[0];
const type=async(v:ReactTestRenderer,i:number,value:string)=>act(async()=>v.root.findAllByType('input')[i].props.onChange({target:{value}}));

async function card(start:CheckoutStart,press:(o:Parameters<typeof payPress>[0])=>Promise<CheckoutAnswer>,onReady=vi.fn()) {
  let v!:ReactTestRenderer;
  await act(async()=>{v=create(<CheckoutCard safe="alice" tier="basic" price="20 USDC" onReady={onReady} start={async()=>start} press={press as typeof payPress}/>);});
  return v;
}

describe('checkout card',()=>{
  it('shows the billing text verbatim, the Terms link and "Subscribe and pay <price>", country pre-filled',async()=>{
    const v=await card(started(),vi.fn());
    expect(v.root.findByProps({'data-checkout-words':true}).children.join('')).toBe(WORDS);
    expect(v.root.findAllByType('a').some(a=>a.props.href==='https://orbit.example.invalid/terms/1')).toBe(true);
    expect(v.root.findAllByType('input')[0].props.value).toBe('Germany');
    // The country comes before the email.
    expect(v.root.findAllByType('input').map(i=>i.props.autoComplete)).toEqual(['country-name','email']);
    expect(button(v,/Subscribe and pay/).children.join('')).toBe('Subscribe and pay 20 USDC');
    for(const w of ['attestation','checkout_id','hash','HTTP','token'])expect(text(v)).not.toContain(w);
  });

  it('terms_url_non_https_refused',async()=>{
    const v=await card(started({terms_url:'javascript:alert(1)'}),vi.fn());
    expect(v.root.findAllByType('a')).toHaveLength(0);
    expect(text(v)).toContain('Terms');
  });

  it('the withdrawal line Orbit sends stands under the pay button for every country, and the press goes with it',async()=>{
    // Whatever the country, the card shows the line that came with the checkout; it never decides it by country.
    for(const c of ['CH','US','JP']){
      const any=await card(started({ip_country:c,prefill_country:c}),vi.fn());
      expect(any.root.findByProps({'data-withdrawal-line':true}).children.join('')).toBe(LINE);
    }
    // Billing's own line is shown as sent.
    const own=await card(started({withdrawal_line:'Billing’s own line.'}),vi.fn());
    expect(own.root.findByProps({'data-withdrawal-line':true}).children.join('')).toBe('Billing’s own line.');
    const press=vi.fn(async(_o:Parameters<typeof payPress>[0])=>({state:'complete'} as CheckoutAnswer)),onReady=vi.fn();
    const de=await card(started(),press,onReady);
    expect(de.root.findByProps({'data-withdrawal-line':true}).children.join('')).toBe(LINE);
    // The line stands under the pay control: it is the last thing in the card, after the button.
    const kids=de.root.findByProps({'data-checkout':'form'}).children as any[];
    expect(kids[kids.length-1].props['data-withdrawal-line']).toBe(true);
    await type(de,1,'person@example.org');
    await act(async()=>button(de,/Subscribe and pay/).props.onClick());
    // The press is the consent: its label goes with the line.
    expect(press.mock.calls[0][0].details.withdrawal_reply).toBe('Subscribe and pay 20 USDC');
    expect(onReady).toHaveBeenCalledOnce();
  });

  it('page_checkout_mismatch_shows_address',async()=>{
    const press=vi.fn(async()=>({state:'needs_address',owner_words:'Your country doesn’t match where you’re connecting from. Please add your billing address in that country.'} as CheckoutAnswer));
    const v=await card(started(),press);
    expect(v.root.findAllByProps({'data-checkout-address':true})).toHaveLength(0);
    await type(v,1,'person@example.org');
    await act(async()=>button(v,/Subscribe and pay/).props.onClick());
    expect(v.root.findAllByProps({'data-checkout-address':true})).toHaveLength(1);
    expect(text(v)).toContain('add your billing address');
    expect(button(v,/Subscribe and pay/).props.disabled).toBe(true);
    await act(async()=>v.root.findByType('textarea').props.onChange({target:{value:'Main St 1'}}));
    expect(button(v,/Subscribe and pay/).props.disabled).toBe(false);
  });

  it('needs_acceptance_reshows_text',async()=>{
    const fresh='Basic plan: 20 USDC every 30 days.\nTerms (version 1): https://orbit.example.invalid/terms/1';
    const press=vi.fn(async(_o:Parameters<typeof payPress>[0])=>({state:'needs_acceptance',changed:'text',owner_words:fresh,text_hash:'bb'} as CheckoutAnswer));
    const v=await card(started(),press);
    await type(v,1,'person@example.org');
    await act(async()=>button(v,/Subscribe and pay/).props.onClick());
    expect(v.root.findByProps({'data-checkout-words':true}).children.join('')).toBe(fresh);
    // The next press accepts the new text.
    await act(async()=>button(v,/Subscribe and pay/).props.onClick());
    expect(press.mock.calls[1][0].textHash).toBe('bb');
  });

  it('market_closed_plain_words_free_kept',async()=>{
    const words='Paid plans aren’t available in your country yet. Your Free plan keeps working.';
    const v=await card(started(),vi.fn(async()=>({state:'closed_market',owner_words:words} as CheckoutAnswer)));
    await type(v,1,'person@example.org');
    await act(async()=>button(v,/Subscribe and pay/).props.onClick());
    expect(v.root.findByProps({'data-checkout':'closed'})).toBeTruthy();
    expect(text(v)).toContain('Your Free plan keeps working');
  });

  it('billing_down_checkout_waits_existing_access_ok',async()=>{
    const v=await card({needed:true,state:'try_later',owner_words:TRY_SHORTLY} as CheckoutStart,vi.fn());
    expect(text(v)).toContain('Please try again shortly');
    expect(text(v)).toContain('Your current plan and your Free plan keep working');
    expect(button(v,/Try again/)).toBeTruthy();
    // No billing service, or already done for this plan: the plain Continue.
    const onReady=vi.fn();
    const plain=await card({needed:false,state:'ready'},vi.fn(),onReady);
    await act(async()=>button(plain,/^Continue$/).props.onClick());
    expect(onReady).toHaveBeenCalledOnce();
  });
});

describe('billing answers whether a checkout runs',()=>{
  it('no checkout needed: the plain Continue, and the checkout form is never shown',async()=>{
    let answer!:(s:CheckoutStart)=>void;
    const start=vi.fn(()=>new Promise<CheckoutStart>(r=>{answer=r;})),onReady=vi.fn();
    let v!:ReactTestRenderer;
    await act(async()=>{v=create(<CheckoutCard safe="alice" tier="basic" price="20 USDC" onReady={onReady} start={start}/>);});
    // While billing is asked: one quiet line, no form.
    expect(v.root.findAllByProps({'data-checkout':'form'})).toHaveLength(0);
    expect(v.root.findAllByType('input')).toHaveLength(0);
    expect(text(v)).toContain('Getting your plan details');
    await act(async()=>{answer({needed:false,state:'not_needed'});});
    expect(v.root.findAllByProps({'data-checkout':'form'})).toHaveLength(0);
    expect(v.root.findAllByType('input')).toHaveLength(0);
    await act(async()=>button(v,/^Continue$/).props.onClick());
    expect(onReady).toHaveBeenCalledOnce();
    expect(onReady.mock.calls[0]).toEqual([]);
  });

  it('the card follows each answer: a checkout once billing offers one',async()=>{
    const answers:CheckoutStart[]=[{needed:false,state:'not_needed'},started()];
    const start=vi.fn(async()=>answers.shift()!);
    const mount=async()=>{let v!:ReactTestRenderer;await act(async()=>{v=create(<CheckoutCard safe="alice" tier="basic" price="20 USDC" onReady={vi.fn()} start={start}/>);});return v;};
    const off=await mount();
    expect(button(off,/^Continue$/)).toBeTruthy();
    const on=await mount();
    expect(on.root.findByProps({'data-checkout':'form'})).toBeTruthy();
    expect(button(on,/Subscribe and pay/)).toBeTruthy();
  });

  it('a country change that cannot be made now says so in plain words',async()=>{
    const words='Your country can’t be changed here just now. Please try again later. Nothing was changed, and your plan keeps working as before.';
    const start=vi.fn(async()=>({state:'refused',reason:'country_change_unavailable',owner_words:words} as unknown as CheckoutStart));
    let v!:ReactTestRenderer;
    await act(async()=>{v=create(<CheckoutCard safe="alice" tier="basic" price={null} mode="country" onReady={vi.fn()} start={start}/>);});
    await type(v,0,'Austria');
    expect(text(v)).toContain('be changed here just now');
    expect(v.root.findAllByProps({'data-checkout':'form'})).toHaveLength(0);
    for(const w of ['refused','country_change_unavailable','needed'])expect(text(v)).not.toContain(w);
  });
});

describe('the browser submits to billing directly',()=>{
  it('accepts through Orbit, posts the details to the billing link, and asks Orbit for a line the browser can’t carry',async()=>{
    const calls:{url:string;body:any}[]=[];
    const answers:any[]=[{state:'ready',submit_url:'https://billing.example/c/tok/submit'},{status:'needs_acceptance',owner_words:'Please go back to Orbit to confirm the payment terms, then open this page again.'},{state:'needs_acceptance',changed:'none'},{state:'needs_acceptance',changed:'withdrawal_line',withdrawal_line:LINE}];
    const f=vi.fn(async(url:string,init:any)=>{calls.push({url,body:JSON.parse(init.body)});return {json:async()=>answers.shift()} as Response;});
    const r=await payPress({safe:'alice',tier:'basic',checkoutId:'c-1',textHash:'aa',details:{email:' p@example.org ',country:'fr'}},f as unknown as typeof fetch);
    expect(calls.map(c=>c.url)).toEqual(['/api/owner/checkout','https://billing.example/c/tok/submit','/api/owner/checkout','/api/owner/checkout']);
    expect(calls[0].body).toEqual({step:'confirm',safe:'alice',checkout_id:'c-1',text_hash:'aa'});
    expect(calls[1].body).toEqual({email:'p@example.org',country:'FR'});
    expect(calls[3].body.step).toBe('line');
    expect(r.withdrawal_line).toBe(LINE);
  });
  it('an unreachable billing service reads as "try again shortly"',async()=>{
    const f=vi.fn(async(url:string)=>{if(url.startsWith('/api'))return {json:async()=>({state:'ready',submit_url:'https://billing.example/c/t/submit'})} as Response;throw new Error('offline');});
    const r=await payPress({safe:'alice',tier:'basic',checkoutId:'c-1',textHash:'aa',details:{email:'p@example.org',country:'DE'}},f as unknown as typeof fetch);
    expect(r).toEqual({state:'try_later',owner_words:TRY_SHORTLY});
  });
});

describe('payments: receipt and invoice',()=>{
  it('receipt_rendered_in_sandboxed_iframe',async()=>{
    let v!:ReactTestRenderer;
    const html='<html><body><script>parent.alert(1)</script>Receipt number 7</body></html>';
    await act(async()=>{v=create(<ReceiptDialog html={html} onClose={()=>{}}/>);});
    const frame=v.root.findByType('iframe');
    expect(frame.props.sandbox).toBe('');
    expect(String(frame.props.sandbox)).not.toContain('allow-same-origin');
    expect(String(frame.props.sandbox)).not.toContain('allow-scripts');
    expect(frame.props.srcDoc).toBe(html);
    expect(v.root.findAllByType('button').some(b=>b.children.join('')==='Close')).toBe(true);
  });
  it('a paid row offers Receipt and Request an invoice; the invoice says we’ll email it',async()=>{
    const lines=paymentLines([{id:'1',time:1,category:'payment',title:'Basic plan',technical:{state:'active',tx_hash:`0x${'1f'.repeat(32)}`}} as any,{id:'2',time:2,category:'payment',title:'Basic plan',technical:{state:'not_collected',tx_hash:`0x${'2f'.repeat(32)}`}} as any]);
    expect(lines.map(l=>l.tx)).toEqual([null,`0x${'1f'.repeat(32)}`]);
    const request=vi.fn(async()=>({state:'requested',owner_words:'Thanks. We’ll email your invoice.'}));
    const get=vi.fn(async()=>({html:'<p>Receipt</p>'}));
    let v!:ReactTestRenderer;
    await act(async()=>{v=create(<PaymentDocs safe="alice" tx={lines[1].tx!} fetch={get} request={request}/>);});
    await act(async()=>button(v,/^Receipt$/).props.onClick());
    expect(get).toHaveBeenCalledWith('alice',lines[1].tx);
    expect(v.root.findByType('iframe').props.sandbox).toBe('');
    await act(async()=>button(v,/Request an invoice/).props.onClick());
    await act(async()=>v.root.findAllByType('input')[0].props.onChange({target:{value:'Ada Example'}}));
    await act(async()=>v.root.findAllByType('textarea')[0].props.onChange({target:{value:'Main St 1'}}));
    await act(async()=>button(v,/Send request/).props.onClick());
    expect(request).toHaveBeenCalledWith('alice',lines[1].tx,'Ada Example','Main St 1');
    expect(JSON.stringify(v.toJSON())).toContain('We’ll email your invoice.');
  });
});

describe('gate S4: a closed country is said before the email',()=>{
  const CLOSED_WORDS='Paid plans aren’t available in your country yet. Your Free plan keeps working.';
  const EXCLUDED_WORDS='Orbit isn’t available to people who live in the United States, so this plan can’t be bought. Nothing was charged.';
  it('a refusal for the United States shows its sentence alone; the country stays editable and nothing says to choose another',async()=>{
    const start=vi.fn(async(_s:string,_t:'basic'|'pro',country?:string)=>country==='AT'?started({prefill_country:'AT'}):({needed:true,state:'closed_market',reason:'excluded_market',owner_words:EXCLUDED_WORDS} as CheckoutStart));
    let v!:ReactTestRenderer;
    await act(async()=>{v=create(<CheckoutCard safe="alice" tier="basic" price="20 USDC" onReady={vi.fn()} start={start} press={vi.fn() as unknown as typeof payPress}/>);});
    expect(text(v)).toContain(EXCLUDED_WORDS);
    expect(text(v)).not.toMatch(/another country|choose/i);
    const inputs=v.root.findAllByType('input');
    expect(inputs.map(i=>i.props.autoComplete)).toEqual(['country-name']);
    expect(inputs[0].props.disabled).toBeFalsy();
    expect(inputs[0].props.readOnly).toBeFalsy();
    expect(v.root.findAllByType('button').some(b=>/Subscribe/.test(b.children.join('')))).toBe(false);
    await type(v,0,'at');
    expect(start).toHaveBeenLastCalledWith('alice','basic','AT');
  });
  it('closed at start: the words and the country, no email; another country starts the checkout for it',async()=>{
    const start=vi.fn(async(_s:string,_t:'basic'|'pro',country?:string)=>country==='AT'?started({prefill_country:'AT'}):({needed:true,state:'closed_market',owner_words:CLOSED_WORDS} as CheckoutStart));
    const press=vi.fn();
    let v!:ReactTestRenderer;
    await act(async()=>{v=create(<CheckoutCard safe="alice" tier="basic" price="20 USDC" onReady={vi.fn()} start={start} press={press as unknown as typeof payPress}/>);});
    expect(text(v)).toContain(CLOSED_WORDS);
    expect(v.root.findAllByType('input').map(i=>i.props.autoComplete)).toEqual(['country-name']);
    expect(v.root.findAllByType('button').some(b=>/Subscribe/.test(b.children.join('')))).toBe(false);
    await type(v,0,'at');
    expect(start).toHaveBeenLastCalledWith('alice','basic','AT');
    expect(v.root.findAllByType('input').map(i=>i.props.autoComplete)).toEqual(['country-name','email']);
    expect(v.root.findAllByType('input')[0].props.value).toBe('Austria');
    expect(press).not.toHaveBeenCalled();
  });
  it('a declared country other than the pre-filled one is checked at start, before anything is sent',async()=>{
    const start=vi.fn(async(_s:string,_t:'basic'|'pro',country?:string)=>country==='KR'?({needed:true,state:'closed_market',owner_words:CLOSED_WORDS} as CheckoutStart):started());
    const press=vi.fn();
    let v!:ReactTestRenderer;
    await act(async()=>{v=create(<CheckoutCard safe="alice" tier="basic" price="20 USDC" onReady={vi.fn()} start={start} press={press as unknown as typeof payPress}/>);});
    expect(start).toHaveBeenCalledTimes(1);
    await type(v,1,'person@example.org');
    await type(v,0,'K');
    expect(start).toHaveBeenCalledTimes(1);
    await type(v,0,'KR');
    expect(start).toHaveBeenLastCalledWith('alice','basic','KR');
    expect(text(v)).toContain(CLOSED_WORDS);
    expect(press).not.toHaveBeenCalled();
    // Typing the same country again starts nothing new.
    await type(v,0,'KR');
    expect(start).toHaveBeenCalledTimes(2);
  });
});

describe('gate S6: country of residence',()=>{
  it('Billing shows the country by name on its row, for a paid plan',async()=>{
    let v!:ReactTestRenderer;
    const billing={plan:'Basic',state:'current',state_words:'Active',next_payment_due:null,auto_renew:{on:false,words:'Off'},status_line:null,notices:[],country:'DE'};
    await act(async()=>{v=create(<BillingView billing={billing} payments={{lines:[],failed:false,onRetry:()=>{}}} onChangePlan={()=>{}} onRenew={()=>{}} onRenewal={()=>{}} safe="alice"/>);});
    expect(v.root.findAllByProps({'data-row':'country'})).toHaveLength(1);
    expect(text(v)).toContain('Country of residence');
    expect(text(v)).toContain('Germany');
    expect(countryRow(v)).toBeTruthy();
    // Free plan or no country on file: no row.
    await act(async()=>{v.update(<BillingView billing={{...billing,country:null}} payments={{lines:[],failed:false,onRetry:()=>{}}} onChangePlan={()=>{}} onRenew={()=>{}} onRenewal={()=>{}} safe="alice"/>);});
    expect(v.root.findAllByProps({'data-row':'country'})).toHaveLength(0);
  });
  it('Change asks the country first, then runs the same card with "Confirm"; nothing is paid',async()=>{
    const start=vi.fn(async(_s:string,_t:'basic'|'pro',_c?:string)=>started({purpose:'country_change',prefill_country:'AT'}));
    const onSaved=vi.fn();
    let v!:ReactTestRenderer;
    await act(async()=>{v=create(<CountryRow safe="alice" tier="basic" country="DE" onSaved={onSaved} start={start}/>);});
    await act(async()=>countryRow(v).props.onClick());
    expect(start).not.toHaveBeenCalled();
    expect(v.root.findAllByType('input').map(i=>i.props.autoComplete)).toEqual(['country-name']);
    await type(v,0,'at');
    expect(start).toHaveBeenCalledWith('alice','basic','AT');
    expect(button(v,/^Confirm$/)).toBeTruthy();
    expect(text(v)).not.toContain('Subscribe and pay');
    expect(text(v)).not.toContain('Save country');
    // The card's press goes through the same page acceptance and direct submit.
    expect(v.root.findByType(CheckoutCard).props.mode).toBe('country');
    expect(onSaved).not.toHaveBeenCalled();
  });
  it('an answer that ends the change keeps the Change control: the words sit in the row and the next press asks again',async()=>{
    const recording='Your latest payment is still being recorded, so your country can’t be changed just yet. Please try again in a few minutes. Nothing was changed, and your plan keeps working as before.';
    const answers:CheckoutStart[]=[{needed:true,state:'refused',reason:'payment_not_recorded',owner_words:recording} as unknown as CheckoutStart,
      {needed:true,state:'unchanged',owner_words:'That’s already the country on file for your plan. Nothing was changed.'} as CheckoutStart,
      {needed:true,state:'no_plan',owner_words:'There’s no running plan to update yet. Nothing was changed.'} as CheckoutStart,
      started({purpose:'country_change',prefill_country:'AT'})];
    const said=answers.slice(0,3).map(a=>a.owner_words!);
    const start=vi.fn(async(_s:string,_t:'basic'|'pro',_c?:string)=>answers.shift()!);
    let v!:ReactTestRenderer;
    await act(async()=>{v=create(<CountryRow safe="alice" tier="pro" country="DE" onSaved={vi.fn()} start={start}/>);});
    for(const words of said){
      await act(async()=>countryRow(v).props.onClick());
      expect(text(v)).not.toContain(words);
      await type(v,0,'AT');
      expect(text(v)).toContain(words);
      expect(countryRow(v)).toBeTruthy();
      expect(v.root.findAllByProps({'data-country-change':true})).toHaveLength(0);
      for(const w of ['refused','payment_not_recorded','Try again'])expect(text(v)).not.toContain(w);
    }
    // Recorded now: the same press goes on to the question, with no reload in between.
    await act(async()=>countryRow(v).props.onClick());
    await type(v,0,'AT');
    expect(start).toHaveBeenCalledTimes(4);
    expect(button(v,/^Confirm$/)).toBeTruthy();
  });
  it('an unchanged country or no paid plan just says so',async()=>{
    const start=vi.fn(async()=>({needed:true,state:'unchanged',owner_words:'That’s already the country on file for your plan. Nothing was changed.'} as CheckoutStart));
    let v!:ReactTestRenderer;
    await act(async()=>{v=create(<CheckoutCard safe="alice" tier="basic" price={null} mode="country" onReady={vi.fn()} start={start}/>);});
    await type(v,0,'DE');
    expect(text(v)).toContain('already the country on file');
  });
  it('a completed country update: country only, no email, billing\'s question verbatim; the "Confirm" press is the person\'s Confirm',async()=>{
    const Q='Change your country of residence to Austria? Your plan and price stay the same; VAT is recorded for Austria from your next payment. Reply Confirm to save.';
    const start=vi.fn(async()=>started({purpose:'country_change',owner_words:Q,final_question:Q,withdrawal_line:null} as Partial<CheckoutStart>));
    const press=vi.fn(async(_o:Parameters<typeof payPress>[0])=>({state:'complete'} as CheckoutAnswer));
    const onReady=vi.fn();
    let v!:ReactTestRenderer;
    await act(async()=>{v=create(<CheckoutCard safe="alice" tier="basic" price={null} mode="country" onReady={onReady} start={start} press={press as typeof payPress}/>);});
    await type(v,0,'AT');
    // One field (the country), billing's question as written; no Terms link or refund line when the terms don't change.
    expect(v.root.findAllByType('input').map(i=>i.props.autoComplete)).toEqual(['country-name']);
    const t=text(v);
    // Billing's question verbatim; same tax treatment, so no plan text and no refund line.
    expect(v.root.findByProps({'data-checkout-words':true}).children.join('')).toBe(Q);
    for(const w of ['Subscribe','refund','Email','Terms'])expect(t).not.toContain(w);
    await act(async()=>button(v,/^Confirm$/).props.onClick());
    expect(press.mock.calls[0][0].details).toEqual({email:'',country:'AT',billing_address:undefined,confirm_reply:'Confirm'});
    expect(onReady).toHaveBeenCalledOnce();
  });
  it('a move into another tax treatment shows billing\'s whole question verbatim: the updated terms and the 14-day line',async()=>{
    const Q=`Change your country of residence to Australia? Your price stays the same; the updated terms below apply from now. Reply Confirm to save.\n\n${WORDS}\n\n${LINE}`;
    const start=vi.fn(async()=>started({purpose:'country_change',owner_words:Q,final_question:Q,withdrawal_line:null}));
    const press=vi.fn(async(_o:Parameters<typeof payPress>[0])=>({state:'complete'} as CheckoutAnswer));
    let v!:ReactTestRenderer;
    await act(async()=>{v=create(<CheckoutCard safe="alice" tier="basic" price={null} mode="country" onReady={vi.fn()} start={start} press={press as typeof payPress}/>);});
    await type(v,0,'AU');
    expect(v.root.findByProps({'data-checkout-words':true}).children.join('')).toBe(Q);
    await act(async()=>button(v,/^Confirm$/).props.onClick());
    expect(press.mock.calls[0][0].details).toMatchObject({confirm_reply:'Confirm'});
    // The updated terms carry their Terms link.
    expect(v.root.findAllByType('a').map(a=>a.props.href)).toContain('https://orbit.example.invalid/terms/1');
    expect(text(v)).not.toContain('next payment will show');
  });
  it('a country update: address on mismatch, and "not changed" just says so',async()=>{
    const start=vi.fn(async()=>started({purpose:'country_change',owner_words:'Change your country?',withdrawal_line:null}));
    const answers:CheckoutAnswer[]=[{state:'needs_address',owner_words:'Please add your billing address in that country.'},{state:'not_changed',owner_words:'Your country wasn’t changed. Your plan stays as it is.'}];
    const press=vi.fn(async(_o:Parameters<typeof payPress>[0])=>answers.shift()!);
    let v!:ReactTestRenderer;
    await act(async()=>{v=create(<CheckoutCard safe="alice" tier="basic" price={null} mode="country" onReady={vi.fn()} start={start} press={press as typeof payPress}/>);});
    await type(v,0,'AT');
    await act(async()=>button(v,/^Confirm$/).props.onClick());
    expect(v.root.findAllByProps({'data-checkout-address':true})).toHaveLength(1);
    await act(async()=>v.root.findByType('textarea').props.onChange({target:{value:'Ringstrasse 1, 1010 Wien'}}));
    await act(async()=>button(v,/^Confirm$/).props.onClick());
    expect(press.mock.calls[1][0].details).toMatchObject({country:'AT',billing_address:'Ringstrasse 1, 1010 Wien',confirm_reply:'Confirm'});
    expect(text(v)).toContain('wasn’t changed');
  });
  it('a move whose new terms the browser submit can\'t accept finishes over Orbit with the same press',async()=>{
    const calls:{url:string;body:Record<string,unknown>}[]=[];
    const answers=[{state:'ready',submit_url:'https://billing.example/c/t/submit'},{status:'needs_confirmation',owner_words:'Your details are saved. To finish, confirm the updated terms in Orbit.'},
      {state:'confirm_in_orbit',owner_words:'Your details are saved. To finish, confirm the updated terms in Orbit.'},{state:'complete'}];
    const f=vi.fn(async(url:string,init?:RequestInit)=>{calls.push({url,body:JSON.parse(String(init?.body??'{}'))});return {json:async()=>answers[calls.length-1]} as Response;});
    const r=await payPress({safe:'alice',tier:'basic',checkoutId:'c-1',textHash:'aa',details:{email:'',country:'au',billing_address:'1 George St',confirm_reply:'Confirm'}},f as unknown as typeof fetch);
    expect(r.state).toBe('complete');
    expect(calls[3].body).toEqual({step:'country_confirm',safe:'alice',country:'AU',billing_address:'1 George St'});
  });
  it('the same country question again (awaiting_confirm) is shown with no error',async()=>{
    const Q='Change your country of residence to Austria? Reply Confirm to save.';
    const start=vi.fn(async()=>started({purpose:'country_change',owner_words:Q,final_question:Q,withdrawal_line:null}));
    const press=vi.fn(async(_o:Parameters<typeof payPress>[0])=>({state:'question',final_question:Q,owner_words:Q} as CheckoutAnswer));
    let v!:ReactTestRenderer;
    await act(async()=>{v=create(<CheckoutCard safe="alice" tier="basic" price={null} mode="country" onReady={vi.fn()} start={start} press={press as typeof payPress}/>);});
    await type(v,0,'AT');
    await act(async()=>button(v,/^Confirm$/).props.onClick());
    expect(v.root.findByProps({'data-checkout-words':true}).children.join('')).toBe(Q);
    expect(v.root.findAllByProps({'data-checkout-notice':true})).toHaveLength(0);
    expect(v.root.findAllByProps({'data-checkout':'trouble'})).toHaveLength(0);
  });
  it('a country question that changed since start is shown again, new words verbatim',async()=>{
    const start=vi.fn(async()=>started({purpose:'country_change',owner_words:'Change your country? Reply Confirm to save.',withdrawal_line:null}));
    const NEW='Change your country of residence to Australia? Your price stays the same; the updated terms below apply from now. Reply Confirm to save.\n\nNew terms';
    const press=vi.fn(async(_o:Parameters<typeof payPress>[0])=>({state:'question',final_question:NEW,owner_words:NEW} as CheckoutAnswer));
    const onReady=vi.fn();
    let v!:ReactTestRenderer;
    await act(async()=>{v=create(<CheckoutCard safe="alice" tier="basic" price={null} mode="country" onReady={onReady} start={start} press={press as typeof payPress}/>);});
    await type(v,0,'AU');
    await act(async()=>button(v,/^Confirm$/).props.onClick());
    expect(v.root.findByProps({'data-checkout-words':true}).children.join('')).toBe(NEW);
    expect(text(v)).toContain('Please read them again');
    expect(onReady).not.toHaveBeenCalled();
  });
  it('the direct submit sends no email for a country update, and the Confirm reply',async()=>{
    const calls:{url:string;body:unknown}[]=[];
    const f=vi.fn(async(url:string,init?:RequestInit)=>{calls.push({url,body:JSON.parse(String(init?.body??'{}'))});
      const b=calls.length===1?{state:'ready',submit_url:'https://billing.example/c/t/submit'}:calls.length===2?{status:'complete'}:{state:'complete'};
      return {json:async()=>b} as Response;});
    const r=await payPress({safe:'alice',tier:'basic',checkoutId:'c-1',textHash:'aa',details:{email:'',country:'at',confirm_reply:'Confirm'}},f as unknown as typeof fetch);
    expect(r.state).toBe('complete');
    expect(calls[1].body).toEqual({country:'AT',confirm_reply:'Confirm'});
  });
});
