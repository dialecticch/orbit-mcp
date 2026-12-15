// The add-network end ("Ethereum is added.") sits inside the Protect step's frame. Once it shows, the side rail ticks every
// step, Protect included; while protection is still running, Protect stays the current step.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import type {WizardState} from './types';
vi.mock('../console/ChainIcon',async o=>({...await o<typeof import('../console/ChainIcon')>()}));

let view:ReactTestRenderer;
afterEach(async()=>{await act(async()=>view?.unmount());});

const rail:WizardState={stages:[],current_stage_id:'complete',complete:false,operator:null,safe:'0x'+'1'.repeat(40),tier:null,first_swap:null,payment_modes:['operator_pays']};
const source={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const scope={safe:'eth-safe',chain:'mainnet',chainId:1,address:'0x'+'1'.repeat(40)};
const phases=()=>Object.fromEntries(view.root.findAll(n=>n.type==='li'&&typeof n.props['data-phase']==='string').map(li=>[li.children.join(''),li.props['data-phase']]));

it('ticks Protect on the network-added screen',async()=>{
 const {SetupSitting}=await import('./Wizard');
 const {SetupCompletion}=await import('./SetupFunding');
 await act(async()=>{view=create(<SetupSitting rail={rail} phase="Protect"><SetupCompletion scope={scope} source={source} prompt={null} navigate={()=>{}} onAddChain={()=>{}}/></SetupSitting>);});
 expect(JSON.stringify(view.toJSON())).toContain('Ethereum is added.');
 expect(phases()).toEqual({Start:'done',Fund:'done',Create:'done',Approve:'done',Protect:'done'});
});

it('keeps Protect current before the end screen shows',async()=>{
 const {SetupSitting}=await import('./Wizard');
 await act(async()=>{view=create(<SetupSitting rail={rail} phase="Protect"><p>Turning on protection.</p></SetupSitting>);});
 expect(phases()).toEqual({Start:'done',Fund:'done',Create:'done',Approve:'done',Protect:'now'});
});
