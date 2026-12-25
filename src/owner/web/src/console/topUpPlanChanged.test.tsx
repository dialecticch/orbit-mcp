import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {ProtectionOffCard} from './ProtectionTopUp';
import {consoleCall} from '../api';
vi.mock('../api',()=>({consoleCall:vi.fn()}));
// The amount protection needs can change between reading the plan and approving it. Orbit then refuses and sends nothing.
// The card reads the plan again, shows the new amount with Orbit's reason, and the next approval is for that plan.
let view:ReactTestRenderer;
afterEach(()=>{act(()=>view?.unmount());vi.clearAllMocks();});
const identity={safe:'base-safe',expected_safe:'0x'+'1'.repeat(40),expected_chain_id:8453};
const plan=(revision:string,amount:string)=>({scope:{chain:'base',safe:identity.safe,chainId:identity.expected_chain_id,address:identity.expected_safe},revision,available:true,route:'transfer',lastEnable:'none',expires_at:Math.floor(Date.now()/1000)+300,plain:{amount,estimatedFee:'0.00001 ETH'}});
const refused=(code:string,words:string)=>Object.assign(new Error('x'),{status:422,data:{code,owner_words:words}});
const text=()=>JSON.stringify(view.toJSON());
const approve=()=>view.root.findAllByType('button').find(b=>[b.props.children].flat().join('')==='Approve and turn on protection');
const flush=async()=>{await act(async()=>{for(let k=0;k<6;k++)await Promise.resolve();});};
const sent=()=>vi.mocked(consoleCall).mock.calls.filter(c=>c[0]==='enable_guardian_protection').map(c=>(c[1] as {revision:string}).revision);
const show=async()=>{await act(async()=>{view=create(<ProtectionOffCard identity={identity} network="Base" onSetup={()=>{}} onChanged={()=>{}}/>);});await flush();};
it('shows the new amount after a refusal for a changed plan, and approves that one next',async()=>{
 const plans=[plan('old','0.001 ETH'),plan('new','0.002 ETH')];
 vi.mocked(consoleCall).mockImplementation((async(tool:string,args:{revision?:string})=>{
  if(tool==='get_protection_plan')return plans.length>1?plans.shift():plans[0];
  if(tool==='enable_guardian_protection'&&args.revision==='old')throw refused('protection_plan_changed','The amount changed. Nothing was sent.');
  return {};
 }) as never);
 await show();
 expect(text()).toContain('0.001 ETH');
 await act(async()=>{approve()!.props.onClick();});await flush();
 expect(text()).toContain('0.002 ETH');
 expect(text()).not.toContain('0.001 ETH');
 expect(text()).toContain('The amount changed. Nothing was sent.');
 expect(sent()).toEqual(['old']); // the new amount waits for its own approval
 await act(async()=>{approve()!.props.onClick();});await flush();
 expect(sent()).toEqual(['old','new']);
});
it('offers no approval while the new plan is being read',async()=>{
 let reads=0;
 vi.mocked(consoleCall).mockImplementation((async(tool:string)=>{
  if(tool==='get_protection_plan')return reads++?new Promise(()=>{}):plan('old','0.001 ETH');
  throw refused('protection_plan_changed','The amount changed. Nothing was sent.');
 }) as never);
 await show();
 await act(async()=>{approve()!.props.onClick();});await flush();
 expect(approve()).toBeUndefined();
 expect(text()).not.toContain('0.001 ETH');
});
it('keeps the plan after any other refusal',async()=>{
 vi.mocked(consoleCall).mockImplementation((async(tool:string)=>{
  if(tool==='get_protection_plan')return plan('old','0.001 ETH');
  throw refused('other','Try again in a moment.');
 }) as never);
 await show();
 await act(async()=>{approve()!.props.onClick();});await flush();
 expect(text()).toContain('Try again in a moment.');
 expect(vi.mocked(consoleCall).mock.calls.filter(c=>c[0]==='get_protection_plan')).toHaveLength(1);
});
