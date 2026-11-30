// get_funding_plan refusals carry {code, retry} in the body's `data`, and consoleCall puts the body on `err.body`.
// This goes through the real consoleCall (only fetch is stubbed), so the card sees the shape Orbit sends.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {FundingPlanCard,type FundingPlan} from './FundingPlanCard';

const plan:FundingPlan={digest:'0x'+'cd'.repeat(32),status:'stopped',approved:true,expires_at:0,note:'Approved.',
 stopped:'Something changed since you approved, so Orbit paused and sent nothing more. Review the updated plan.',
 networks:[{chain:'base',name:'Base',reserve:null,lines:[{id:'guardian:base',kind:'guardian',words:'Up to 0.0003 ETH to your guardian on Base.',state:{state:'waiting'}}]}]};

let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();});

const reply=(status:number,body:unknown)=>({ok:status<400,status,text:async()=>JSON.stringify(body)});
const buttons=()=>view!.root.findAllByType('button').map(b=>b.children.join(''));
const text=()=>JSON.stringify(view!.toJSON());

async function refuseWith(retry:boolean){
 const calls:string[]=[];
 vi.stubGlobal('fetch',vi.fn(async(url:string,init:RequestInit)=>{
  const input=JSON.parse(String(init.body??'{}'));calls.push(`${url} ${init.body}`);
  if(String(url).endsWith('/get_funding_plan')&&!input.refresh)return reply(200,plan);
  return reply(400,{error:'Your agent’s wallet doesn’t have enough gas for this plan.',code:'source_gas_short',data:{code:'source_gas_short',retry}});
 }));
 await act(async()=>{view=create(<FundingPlanCard/>);});
 await act(async()=>{await Promise.resolve();});
 const review=view!.root.findAllByType('button').find(b=>b.children.join('')==='Review a new plan')!;
 await act(async()=>{review.props.onClick();});
 for(let i=0;i<4;i++)await act(async()=>{await Promise.resolve();});
 return calls;
}

it('a retry:false refusal offers no new plan, says what to do, and lets the owner check again without a reload',async()=>{
 const calls=await refuseWith(false);
 expect(buttons()).not.toContain('Review a new plan');
 expect(text()).toContain('Your agent’s wallet needs more for network fees first. Send it some, then check again.');
 const check=view!.root.findAllByType('button').find(b=>b.children.join('')==='Check again')!;
 const before=calls.length;
 await act(async()=>{check.props.onClick();});
 for(let i=0;i<4;i++)await act(async()=>{await Promise.resolve();});
 expect(calls.length).toBe(before+1);
 expect(calls[calls.length-1]).toContain('"refresh":true');
});

it('a retry:true refusal keeps "Review a new plan" and adds no next step',async()=>{
 await refuseWith(true);
 expect(buttons()).toContain('Review a new plan');
 expect(buttons()).not.toContain('Check again');
 expect(text()).not.toContain('then check again');
});
