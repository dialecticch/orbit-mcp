import {StrictMode} from 'react';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {consoleCall} from '../api';
import {AddNetworkPlan} from './AddNetworkPlan';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));
vi.mock('wagmi',()=>({useAccount:()=>({isConnected:true}),useSignMessage:()=>({signMessageAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({useConnectModal:()=>({openConnectModal:vi.fn()})}));
// Under React's development double mount the gas progress follows the job to done however React mounts it.
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.resetAllMocks();});
it('follows the gas job to done and opens setup, under StrictMode',async()=>{
 const onContinue=vi.fn();
 vi.stubGlobal('localStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 vi.stubGlobal('fetch',vi.fn(async()=>new Response(JSON.stringify({accepted:true,job:'j'}))));
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>{
  if(name==='get_funding_plan')throw Object.assign(new Error('short'),{data:{code:'source_gas_short',retry:false,options:['orbit_wallet']}});
  if(name==='get_add_network_gas_check')return {chain:'hyperevm',operator:'0x',revision:'0x'+'c'.repeat(64),base_balance_wei:'1',needed_wei:'2',shortfall_wei:'1',shortfall_native:null,approx_usd:null,refusal_code:'source_gas_short',
   gas_top_up:{installed:true,amount_per_call_wei:'400000000000000',safe_wrapped_native_wei:'0',swappable_from:[],calls_needed:2,total_wei:'800000000000000',wait_seconds:0,can_orbit_wallet_pay:true},options:['orbit_wallet']};
  if(name==='get_base_gas_top_up_status')return {state:'done',calls_done:2,calls_total:2};
  throw new Error('Unexpected '+name);
 });
 await act(async()=>{view=create(<StrictMode><AddNetworkPlan chain="hyperevm" sourceAddress={'0x'+'2'.repeat(40)} onContinue={onContinue}/></StrictMode>);});
 for(let i=0;i<4;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 const send=view!.root.findAllByType('button').find(b=>/from Orbit wallet/.test(b.children.join('')))!;
 await act(async()=>{send.props.onClick();});
 for(let i=0;i<4;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 expect(onContinue).toHaveBeenCalledTimes(1);
});
// The gas check always has Orbit's sentence: how much more the agent's Base wallet needs when the Orbit wallet can't pay, and that it holds enough when nothing is short.
const gasRead=(over:Record<string,unknown>)=>vi.mocked(consoleCall).mockImplementation(async(name:string)=>{
 if(name==='get_funding_plan')throw Object.assign(new Error('short'),{data:{code:'source_gas_short',retry:false,options:['orbit_wallet']}});
 if(name==='get_add_network_gas_check')return {chain:'hyperevm',operator:'0x',revision:null,base_balance_wei:'1',needed_wei:'2',shortfall_wei:'1',shortfall_native:'0.0002 ETH',approx_usd:null,refusal_code:'source_gas_short',gas_top_up:null,options:[],...over};
 throw new Error('Unexpected '+name);
});
const shown=async()=>{
 vi.stubGlobal('localStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 await act(async()=>{view=create(<AddNetworkPlan chain="hyperevm" sourceAddress={'0x'+'2'.repeat(40)} onContinue={vi.fn()}/>);});
 for(let i=0;i<4;i++)await act(async()=>{await new Promise(r=>setTimeout(r,0));});
 return JSON.stringify(view!.toJSON());
};
it('shows how much more gas is needed when the Orbit wallet can’t pay',async()=>{
 const words="The agent's wallet on Base doesn't hold enough to move gas to HyperEVM: it needs 0.0002 ETH more there, including the small amount it always keeps for its own gas. Add it to the agent's wallet on Base.";
 gasRead({message:words});
 expect(await shown()).toContain(words);
});
it('uses Orbit’s sentence when nothing is short any more',async()=>{
 const words="The agent's wallet on Base holds enough to move the gas HyperEVM needs.";
 gasRead({shortfall_wei:'0',message:words});
 const html=await shown();
 expect(html).toContain(words);
 expect(html).not.toContain('has the gas now');
});
