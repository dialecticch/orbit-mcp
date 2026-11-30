import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,describe,expect,it,vi} from 'vitest';
import {consoleCall} from '../api';
import {FUNDING_PLAN_APPROVE,FundingPlanCard,FundingPlanView,hasSpends,lineStateWords,type FundingPlan} from './FundingPlanCard';

vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(),TOKEN:'t'}));
const sign=vi.hoisted(()=>vi.fn());
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:sign,isPending:false}),useAccount:()=>({isConnected:true})}));
vi.mock('@rainbow-me/rainbowkit',()=>({useConnectModal:()=>({openConnectModal:vi.fn()})}));

const digest='0x'+'cd'.repeat(32);
const plan=(status:FundingPlan['status']='awaiting_approval'):FundingPlan=>({
 digest,status,approved:status!=='awaiting_approval',expires_at:0,stopped:status==='stopped'?'Something changed since you approved, so Orbit paused and sent nothing more. Review the updated plan.':null,
 note:status==='awaiting_approval'?'Approve once and Orbit carries this out step by step.':'Approved.',
 networks:[
  {chain:'base',name:'Base',reserve:'Your agent keeps at least 0.0010 ETH on Base for its own gas.',lines:[
   {id:'guardian:base',kind:'guardian',words:'Up to 0.0003 ETH to your guardian on Base, from your agent’s gas. Network fees up to 0.0001 ETH.',state:{state:'waiting'}},
  ]},
  {chain:'hyperevm',name:'HyperEVM',reserve:null,lines:[
   {id:'gas_route:hyperevm',kind:'gas_route',words:'Moves up to 0.0012 ETH of your agent’s gas from Base to HyperEVM, so setup can continue there.',state:{state:'sent'}},
  ]},
 ],
});
const text=(v:ReactTestRenderer)=>JSON.stringify(v.toJSON());

let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.clearAllMocks();vi.unstubAllGlobals();});

describe('one spending plan, approved once on the page (#233 gap 5)',()=>{
 it('lists every spend per network, the reserve kept, and one approve button',async()=>{
  await act(async()=>{view=create(<FundingPlanView plan={plan()} busy={false} onApprove={()=>{}} onRefresh={()=>{}} line={null}/>);});
  const t=text(view!);
  expect(t).toContain('What your agent may spend');
  expect(t).toContain('Base');expect(t).toContain('HyperEVM');
  expect(t).toContain('to your guardian');expect(t).toContain('from Base to HyperEVM');
  expect(t).toContain('Your agent keeps at least');
  expect(view!.root.findAllByType('button').map(b=>b.children.join(''))).toEqual(['Approve spending']);
  expect(t).not.toMatch(/digest|co-?owner|revision|calldata|Relay|WETH|curator|0x[0-9a-f]/i);
 });
 it('an approved plan shows where each step stands and asks for nothing',async()=>{
  await act(async()=>{view=create(<FundingPlanView plan={plan('active')} busy={false} onApprove={()=>{}} onRefresh={()=>{}} line={null}/>);});
  expect(view!.root.findAllByType('button')).toHaveLength(0);
  expect(text(view!)).toContain('"Done"');
  expect(lineStateWords({state:'not_needed'})).toBe('Not needed');
  expect(lineStateWords({state:'waiting'})).toBeNull();
  // A transfer that never went through is never "Done".
  expect(lineStateWords({state:'failed'})).toBe('Didn’t go through, nothing was moved');
 });
 it('R4: a failed step says what it cost, and a plan with one is never "done"',async()=>{
  expect(lineStateWords({state:'failed',fees_paid:true})).toBe('Didn’t go through; only network fees were paid');
  expect(lineStateWords({state:'failed',fees_paid:false})).toBe('Didn’t go through, nothing was moved');
  expect(lineStateWords({state:'failed',fees_paid:true,refund_check:true})).toBe('Didn’t arrive; check your agent’s wallet for a refund');
  const p=plan('unfinished');
  p.networks[1].lines[0].state={state:'failed',fees_paid:true};
  p.note='Some steps didn’t go through, so nothing more is sent under this plan. Review a new one.';
  await act(async()=>{view=create(<FundingPlanView plan={p} busy={false} onApprove={()=>{}} onRefresh={()=>{}} line={null}/>);});
  const t=text(view!);
  expect(t).toContain('Some spending didn’t go through');
  expect(t).not.toContain('Spending done');expect(t).not.toContain('Everything');
  expect(t).toContain('only network fees were paid');
  expect(view!.root.findAllByType('button').map(b=>b.children.join(''))).toEqual(['Review a new plan']);
 });
 it('a stopped plan says why and offers a new one',async()=>{
  await act(async()=>{view=create(<FundingPlanView plan={plan('stopped')} busy={false} onApprove={()=>{}} onRefresh={()=>{}} line={null}/>);});
  expect(text(view!)).toContain('Something changed since you approved');
  expect(view!.root.findAllByType('button').map(b=>b.children.join(''))).toEqual(['Review a new plan']);
 });
 // A refusal marked retry:false offers no retry; Orbit's sentence says what to do instead.
 it('a refusal Orbit marks as not retryable offers no new plan',async()=>{
  await act(async()=>{view=create(<FundingPlanView plan={plan('stopped')} busy={false} onApprove={()=>{}} onRefresh={()=>{}} line="Your agent wallet is short of gas for this route." canRetry={false}/>);});
  expect(view!.root.findAllByType('button').map(b=>b.children.join(''))).toEqual([]);
  expect(text(view!)).toContain('short of gas');
 });
 it('nothing is shown when there is nothing to spend',()=>{
  expect(hasSpends({...plan(),networks:[]})).toBe(false);
  expect(hasSpends(null)).toBe(false);
 });
 it('approving posts exactly the shown plan to the owner route, then Orbit carries it out',async()=>{
  vi.mocked(consoleCall).mockImplementation(async(action:string)=>action==='get_funding_plan'?plan():plan('active'));
  const fetchMock=vi.fn(async()=>new Response(JSON.stringify(plan('active')),{status:200}));
  vi.stubGlobal('fetch',fetchMock);
  await act(async()=>{view=create(<FundingPlanCard/>);});
  expect(vi.mocked(consoleCall)).toHaveBeenCalledWith('get_funding_plan',{});
  await act(async()=>{view!.root.findByType('button').props.onClick();});
  const approveCalls=(fetchMock.mock.calls as unknown as [string,RequestInit][]).filter(([u])=>u===FUNDING_PLAN_APPROVE);
  expect(approveCalls).toHaveLength(1);
  const [url,init]=approveCalls[0] as unknown as [string,RequestInit];
  expect(url).toBe(FUNDING_PLAN_APPROVE);
  expect(init.method).toBe('POST');
  expect(JSON.parse(String(init.body))).toEqual({digest});
  expect((init.headers as Record<string,string>).Authorization).toBe('Bearer t');
  expect(vi.mocked(consoleCall)).toHaveBeenCalledWith('run_funding_plan',{});
  // The approval is never a console action or an agent tool.
  expect(vi.mocked(consoleCall).mock.calls.map(c=>c[0])).not.toContain('approve_funding_plan');
 });
 it('a refused approval says so and sends nothing',async()=>{
  vi.mocked(consoleCall).mockImplementation(async()=>plan());
  vi.stubGlobal('fetch',vi.fn(async()=>new Response(JSON.stringify({error:'This spending plan changed since it was shown. Review the current one.'}),{status:409})));
  await act(async()=>{view=create(<FundingPlanCard/>);});
  await act(async()=>{view!.root.findByType('button').props.onClick();});
  expect(text(view!)).toContain('changed since it was shown');
  expect(vi.mocked(consoleCall).mock.calls.map(c=>c[0])).not.toContain('run_funding_plan');
 });
 // Step 3 on Home shows the card (console/homeSetupKeyStep.test.tsx mounts Home's setup card); Home carries an approved plan out.
 it('Home carries an approved plan out',async()=>{
  const fs=await import('node:fs');
  const home=fs.readFileSync(new URL('../console/HomePage.tsx',import.meta.url),'utf8');
  expect(home).toContain('useFundingPlanRunner(true)');
 });

});

// When limits are owed too (first setup), approving the plan asks Orbit first for one signature.
describe('one signature for the plan and the limits',()=>{
 const Q={status:'needs_owner_signature',changed:false,message_to_sign:'Orbit setup approval: spending plan and limits\nCheck code: 0xabc/1',limits_change:'Limits v1: your first limits, as shown to you, counted in US dollars',limits_currency:'usd-reference',
  mandate:[{label:'Per-action cap',value:'$500.00'}],currency_by_safe:[],who_signs:'One wallet signs.',
  check_code_parts:{plan_digest:digest,plan_expires_at:4102444800,proposal_id:'p1',mandate_keccak:'0x'+'e'.repeat(64),check_code:'0xabc',safes:[{network:'base',chain_id:8453,address:'0x'+'5'.repeat(40),not_created_yet:true,owners:['0x'+'a'.repeat(40)],threshold:1}]},
  plan:plan(),proposal_id:'p1',limits_version:1,confirm:'ref-1',expires_at:4102444800,valid_for_s:900};
 it('shows the one screen instead of approving the plan alone, and carries the plan out once approved',async()=>{
  sign.mockResolvedValue('0x'+'9'.repeat(130));
  vi.mocked(consoleCall).mockImplementation(async(action:string)=>action==='get_funding_plan'?plan():plan('active'));
  const f=vi.fn(async(u:string)=>new Response(JSON.stringify(u.endsWith('/question')?Q:{status:'approved',owner_sentence:'Your spending plan is approved and your limits are active.',signed_by:'0x'+'a'.repeat(40),limits:{},plan:{},next:''})));
  vi.stubGlobal('fetch',f);
  await act(async()=>{view=create(<FundingPlanCard/>);});
  await act(async()=>{view!.root.findByType('button').props.onClick();});
  for(let i=0;i<3;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
  expect(text(view!)).toContain('Per-action cap');
  expect(f.mock.calls.filter(([u])=>u===FUNDING_PLAN_APPROVE)).toHaveLength(0);
  const go=view!.root.findAllByType('button').find(b=>b.children.join('')==='Sign and approve')!;
  await act(async()=>{go.props.onClick();});
  for(let i=0;i<3;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
  expect(f.mock.calls.filter(([u])=>u===FUNDING_PLAN_APPROVE)).toHaveLength(0);
  expect(vi.mocked(consoleCall)).toHaveBeenCalledWith('run_funding_plan',{});
 });
});
