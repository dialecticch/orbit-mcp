import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,describe,expect,it,vi} from 'vitest';
import {getOnchain,setOnchain,type OnchainLine} from '../api';
import {OnchainStep} from './OwnerShell';
import {NETWORK_FAILED,OnchainSection,PAGE_EXPIRED,onchainFailure,useOnchainPause} from './OnchainPause';

vi.mock('../api',async original=>({...await original<typeof import('../api')>(),getOnchain:vi.fn(),setOnchain:vi.fn()}));
type Node={children:(Node|string)[];type:unknown;props:Record<string,unknown>};
const text=(node:Node):string=>node.children.map(c=>typeof c==='string'?c:text(c as Node)).join('');
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.resetAllMocks();});

const PAUSED:OnchainLine[]=[
 {safe:'base-safe',network:'base',state:'paused',sentence:'Base: paused on-chain. Only you can lift it.'},
 {safe:'eth-safe',network:'mainnet',state:'running',sentence:'Ethereum: running.'},
];
function Overview({agent,onLifted,pageFailed}:{agent:string|null;onLifted:()=>void;pageFailed?:boolean}) {
 return <OnchainSection {...useOnchainPause(agent,onLifted)} pageFailed={pageFailed}/>;
}
const button=(label:string)=>view!.root.findAllByType('button').find(b=>text(b as unknown as Node)===label);
const json=()=>JSON.stringify(view!.toJSON());

describe('On-chain pause: what the Pause dialog pauses, Overview can lift',()=>{
 it('pause on-chain → the card appears on Overview → the lift is offered and prepared',async()=>{
  vi.mocked(setOnchain).mockResolvedValueOnce({networks:[{safe:'base-safe',network:'base',state:'sent',sentence:'Base: the pause was sent by your protection key. No signature needed.'}]});
  await act(async()=>{view=create(<OnchainStep onDone={vi.fn()}/>);});
  await act(async()=>button('Also pause on-chain')!.props.onClick());
  expect(setOnchain).toHaveBeenLastCalledWith('pause');
  await act(async()=>view!.unmount());

  vi.mocked(getOnchain).mockResolvedValue({networks:PAUSED});
  const onLifted=vi.fn();
  await act(async()=>{view=create(<Overview agent="paused" onLifted={onLifted}/>);});
  expect(json()).toContain('On-chain pause');
  expect(json()).toContain('Base: paused on-chain. Only you can lift it.');
  expect(json()).not.toContain('Ethereum: running.');
  expect(button('Prepare the lift')).toBeDefined();

  vi.mocked(setOnchain).mockResolvedValueOnce({networks:[{safe:'base-safe',network:'base',state:'waiting_for_you',sentence:'Base: approve the lift in your Safe app. It’s waiting under Needs you.'}]});
  await act(async()=>button('Prepare the lift')!.props.onClick());
  expect(setOnchain).toHaveBeenLastCalledWith('resume');
  expect(onLifted).toHaveBeenCalledTimes(1);
  expect(json()).toContain('Base: approve the lift in your Safe app.');
  expect(button('Prepare the lift')).toBeUndefined();
 });
 it('a lift that fails says nothing was sent, and the lift stays offered',async()=>{
  vi.mocked(getOnchain).mockResolvedValue({networks:PAUSED});
  vi.mocked(setOnchain).mockRejectedValueOnce(new Error('HTTP 503'));
  const onLifted=vi.fn();
  await act(async()=>{view=create(<Overview agent="paused" onLifted={onLifted}/>);});
  await act(async()=>button('Prepare the lift')!.props.onClick());
  expect(json()).toContain('Nothing was sent.');
  expect(onLifted).not.toHaveBeenCalled();
  expect(button('Prepare the lift')).toBeDefined();
 });
 it('nothing shows while every network runs; a failed read says so with Try again (review N2)',async()=>{
  vi.mocked(getOnchain).mockResolvedValue({networks:[PAUSED[1]]});
  await act(async()=>{view=create(<Overview agent="running" onLifted={vi.fn()}/>);});
  expect(view!.toJSON()).toBeNull();
  await act(async()=>view!.unmount());
  vi.mocked(getOnchain).mockRejectedValueOnce(new Error('offline')).mockResolvedValue({networks:PAUSED});
  await act(async()=>{view=create(<Overview agent="running" onLifted={vi.fn()}/>);});
  expect(json()).toContain('We couldn’t check for on-chain pauses just now.');
  await act(async()=>button('Try again')!.props.onClick());
  expect(json()).toContain('Base: paused on-chain. Only you can lift it.');
 });
 it('an expired page says so (no Try again); when every Overview read failed, no second red card (review m2)',async()=>{
  vi.mocked(getOnchain).mockRejectedValue(Object.assign(new Error('unauthorized'),{status:401}));
  await act(async()=>{view=create(<Overview agent="running" onLifted={vi.fn()}/>);});
  expect(json()).toContain('This page has expired.');
  expect(json()).not.toContain('We couldn’t check');
  expect(button('Try again')).toBeUndefined();
  await act(async()=>view!.unmount());
  vi.mocked(getOnchain).mockRejectedValue(new Error('offline'));
  await act(async()=>{view=create(<Overview agent="running" onLifted={vi.fn()} pageFailed/>);});
  expect(view!.toJSON()).toBeNull();
 });
 it('every paused network shows whatever Safe is chosen, and the card says the lift covers all of them (review N1)',async()=>{
  const two:OnchainLine[]=[PAUSED[0],{safe:'eth-safe',network:'mainnet',state:'paused',sentence:'Ethereum: paused on-chain. Only you can lift it.'}];
  vi.mocked(getOnchain).mockResolvedValue({networks:two});
  await act(async()=>{view=create(<Overview agent="paused" onLifted={vi.fn()}/>);});
  expect(json()).toContain('Base: paused on-chain.');expect(json()).toContain('Ethereum: paused on-chain.');
  expect(json()).toContain('Orbit prepares the lift for all 2 paused networks; you approve each in its Safe app.');
 });
 it('a refusal shows Orbit’s own sentence; an expired page says so; anything else is the plain fallback (review M10)',()=>{
  const http=(status:number,message:string)=>Object.assign(new Error(message),{status});
  expect(onchainFailure(http(400,'Nothing changed. The request was not understood.'))).toBe('Nothing changed. The request was not understood.');
  expect(onchainFailure(http(401,'unauthorized'))).toBe(PAGE_EXPIRED);
  expect(onchainFailure(http(403,'unauthorized'))).toBe(PAGE_EXPIRED);
  expect(onchainFailure(http(502,'HTTP 502'))).toBe(NETWORK_FAILED);
  expect(onchainFailure(new TypeError('Failed to fetch'))).toBe(NETWORK_FAILED);
  expect(onchainFailure(null)).toBe(NETWORK_FAILED);
  // Only a string that reads as a sentence is shown: codes, numbers and fragments fall back.
  expect(onchainFailure(http(400,'bad_request'))).toBe(NETWORK_FAILED);
  expect(onchainFailure(http(400,'42'))).toBe(NETWORK_FAILED);
  expect(onchainFailure(Object.assign(new Error('42'),{status:400,body:{error:42}}))).toBe(NETWORK_FAILED);
 });
 it('the Pause dialog and the lift both show that sentence',async()=>{
  const refusal=Object.assign(new Error('Nothing changed. The request was not understood.'),{status:400});
  vi.mocked(setOnchain).mockRejectedValueOnce(refusal);
  await act(async()=>{view=create(<OnchainStep onDone={vi.fn()}/>);});
  await act(async()=>button('Also pause on-chain')!.props.onClick());
  expect(json()).toContain('Nothing changed. The request was not understood.');
  await act(async()=>view!.unmount());
  vi.mocked(getOnchain).mockResolvedValue({networks:PAUSED});
  vi.mocked(setOnchain).mockRejectedValueOnce(Object.assign(new Error('unauthorized'),{status:401}));
  await act(async()=>{view=create(<Overview agent="paused" onLifted={vi.fn()}/>);});
  await act(async()=>button('Prepare the lift')!.props.onClick());
  expect(json()).toContain('This page has expired.');
 });
});
