import {describe,expect,it,vi} from 'vitest';
import {renderToStaticMarkup} from 'react-dom/server';
import {act,create} from 'react-test-renderer';
import type {BillingRead} from '../api';
import {BillingView,dayWords} from './BillingPage';
import {parseOwnerNavigation,serializeOwnerNavigation,type OwnerRoute} from './ownerNavigation';
import {sidebarItemOf,sidebarRoute} from './sidebarModel';

const billing:BillingRead={plan:'Pro',state:'active',state_words:'Active',
 next_payment_due:'2026-11-12T00:00:00Z',auto_renew:{on:true,words:'Renews by itself from your Safe'},status_line:null,
 notices:[{title:'Your plan renews soon',detail:'In 13 days'}]};
const text=(html:string)=>html.replace(/<[^>]+>/g,' ');

// The Rules page's own tests are in rulesPages.test.tsx.
// The new Billing and Change plan views are covered in billingPages15.test.tsx.
describe('Billing page',()=>{
 const payments={lines:[],failed:false,onRetry:()=>{}};
 const props={payments,onChangePlan:()=>{},onRenew:()=>{},onRenewal:()=>{}};
 it('shows the plan and the next payment as words',()=>{
  const t=text(renderToStaticMarkup(<BillingView billing={{...billing,next_payment_due:'2026-11-10T00:00:00Z'}} {...props}/>));
  for(const w of ['Pro','Active','Next payment due','10 November 2026','Renews by itself from your Safe','Your plan renews soon'])expect(t).toContain(w);
  // One plan, one date: the end of the period paid for. Never a later one.
  expect(t).not.toContain('Paid through');expect(t).not.toContain('Plan stays on until');expect(t).not.toContain('12 November 2026');
 });
 it('leaves out dates it does not have',()=>{
  const t=text(renderToStaticMarkup(<BillingView billing={{...billing,next_payment_due:null,notices:[]}} {...props}/>));
  expect(t).not.toContain('Next payment due');expect(t).not.toContain('Plan stays on until');expect(t).not.toContain('Invalid');expect(t).toContain('No payments in the last 90 days.');
  expect(dayWords('not a date')).toBeNull();
 });
 it('opens Change plan',async()=>{
  const onChangePlan=vi.fn();
  let view:ReturnType<typeof create>;
  await act(async()=>{view=create(<BillingView billing={billing} {...props} onChangePlan={onChangePlan}/>);});
  await act(async()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Change plan')!.props.onClick());
  expect(onChangePlan).toHaveBeenCalled();
 });
});

describe('Rules and Billing navigation',()=>{
 it('are pages that survive the address bar, with or without a Safe',()=>{
  const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
  for(const item of ['rules','billing'] as const)for(const s of [scope,undefined]){
   const route=sidebarRoute(item,s);
   expect(route.page).toBe(item);
   const parsed=parseOwnerNavigation(serializeOwnerNavigation(route));
   expect(parsed.kind).toBe('route');
   expect(sidebarItemOf((parsed as {route:OwnerRoute}).route)).toBe(item);
  }
 });
 it('keeps old Settings links in their area',()=>{
  expect(sidebarItemOf({page:'settings',group:'packages',item:'subscription'})).toBe('billing');
  expect(sidebarItemOf({page:'settings',group:'permissions',item:'mandate'})).toBe('rules');
 });
});
