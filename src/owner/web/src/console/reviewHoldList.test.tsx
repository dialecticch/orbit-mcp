// Orbit takes a review off its list once it starts sending, often long before the approval answers. The item
// and its line must stay on the page through that read and after an answer that says to keep it.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
if(typeof window==='undefined')vi.stubGlobal('window',new EventTarget());
const decide=vi.hoisted(()=>vi.fn());
vi.mock('../api',()=>({decideReview:decide,resetLossLimit:vi.fn(),hyperliquidNoticeSeen:vi.fn(),hyperliquidResume:vi.fn(),hyperliquidSelfTrading:vi.fn()}));
import {clearReviewHolds} from './reviewHold';
import {DECIDE_FAILED,NeedsYouList,REVIEW_OUTCOME_UNKNOWN,REVIEW_READING_RETRY,REVIEW_SENT_UNCONFIRMED,REVIEW_SENDING} from './NeedsYouList';
import {NeedsYouCard} from './NeedsYouCard';
import {OWNER_SIGNED_EVENT} from '../ownerSign';

let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;decide.mockReset();clearReviewHolds();});
const item={id:'review:r1',kind:'review',title:'Buy BTC perpetual (USDC margin) · market order',detail:'Above your review line of $100.00 a day',network:'hyperevm',since:1,review:{id:'r1',mode:'explicit_approval',expires_unix:2}} as never;
const refused=(status:number,body:unknown)=>Object.assign(new Error('x'),{status,body});
const flush=async()=>{for(let i=0;i<3;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});};
const text=()=>view!.root.findAll(n=>typeof n.type==='string').map(n=>n.children.filter(c=>typeof c==='string').join('')).join('|');
const lines=(role:string)=>view!.root.findAll(n=>n.props.role===role).map(n=>n.children.join(''));
const buttons=()=>view!.root.findAllByType('button').map(b=>b.children.join(''));
const kinds=[
 ['list',(server:unknown[])=><NeedsYouList server={server as never} page={[]} onPage={vi.fn()} onChanged={vi.fn()}/>],
 ['Overview card',(server:unknown[])=><NeedsYouCard server={server as never} page={[]} onPage={vi.fn()} onChanged={vi.fn()}/>],
] as const;

for(const [name,ui] of kinds){
 it(`${name}: the item stays through a list read that drops it mid-approve, and keeps the sent-not-confirmed line`,async()=>{
  let answer:(v:unknown)=>void=()=>{};
  decide.mockReturnValue(new Promise(r=>{answer=r;}));
  await act(async()=>{view=create(ui([item]));});
  await act(async()=>{view!.root.findAllByType('button').find(b=>b.children.join('')==='Approve')!.props.onClick();});
  await act(async()=>{window.dispatchEvent(new CustomEvent(OWNER_SIGNED_EVENT,{detail:{path:'/api/confirmations/r1/approve'}}));});
  await act(async()=>{view!.update(ui([]));}); await flush();
  expect(text()).toContain('Buy BTC perpetual');
  expect(buttons().filter(b=>b==='Approving…'||b==='Reject')).toEqual(['Approving…','Reject']);
  expect(lines('status')).toEqual([REVIEW_SENDING]);
  await act(async()=>{answer({approved:true,result:{status:'pending'}});}); await flush();
  await act(async()=>{view!.update(ui([]));}); await flush();
  expect(text()).toContain('Buy BTC perpetual');
  expect(lines('status')).toEqual([REVIEW_SENT_UNCONFIRMED]);
  expect(buttons()).not.toContain('Approve');
 });
}
it('a 422 broadcast_unknown after the list dropped the item keeps the item and its line',async()=>{
 decide.mockRejectedValue(refused(422,{approved:false,code:'broadcast_unknown',error:'x'}));
 await act(async()=>{view=create(kinds[0][1]([item]));});
 await act(async()=>{view!.root.findAllByType('button').find(b=>b.children.join('')==='Approve')!.props.onClick();});
 await act(async()=>{view!.update(kinds[0][1]([]));}); await flush();
 expect(lines('status')).toEqual([REVIEW_OUTCOME_UNKNOWN]);
 expect(buttons()).toEqual([]);
});
it('the reading refusal keeps the item with its line; Approve again only while the server still lists it',async()=>{
 decide.mockRejectedValue(refused(422,{approved:false,code:'policy_denied',rule:'x.nav_stale_safe',review:'pending',error:'x'}));
 await act(async()=>{view=create(kinds[0][1]([item]));});
 await act(async()=>{view!.root.findAllByType('button').find(b=>b.children.join('')==='Approve')!.props.onClick();}); await flush();
 expect(lines('alert')).toEqual([REVIEW_READING_RETRY]);
 expect(buttons()).toContain('Approve');
 await act(async()=>{view!.update(kinds[0][1]([]));}); await flush();
 expect(text()).toContain('Buy BTC perpetual');
 expect(lines('alert')).toEqual([REVIEW_READING_RETRY]);
 expect(buttons()).toEqual([]);
});
it('a settled success leaves the list to the server',async()=>{
 decide.mockResolvedValue({approved:true,result:{status:'success'}});
 await act(async()=>{view=create(kinds[0][1]([item]));});
 await act(async()=>{view!.root.findAllByType('button').find(b=>b.children.join('')==='Approve')!.props.onClick();}); await flush();
 await act(async()=>{view!.update(kinds[0][1]([]));}); await flush();
 expect(text()).toContain('Nothing needs you.');
});
it('a refusal that may pass on a retry, with the item still listed, keeps Approve',async()=>{
 decide.mockRejectedValue(refused(422,{approved:false,code:'service_busy',retry:true,review:'pending',error:'busy'}));
 await act(async()=>{view=create(kinds[0][1]([item]));});
 await act(async()=>{view!.root.findAllByType('button').find(b=>b.children.join('')==='Approve')!.props.onClick();}); await flush();
 expect(lines('alert')).toEqual([DECIDE_FAILED]);
 expect(buttons()).toEqual(expect.arrayContaining(['Approve','Reject']));
});
