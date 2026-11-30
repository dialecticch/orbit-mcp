import {beforeEach,describe,expect,it,vi} from 'vitest';
import {confirmReviewedPayment,paymentAuthority,prepareSubscriptionApproval,quoteBlock,reconcilePayment,type PaymentCall,type SubscriptionQuote} from './subscriptionPayment';
import {ScopedOperation} from './scopedOperation';
import type {BillingStatus} from '../api';
import type {SafeScope} from './ownerNavigation';

const scope:SafeScope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const epoch=1789214400000;
function quote(confirmed=false):SubscriptionQuote {
  const payer={safe:scope.safe,chain:scope.chain,chain_id:8453,safe_address:scope.address,module_address:'0x'+'2'.repeat(40)};
  const terms={package_id:'dialectic/subscription-pro',tier_id:'pro',amount_raw:'20000',amount_human:'0.02',period_s:120,token:'0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913',token_symbol:'USDC',spender:'0x'+'3'.repeat(40),source:'signed_catalog'};
  return {safe:scope.safe,safe_address:scope.address,payment_network:{chain:'base',chain_id:8453},confirmed,
    quote:{schema_version:1,revision:4,payer,curator:'dialectic',endpoint:'https://issuer.example',catalog_digest:'a'.repeat(64),terms,issued_at:epoch/1000,expires_at:epoch/1000+900,quote_digest:'b'.repeat(64)},
    payment:{payer,quote_digest:'b'.repeat(64)},packages:[{package_id:terms.package_id,tier:'pro',price_raw:terms.amount_raw,price_human:terms.amount_human,period_s:terms.period_s,token:terms.token,token_symbol:terms.token_symbol,spender:terms.spender,source:terms.source}]};
}
const account:BillingStatus={safe:scope.safe,safe_source:'explicit',safe_address:scope.address,curators:[{curator:'dialectic',package_id:'dialectic/subscription-pro',endpoint:'https://issuer.example',read:'reported',safe_binding:{matches:true},package_access:{status:'verified',rank:0},billing:{layers:[]}}]};
const asCall=(fn:ReturnType<typeof vi.fn>)=>fn as unknown as PaymentCall;
beforeEach(()=>{vi.useFakeTimers();vi.setSystemTime(epoch+1000);vi.stubGlobal('location',{origin:'http://localhost'});});

describe('exact production quote and consent contract',()=>{
  it('accepts the backend 24 hour quote window and separates expiry from a malformed window',()=>{
    const q=quote(),t=epoch/1000,mk=(issued:number,expires:number)=>({...q,quote:{...q.quote!,issued_at:issued,expires_at:expires}});
    expect(quoteBlock(mk(t,t+86400),scope,'pro')).toBeNull();
    expect(quoteBlock(mk(t-86400,t-1),scope,'pro')).toContain('expired');
    const wide=quoteBlock(mk(t,t+86401),scope,'pro');
    expect(wide).toBe('The payment review is incomplete. Refresh the quote.');expect(wide).not.toContain('expired');
  });
  it('rejects legacy display-only, unconfirmed, expired, malformed and non-Base authority',()=>{
    const q=quote();expect(quoteBlock(q,scope,'pro')).toBeNull();expect(paymentAuthority(q,scope)).toBe(false);
    expect(paymentAuthority({...q,confirmed:true},scope)).toBe(true);
    for(const changed of [{...q,quote:null},{...q,payment:null},{...q,quote:{...q.quote!,revision:-1}},{...q,payment:{...q.payment!,quote_digest:'c'.repeat(64)}},{...q,quote:{...q.quote!,expires_at:epoch/1000}},{...q,quote:{...q.quote!,terms:{} as never}}])expect(quoteBlock(changed,scope,'pro')).toBeTruthy();
    for(const changed of [{...scope,safe:'other'},{...scope,address:'0x'+'4'.repeat(40)},{...scope,chain:'mainnet',chainId:1}])expect(quoteBlock(q,changed,'pro')).toBeTruthy();
    expect(quoteBlock(q,scope,'basic')).toBeTruthy();
  });
  it('the explicit review action re-reads the quote then sends exact consent, not collection',async()=>{
    const q=quote();const calls=vi.fn(async(tool:string)=>tool==='present_subscription_quote'?q:{confirmed:true,tier:'pro',payment:q.payment,expires_at:q.quote!.expires_at});
    const confirmed=await confirmReviewedPayment(q,scope,{call:asCall(calls)});
    expect(calls.mock.calls.map(c=>c[0])).toEqual(['present_subscription_quote','confirm_subscription']);
    expect(calls).toHaveBeenLastCalledWith('confirm_subscription',{tier:'pro',payment:q.payment});expect(confirmed.confirmed).toBe(true);
  });
  it('fresh digest, revision, tier, module, or expiry changes require another explicit review',async()=>{
    const q=quote();
    for(const change of [{quote_digest:'c'.repeat(64)},{revision:5},{terms:{...q.quote!.terms,tier_id:'basic'}},{payer:{...q.quote!.payer,module_address:'0x'+'4'.repeat(40)}},{expires_at:q.quote!.expires_at-1}]){
      const calls=vi.fn(async()=>({...q,quote:{...q.quote!,...change}}));
      await expect(confirmReviewedPayment(q,scope,{call:asCall(calls)})).rejects.toThrow('quote changed');expect(calls).toHaveBeenCalledTimes(1);
    }
  });
  it('changing Safe or plan during quote read prevents the confirmation write',async()=>{
    const q=quote();const op=new ScopedOperation();op.select('base/pro');const ticket=op.begin()!;
    const calls=vi.fn(async()=>{op.select('other/basic');return q;});
    await expect(confirmReviewedPayment(q,scope,{call:asCall(calls),valid:()=>op.valid(ticket)})).rejects.toThrow('selected wallet');expect(calls).toHaveBeenCalledTimes(1);
  });
  it('hands confirmed exact terms to shared approval checkout without inventing a transaction',async()=>{
    const q=quote(true),read=vi.fn(async()=>q),checkout=vi.fn();
    await prepareSubscriptionApproval(q,scope,checkout,{call:asCall(read)});
    expect(read).toHaveBeenCalledExactlyOnceWith('present_subscription_quote',{safe:scope.safe,tier:'pro'});
    expect(checkout).toHaveBeenCalledExactlyOnceWith({scope,payment:q.payment,tier:'pro',quote:q});
    checkout.mockClear();await expect(prepareSubscriptionApproval(quote(false),scope,checkout,{call:asCall(vi.fn(async()=>quote(false)))})).rejects.toThrow('Confirm');expect(checkout).not.toHaveBeenCalled();
  });
});

describe('reconciliation (Changes to approve reads it)',()=>{
  it('reconciliation is a scoped no-collection status request, even after quote expiry',async()=>{
    const calls=vi.fn(async()=>account);vi.setSystemTime(epoch+9999999);await reconcilePayment(scope,asCall(calls));expect(calls).toHaveBeenCalledExactlyOnceWith('get_billing_status',{safe:scope.safe,refresh_index:true});
  });
});

describe('a payment still being indexed', () => {
  it('blocks review with the activating line instead of a malformed quote', () => {
    const activating = {safe:scope.safe,quote:null,activating:true,next:'x'} as unknown as SubscriptionQuote;
    expect(quoteBlock(activating,scope,'pro')).toBe('Payment received. Access is activating — no new payment is needed.');
  });
});
