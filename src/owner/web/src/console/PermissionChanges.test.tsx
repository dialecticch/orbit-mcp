import {describe,it,expect} from 'vitest';
import {renderToStaticMarkup} from 'react-dom/server';
import {PermissionChanges,type PermissionReview,type TransferPermission} from './PermissionChanges';
import {reviewedControlValue} from './OnchainControlsPanel';
const address='0x'+'1'.repeat(40);
const native=(amount:string,role='Operator'):TransferPermission=>({kind:'native_fixed',recipient:address,role,wrapped_token:address,forwarder:address,amount_base_units:amount});
const review=(before:TransferPermission[],requested:TransferPermission[]):PermissionReview=>({before:{root:'before-root',transfers:before,unverified_actions:[]},requested:{root:'requested-root',transfers:requested,unverified_actions:[]},native_symbol:'HYPE',gas_revision:'exact-gas-revision',erc20_revision:null});
describe('frozen permission meaning',()=>{
 it('renders exact before/requested native amounts and root-bound evidence',()=>{
  const html=renderToStaticMarkup(<PermissionChanges review={review([native('1')],[native('3000000000000000')])}/>);
  for(const text of ['Operator top-up','0.000000000000000001 HYPE per call','0.003 HYPE per call','repeatable',address])expect(html).toContain(text);
  expect(html).not.toContain('<details');expect(html).not.toContain('exact-gas-revision');
  expect(renderToStaticMarkup(<PermissionChanges review={review([],[native('1500000000000000','Guardian')])}/>)).toContain('0.0015 HYPE per call');
 });
 it('shows the wait between two top-ups in plain words, and a wait added to an unchanged amount as a change',()=>{
  const timed:TransferPermission={...native('2000000000000000'),min_interval_seconds:28800} as TransferPermission;
  const html=renderToStaticMarkup(<PermissionChanges review={review([native('2000000000000000')],[timed])}/>);
  for(const text of ['Operator top-up','0.002 HYPE per call, at most once every 8 hours','Fixed amount each call, at most once every 8 hours for this wallet.'])expect(html).toContain(text);
  expect(html).not.toContain('repeatable');expect(html).not.toContain('unchanged');
  expect(renderToStaticMarkup(<PermissionChanges review={review([timed],[timed])}/>)).toContain('unchanged');
 });
 it('shows removals, runtime token amounts, unchanged entries and undecoded transfers truthfully',()=>{
  const token:TransferPermission={kind:'erc20',recipient:address,token:address};
  const r=review([native('1')],[token]);r.requested.unverified_actions=['unverified.transfer'];
  const html=renderToStaticMarkup(<PermissionChanges review={r}/>);
  for(const text of ['No permission','Amount chosen per call','no amount or cumulative cap','unverified.transfer'])expect(html).toContain(text);
  expect(renderToStaticMarkup(<PermissionChanges review={review([token],[token])}/>)).toContain('unchanged');
 });
 it('names a price row by its token, never by a bare address (U-RC4-1)',()=>{
  const token='0x'+'a'.repeat(40),feed='0x'+'b'.repeat(40),zero='0x'+'0'.repeat(40);
  const names={[token]:'Apple Inc.',[feed]:'Apple Inc.'};
  expect(reviewedControlValue(`feeds.${token}.registered`,true,names)).toEqual({label:'Price for Apple Inc.',value:'Registered'});
  expect(reviewedControlValue(`feeds.${token}.first`,feed,names)).toEqual({label:'Price source 1 for Apple Inc.',value:'Set'});
  expect(reviewedControlValue(`feeds.${token}.second`,zero,names)).toEqual({label:'Price source 2 for Apple Inc.',value:'None'});
  expect(reviewedControlValue(`feeds.${token}`,{registered:true,first:feed,second:zero},names)).toEqual({label:'Price for Apple Inc.',value:'Registered'});
  expect(reviewedControlValue(`feeds.${token}`,null,names)?.value).toBe('Not configured');
  expect(reviewedControlValue(`feed_thresholds_seconds.${feed}`,'432000',names)).toEqual({label:'Price age limit for Apple Inc.',value:'5 days'});
  expect(reviewedControlValue(`feed_thresholds_seconds.${feed}`,'3600')?.value).toBe('1 hour');
  expect(reviewedControlValue(`feed_thresholds_seconds.${feed}`,'90')?.value).toBe('90 seconds');
  // Server names are keyed lowercase; a checksummed field still finds them.
  expect(reviewedControlValue(`feeds.${'0x'+'A'.repeat(40)}.registered`,true,names)?.label).toBe('Price for Apple Inc.');
  // No name: the address in full, never a short form.
  expect(reviewedControlValue(`feeds.${token}.registered`,true)?.label).toBe(`Price for token ${token}`);
  for(const r of [reviewedControlValue(`feeds.${token}.registered`,true),reviewedControlValue(`feeds.${token}.first`,feed),reviewedControlValue(`feed_thresholds_seconds.${feed}`,'60')])
   for(const text of [r!.label,r!.value])expect(text).not.toContain('…');
 });
 it('reads a route that never existed as not configured on the before side, removed only when requested (U-RC4-3)',()=>{
  const token='0x'+'a'.repeat(40),zero='0x'+'0'.repeat(40);
  const names={[token]:'Apple Inc.'};
  expect(reviewedControlValue(`feeds.${token}.registered`,false,names,'before')).toEqual({label:'Price for Apple Inc.',value:'Not configured'});
  expect(reviewedControlValue(`feeds.${token}.registered`,false,names,'requested')).toEqual({label:'Price for Apple Inc.',value:'Removed'});
  expect(reviewedControlValue(`feeds.${token}`,{registered:false,first:zero,second:zero},names,'before')?.value).toBe('Not configured');
  expect(reviewedControlValue(`feeds.${token}`,{registered:false,first:zero,second:zero},names,'requested')?.value).toBe('Removed');
  expect(reviewedControlValue(`feeds.${token}.registered`,true,names,'before')?.value).toBe('Registered');
 });
});
