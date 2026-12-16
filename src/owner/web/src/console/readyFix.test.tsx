// Billing unset hides receipts; Terms for an existing install (a quiet banner, and first in the checkout card); a checkout this
// Orbit can't run is said plainly.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {describe,expect,it,vi} from 'vitest';
import {CheckoutCard} from './CheckoutCard';
import {BillingView,paymentLines} from './BillingPage';
import {TermsBanner,TERMS_ACCEPT,TERMS_BANNER,acceptTerms} from './TermsAccept';
import type {CheckoutStart,payPress} from './checkout';
import type {TermsStatus} from '../api';

const URL='https://orbit.example.invalid/terms/1';
const TERMS:TermsStatus={needed:false,accepted:false,pending:true,terms_version:1,terms_url:URL,owner_words:`Orbit's Terms (version 1): ${URL}`,text_hash:'ab'.repeat(32),button:TERMS_ACCEPT};
const text=(v:ReactTestRenderer)=>JSON.stringify(v.toJSON());
const button=(v:ReactTestRenderer,label:RegExp)=>v.root.findAllByType('button').find(b=>label.test(b.children.join('')));

describe('billing unset: no receipts on paid rows',()=>{
  const lines=paymentLines([{id:'1',time:1,category:'payment',title:'Basic plan',technical:{state:'active',tx_hash:`0x${'1f'.repeat(32)}`}} as any]);
  const billing={plan:'Basic',state:'current',state_words:'Active',next_payment_due:null,auto_renew:{on:false,words:'Off'},status_line:null,notices:[]};
  const view=(receipts?:boolean)=><BillingView billing={{...billing,...(receipts===undefined?{}:{receipts})}} payments={{lines,failed:false,onRetry:()=>{}}} onChangePlan={()=>{}} onRenew={()=>{}} onRenewal={()=>{}} safe="alice"/>;
  it('receipts:false hides Receipt and Request an invoice; a billing Orbit still offers them',async()=>{
    let v!:ReactTestRenderer;
    await act(async()=>{v=create(view(false));});
    expect(v.root.findAllByProps({'data-payment-docs':true})).toHaveLength(0);
    expect(text(v)).not.toContain('Receipt');
    expect(text(v)).not.toContain('Request an invoice');
    await act(async()=>{v.update(view(true));});
    // The documents sit inside the payment's row, opened in place.
    await act(async()=>v.root.findAll(n=>n.type==='button'&&n.props.className==='v-rh'&&String(n.parent?.props['data-row']).startsWith('p:'))[0].props.onClick());
    expect(v.root.findAllByProps({'data-payment-docs':true})).toHaveLength(1);
  });
});

describe('Terms for an existing install',()=>{
  it('a quiet banner with the Terms and the one button until accepted; it blocks nothing',async()=>{
    const accept=vi.fn(async()=>null);
    const onAccepted=vi.fn();
    let v!:ReactTestRenderer;
    await act(async()=>{v=create(<div><TermsBanner terms={TERMS} accept={accept} onAccepted={onAccepted}/><button type="button">Other page action</button></div>);});
    expect(text(v)).toContain(TERMS_BANNER);
    expect(TERMS_BANNER).toBe('Please review and accept Orbit’s Terms');
    expect(v.root.findAllByType('a').some(a=>a.props.href===URL)).toBe(true);
    // Not a dialog, nothing inert: the rest of the page stays usable.
    expect(text(v)).not.toContain('inert');
    expect(button(v,/Other page action/)!.props.disabled).toBeFalsy();
    await act(async()=>button(v,/Accept Terms and continue/)!.props.onClick());
    expect(accept).toHaveBeenCalledWith(TERMS);
    expect(onAccepted).toHaveBeenCalledTimes(1);
    expect(text(v)).not.toContain(TERMS_BANNER);
  });
  it('no banner once accepted, or when Orbit sends none',async()=>{
    let v!:ReactTestRenderer;
    await act(async()=>{v=create(<TermsBanner terms={{...TERMS,pending:false}} onAccepted={()=>{}}/>);});
    expect(v.toJSON()).toBeNull();
    await act(async()=>{v.update(<TermsBanner terms={null} onAccepted={()=>{}}/>);});
    expect(v.toJSON()).toBeNull();
  });
  it('acceptance posts the shown version and hash to the existing owner route',async()=>{
    const f=vi.fn(async(_u:string,_i:RequestInit)=>new Response(JSON.stringify({state:'accepted',message:'Thanks, the Terms are accepted.'})));
    expect(await acceptTerms(TERMS,f as unknown as typeof fetch)).toBeNull();
    expect(f.mock.calls[0][0]).toBe('/api/owner/access-code');
    expect(JSON.parse(String(f.mock.calls[0][1].body))).toEqual({code:'',terms:{terms_version:1,text_hash:TERMS.text_hash}});
    const refused=vi.fn(async()=>new Response(JSON.stringify({state:'try_later',message:'Refresh this page, then try again.'})));
    expect(await acceptTerms(TERMS,refused as unknown as typeof fetch)).toBe('Refresh this page, then try again.');
  });
  it('checkout_requires_terms_first: the card asks for the Terms inline, then starts the checkout',async()=>{
    let accepted=false;
    const start=vi.fn(async():Promise<CheckoutStart>=>accepted?{needed:false,state:'not_needed'}:{needed:true,state:'terms_needed',owner_words:'x',terms:TERMS});
    const press=vi.fn();
    let v!:ReactTestRenderer;
    await act(async()=>{v=create(<CheckoutCard safe="alice" tier="basic" price="20 USDC" onReady={vi.fn()} start={start} press={press as unknown as typeof payPress}/>);});
    expect(v.root.findAllByProps({'data-checkout':'terms'})).toHaveLength(1);
    expect(text(v)).toContain('please accept Orbit’s Terms');
    expect(v.root.findAllByType('a').some(a=>a.props.href===URL)).toBe(true);
    expect(button(v,/Subscribe|Continue/)).toBeUndefined();
    expect(v.root.findAllByType('input')).toHaveLength(0);
    const f=vi.fn(async()=>{accepted=true;return new Response(JSON.stringify({state:'accepted'}));});
    const real=globalThis.fetch;globalThis.fetch=f as unknown as typeof fetch;
    try{await act(async()=>button(v,/Accept Terms and continue/)!.props.onClick());}finally{globalThis.fetch=real;}
    expect(f).toHaveBeenCalledTimes(1);
    expect(start).toHaveBeenCalledTimes(2);
    expect(button(v,/^Continue$/)).toBeTruthy();
    expect(press).not.toHaveBeenCalled();
  });
});
