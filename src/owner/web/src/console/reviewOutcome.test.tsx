// After the owner approves a review: the sending line only once the owner has signed; an unknown outcome
// says so and offers no second try; other refusals keep today's lines.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
// The page always has a window; this test runs in node, so give it one to carry the signed event.
if(typeof window==='undefined')vi.stubGlobal('window',new EventTarget());
const decide=vi.hoisted(()=>vi.fn());
const list=vi.hoisted(()=>vi.fn());
vi.mock('../api',()=>({decideReview:decide,resetLossLimit:vi.fn(),getNeedsYou:list}));
import {clearReviewHolds} from './reviewHold';
import {REVIEW_READING_RETRY,APPROVE_UNCONFIRMED,DECIDE_FAILED,REVIEW_DROPPED,REVIEW_NOT_SENT,REVIEW_REVERTED,REVIEW_OUTCOME_UNKNOWN,REVIEW_SENT_UNCONFIRMED,REVIEW_SENDING,ReviewActions,reviewRefusedLine} from './NeedsYouList';
import {OWNER_SIGNED_EVENT} from '../ownerSign';

let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;decide.mockReset();list.mockReset();clearReviewHolds();});
const refused=(status:number,body:unknown)=>Object.assign(new Error('x'),{status,body});
const flush=async()=>{for(let i=0;i<3;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});};
const said=(role:string)=>view!.root.findAll(n=>n.props.role===role).map(n=>n.children.join(''));
const buttons=()=>view!.root.findAllByType('button').map(b=>b.children.join(''));
async function open(onDone=vi.fn()){
 clearReviewHolds();
 await act(async()=>{view=create(<ReviewActions item={{review:{id:'r1'}} as never} onDone={onDone}/>);});
 return onDone;
}
const press=async()=>{await act(async()=>{view!.root.findAllByType('button').find(b=>b.children.join('')==='Approve')!.props.onClick();});};
const signed=(path='/api/confirmations/r1/approve')=>act(async()=>{window.dispatchEvent(new CustomEvent(OWNER_SIGNED_EVENT,{detail:{path}}));});

it('says it is sending only after the owner signed this approval',async()=>{
 let answer:(v:unknown)=>void=()=>{};
 decide.mockReturnValue(new Promise(r=>{answer=r;}));
 const onDone=await open(); await press(); await flush();
 expect(buttons()).toEqual(['Approving…','Reject']);
 expect(said('status')).toEqual([]);
 await signed('/api/confirmations/other/approve');
 expect(said('status')).toEqual([]);
 await signed();
 expect(said('status')).toEqual([REVIEW_SENDING]);
 await act(async()=>{answer({approved:true});}); await flush();
 expect(onDone).toHaveBeenCalledTimes(1);
});
it('an unknown outcome says so, without a second try',async()=>{
 decide.mockRejectedValue(refused(422,{approved:false,code:'broadcast_unknown',error:'broadcast unknown'}));
 await open(); await press(); await flush();
 expect(said('status')).toEqual([REVIEW_OUTCOME_UNKNOWN]);
 expect(said('alert')).toEqual([]);
 expect(buttons()).toEqual([]);
});
it('an approval that failed with no code, or no answer at all, never says try again',async()=>{
 decide.mockRejectedValue(refused(422,{approved:false,error:'something internal'}));
 await open(); await press(); await flush();
 expect(said('alert')).toEqual([APPROVE_UNCONFIRMED]);
 await act(async()=>view?.unmount());
 decide.mockRejectedValue(new TypeError('Failed to fetch'));
 await open(); await press(); await flush();
 expect(said('alert')).toEqual([APPROVE_UNCONFIRMED]);
});
it('a refusal that may pass on a retry keeps today’s line',async()=>{
 decide.mockRejectedValue(refused(422,{approved:false,code:'service_busy',retry:true,review:'pending',error:'busy'}));
 await open(); await press(); await flush();
 expect(said('alert')).toEqual([DECIDE_FAILED]);
});
it('sent but turned down, or never taken by the network, say so without a second try',async()=>{
 for(const [status,line] of [['reverted',REVIEW_REVERTED],['dropped',REVIEW_DROPPED]] as const){
  decide.mockResolvedValue({approved:true,result:{status}});
  const onDone=await open(); await press(); await flush();
  expect(said('status')).toEqual([line]);
  expect(buttons()).toEqual([]);
  expect(onDone).not.toHaveBeenCalled();
  await act(async()=>view?.unmount());
 }
});
it('a cancelled confirmation shows nothing new and no sending line',async()=>{
 decide.mockRejectedValue(refused(403,{code:'owner_signature_required'}));
 await open(); await press(); await flush();
 expect(said('alert')).toEqual([]);
 expect(said('status')).toEqual([]);
});
it('a 200 whose send is not known yet says so, without a second try',async()=>{
 for(const [status,line] of [['pending',REVIEW_SENT_UNCONFIRMED],['sent_waiting_for_hyperliquid',REVIEW_SENT_UNCONFIRMED],['unknown_broadcast',REVIEW_OUTCOME_UNKNOWN]] as const){
  decide.mockResolvedValue({approved:true,result:{status}});
  const onDone=await open(); await press(); await flush();
  expect(said('status')).toEqual([line]);
  expect(buttons()).toEqual([]);
  expect(onDone).not.toHaveBeenCalled();
  await act(async()=>view?.unmount());
 }
});
it('a 200 that succeeded refreshes the list as before',async()=>{
 decide.mockResolvedValue({approved:true,result:{status:'success'}});
 const onDone=await open(); await press(); await flush();
 expect(onDone).toHaveBeenCalledTimes(1);
});
it('the stale-reading refusal is told apart by its rule, never shown',async()=>{
 const {refusalKey}=await import('./NeedsYouList');
 expect(refusalKey({code:'policy_denied',rule:'global.caps.concentration.nav_stale_safe'})).toBe('nav_stale_safe');
 expect(refusalKey({code:'policy_denied',rule:'chains.max_nav_allocation_pct.nav_stale_safe'})).toBe('nav_stale_safe');
 expect(refusalKey({code:'policy_denied',rule:'global.caps.per_tx'})).toBe('policy_denied');
 decide.mockRejectedValue(refused(422,{approved:false,code:'policy_denied',rule:'global.caps.concentration.nav_stale_safe',error:'x'}));
 await open(); await press(); await flush();
 expect(said('alert')).toEqual([reviewRefusedLine('your limits couldn’t be checked against your latest balances')]);
});
it('a failed check just before sending says so, never its own code',async()=>{
 decide.mockRejectedValue(refused(422,{approved:false,code:'sim_failed',rule:'execution_reverted',retry:false,error:'x'}));
 await open(); await press(); await flush();
 expect(said('alert')).toEqual([reviewRefusedLine('a check just before sending showed it wouldn’t go through')]);
 expect(said('alert').join(' ')).not.toContain('execution_reverted');
});
it('another limit, and a refusal with no clause, never say try again',async()=>{
 decide.mockRejectedValue(refused(422,{approved:false,code:'policy_denied',rule:'global.caps.per_tx',retry:false,error:'x'}));
 await open(); await press(); await flush();
 expect(said('alert')).toEqual([reviewRefusedLine('it would go over one of your limits')]);
 await act(async()=>view?.unmount());
 decide.mockRejectedValue(refused(422,{approved:false,code:'refused:amount',retry:false,error:'x'}));
 await open(); await press(); await flush();
 expect(said('alert')).toEqual([REVIEW_NOT_SENT]);
 expect(said('alert').join(' ')).not.toContain('try again');
});
it('the review as Orbit left it decides whether Approve stays',async()=>{
 const body=(review:string,extra={})=>refused(422,{approved:false,error:'x',review,...extra});
 decide.mockRejectedValue(body('pending',{code:'policy_denied',rule:'global.caps.concentration.nav_stale_safe',retry:false}));
 await open(); await press(); await flush();
 expect(buttons()).toEqual(['Approve','Reject']);
 expect(said('alert')).toEqual([REVIEW_READING_RETRY]);
 await act(async()=>view?.unmount());
 decide.mockRejectedValue(body('pending',{code:'service_busy',retry:true}));
 await open(); await press(); await flush();
 expect(buttons()).toEqual(['Approve','Reject']);
 expect(said('alert')).toEqual([DECIDE_FAILED]);
 await act(async()=>view?.unmount());
 decide.mockRejectedValue(body('failed',{code:'policy_denied',rule:'global.caps.concentration.nav_stale_safe',retry:false}));
 await open(); await press(); await flush();
 expect(buttons()).toEqual([]);
 expect(said('alert')).toEqual([reviewRefusedLine('your limits couldn’t be checked against your latest balances')]);
 await act(async()=>view?.unmount());
 decide.mockRejectedValue(body('unresolved',{code:'broadcast_unknown',retry:false}));
 await open(); await press(); await flush();
 expect(buttons()).toEqual([]);
 expect(said('status')).toEqual([REVIEW_OUTCOME_UNKNOWN]);
 await act(async()=>view?.unmount());
 decide.mockRejectedValue(body('executing',{code:'rpc_error',retry:false}));
 await open(); await press(); await flush();
 expect(buttons()).toEqual([]);
 expect(said('alert')).toEqual([APPROVE_UNCONFIRMED]);
});
