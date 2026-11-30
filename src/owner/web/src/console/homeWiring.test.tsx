// HomePage's own wiring: the cards come from the real hooks and the real
// console calls, not stubs handed to HomeView.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,describe,expect,it,vi} from 'vitest';
import {consoleCall,getOnchain} from '../api';
import {HomePage} from './HomePage';
import type {SafeScope} from './ownerNavigation';

vi.mock('../api',async original=>({...await original<typeof import('../api')>(),getOnchain:vi.fn(),consoleCall:vi.fn()}));
vi.mock('./homeReads',async original=>({...await original<typeof import('./homeReads')>(),useDayHistories:()=>({value:null,failed:false,retry:()=>{}})}));
vi.mock('../wizard/FundingPlanCard',async original=>({...await original<typeof import('../wizard/FundingPlanCard')>(),useFundingPlanRunner:()=>{}}));

type Node={children:(Node|string)[];type:unknown;props:Record<string,unknown>};
const text=(node:Node):string=>node.children.map(c=>typeof c==='string'?c:text(c as Node)).join('');
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.resetAllMocks();});
const json=()=>JSON.stringify(view!.toJSON());
const button=(label:string)=>view!.root.findAllByType('button').find(b=>text(b as unknown as Node)===label);

const BASE:SafeScope={safe:'base-safe',chain:'base',chainId:8453,address:'0x1'} as SafeScope;
const HYPER:SafeScope={safe:'hyper-safe',chain:'hyperevm',chainId:999,address:'0x2'} as SafeScope;
const reads={summary:{value:null,failed:false,retry:vi.fn()},statuses:{value:[null,null],failed:false,retry:vi.fn()}};
const HEALTH={blocking:[{what:'network_check',chain:'hyperevm',status:'blocking',consequence:'Actions on this network are paused: your network connection shows a different balance for your Safe.'}]};

function mount(onNeed=vi.fn(),scope?:SafeScope) {
 return act(async()=>{view=create(<HomePage scopes={[BASE,HYPER]} scope={scope} onNeed={onNeed} onOpen={vi.fn()} noSafes={false} reads={reads}/>);});
}

describe('Overview wiring',()=>{
 it('with Base chosen, a paused line from the HyperEVM Safe still shows (the lift covers every network)',async()=>{
  vi.mocked(consoleCall).mockResolvedValue({blocking:[]});
  vi.mocked(getOnchain).mockResolvedValue({networks:[{safe:'hyper-safe',network:'hyperevm',state:'paused',sentence:'HyperEVM: paused on-chain. Only you can lift it.'}]});
  await mount(vi.fn(),BASE);
  expect(json()).toContain('HyperEVM: paused on-chain.');
 });
 it('a paused network shows; Check again sends recheck_network_pause with its chain; Open connections opens connections',async()=>{
  vi.mocked(getOnchain).mockResolvedValue({networks:[]});
  vi.mocked(consoleCall).mockImplementation(async(tool:string)=>tool==='health_check'?HEALTH as never:{rechecked:[{chain:'hyperevm',lifted:false}],still_paused:true} as never);
  const onNeed=vi.fn();
  await mount(onNeed);
  expect(json()).toContain('HyperEVM is paused');
  expect(consoleCall).toHaveBeenCalledWith('health_check',{});
  await act(async()=>button('Check again')!.props.onClick());
  expect(consoleCall).toHaveBeenLastCalledWith('recheck_network_pause',{chain:'hyperevm'});
  await act(async()=>button('Open connections')!.props.onClick());
  expect(onNeed).toHaveBeenCalledWith({kind:'open',to:'connections'});
 });
});
