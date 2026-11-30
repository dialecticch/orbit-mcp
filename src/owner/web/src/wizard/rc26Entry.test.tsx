import {getAddress} from 'viem';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {renderToStaticMarkup} from 'react-dom/server';
import {afterEach,it,expect,vi} from 'vitest';
import {consoleCall,type NetworkCapability} from '../api';
import {GatherForm} from './GatherForm';
import {PackageSelection} from './PackageSelection';
import {InitialNetworkChoice} from './InitialNetworkChoice';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.clearAllMocks();});
const primary=()=>view!.root.findAllByType('button').find(b=>b.props.className==='wz-primary')!;
// First setup opens on Connect wallet; these owner-entry checks go through "Paste an address instead".
const pasteInstead=async()=>{await act(async()=>view!.root.findAllByType('button').find(b=>b.children.includes('Paste an address instead'))!.props.onClick());};
it('keeps zero owner at entry and allows valid replacement without submitting',async()=>{
 const submit=vi.fn();
 await act(async()=>{view=create(<GatherForm chain="base" paymentModes={['operator_pays']} presets={{unavailable:'free setup'}} onSubmit={submit}/>);});
 await pasteInstead();
 expect(view!.root.findByType('section').props['data-question']).toBe('owners');
 const owner=()=>view!.root.findAllByType('input').find(i=>i.props.placeholder==='0x…')!;
 await act(async()=>owner().props.onChange({target:{value:'0x'+'0'.repeat(40)}}));
 await act(async()=>primary().props.onClick());
 expect(view!.root.findByType('section').props['data-question']).toBe('owners');
 expect(JSON.stringify(view!.toJSON())).toContain('zero and reserved');expect(submit).not.toHaveBeenCalled();
 await act(async()=>owner().props.onChange({target:{value:'0x'+'2'.repeat(40)}}));
 await act(async()=>primary().props.onClick());
 // No connection or confirm screen; the owner is recorded with Orbit's public connection.
 expect(submit).toHaveBeenCalledWith(expect.objectContaining({signers:['0x'+'2'.repeat(40)],rpcProfile:'public',rpcUrl:''}));
});
it('distinguishes catalog failure from unsupported and preserves selection on retry',async()=>{
 const changed=vi.fn(),available=vi.fn();
 vi.mocked(consoleCall).mockRejectedValueOnce(new Error('Credential setup required')).mockResolvedValueOnce({packages:[{package_id:'dialectic/starter-kit',chains:[8453],access_min_tier:'free'},{package_id:'dialectic/gas-top-up',chains:[8453],access_min_tier:'free'}],unpinned_curators:[]});
 await act(async()=>{view=create(<PackageSelection chain="base" required={['dialectic/starter-kit']} selected={['dialectic/gas-top-up']} onSelected={changed} onAvailability={available}/>);});
 expect(JSON.stringify(view!.toJSON())).not.toContain('Unavailable on this chain');
 // The failure is said once for the list, with one way forward.
 expect(JSON.stringify(view!.toJSON())).toContain('Package details could not be loaded.');expect(available).toHaveBeenLastCalledWith(false);
 await act(async()=>view!.root.findAllByType('button').find(b=>b.children.includes('Try again'))!.props.onClick());
 expect(available).toHaveBeenLastCalledWith(true);expect(view!.root.findAllByType('input').filter(i=>i.props.checked)).toHaveLength(1);expect(view!.root.findAllByProps({'data-included':true})).toHaveLength(1);expect(changed).not.toHaveBeenCalled();
});
it('shows three approved network choices and refuses a hidden selection',()=>{
 const networks=['mainnet','base','hyperevm','optimism','robinhood'].map(chain=>({chain,native_symbol:chain==='hyperevm'?'HYPE':'ETH',quick_setup:true})) as NetworkCapability[];
 const html=renderToStaticMarkup(<InitialNetworkChoice networks={networks} selected="robinhood" busy={false} onSelect={()=>{}} onContinue={()=>{}}/>);
 expect(html.match(/type="radio"/g)).toHaveLength(3);expect(html).not.toContain('Robinhood');expect(html).not.toContain('Optimism');
 expect(html.match(/chain-icon/g)).toHaveLength(3);expect(html).toContain('disabled=""');expect(html).not.toContain('Create a wallet or connect');
});
it('a duplicate owner never leaves the owners screen, inherited or not',async()=>{
 const submit=vi.fn();const address='0x'+'2'.repeat(40);
 await act(async()=>{view=create(<GatherForm chain="base" paymentModes={['operator_pays']} presets={{unavailable:'free setup'}} onSubmit={submit} inherited={{owners:[address],threshold:1,provenance:'inherited'}}/>);});
 expect(view!.root.findByType('section').props['data-question']).toBe('owners');
 expect(JSON.stringify(view!.toJSON())).toContain('inherited');
 await act(async()=>view!.root.findAllByType('button').find(b=>b.children.includes('Add a second wallet'))!.props.onClick());
 const inputs=()=>view!.root.findAllByType('input').filter(i=>i.props.placeholder==='0x…');
 expect(inputs()).toHaveLength(2);
 await act(async()=>inputs()[1].props.onChange({target:{value:address}}));
 await act(async()=>primary().props.onClick());
 expect(view!.root.findByType('section').props['data-question']).toBe('owners');
 expect(JSON.stringify(view!.toJSON())).toContain('Each wallet address must be different');expect(submit).not.toHaveBeenCalled();
 // An inherited threshold is kept, never re-defaulted by an added row.
 expect(view!.root.findByType('select').props.value).toBe(1);
 await act(async()=>view!.root.findAllByType('button').find(b=>b.children.includes('Remove'))!.props.onClick());
 // With one owner the approvals count isn't asked (it can only be 1).
 expect(inputs()).toHaveLength(1);expect(view!.root.findAllByType('select')).toHaveLength(0);
});
it('a fresh owners screen defaults approvals to every owner and follows the count',async()=>{
 await act(async()=>{view=create(<GatherForm chain="base" paymentModes={['operator_pays']} presets={{unavailable:'free setup'}} onSubmit={vi.fn()}/>);});
 await pasteInstead();
 const inputs=()=>view!.root.findAllByType('input').filter(i=>i.props.placeholder==='0x…');
 await act(async()=>inputs()[0].props.onChange({target:{value:'0x'+'2'.repeat(40)}}));
 await act(async()=>view!.root.findAllByType('button').find(b=>b.children.includes('Add a second wallet'))!.props.onClick());
 await act(async()=>inputs()[1].props.onChange({target:{value:'0x'+'3'.repeat(40)}}));
 expect(view!.root.findByType('select').props.value).toBe(2);
 expect(JSON.stringify(view!.toJSON())).toContain('Approvals needed');expect(JSON.stringify(view!.toJSON())).toContain('2 of 2');
 await act(async()=>view!.root.findByType('select').props.onChange({target:{value:'1'}}));
 expect(view!.root.findByType('select').props.value).toBe(1);
 await act(async()=>view!.root.findAllByType('button').filter(b=>b.children.includes('Remove'))[1].props.onClick());
 // With one owner the approvals count isn't asked (it can only be 1).
 expect(inputs()).toHaveLength(1);expect(view!.root.findAllByType('select')).toHaveLength(0);
});

it('rejects nonchecksummed owner at entry and records the exact corrected bytes',async()=>{
 const submit=vi.fn();const lower='0x'+'a'.repeat(40),checksum=getAddress(lower);
 await act(async()=>{view=create(<GatherForm chain="base" paymentModes={['operator_pays']} presets={{unavailable:'free setup'}} onSubmit={submit}/>);});
 await pasteInstead();
 const owner=()=>view!.root.findAllByType('input').find(i=>i.props.placeholder==='0x…')!;
 for(const value of [lower,checksum.replace('A','a')]){
  await act(async()=>owner().props.onChange({target:{value}}));
  await act(async()=>primary().props.onClick());
  expect(view!.root.findByType('section').props['data-question']).toBe('owners');
  expect(owner().props.value).toBe(value);expect(owner().props['aria-invalid']).toBe(true);
  expect(JSON.stringify(view!.toJSON())).toContain('checksum');
  expect(submit).not.toHaveBeenCalled();
 }
 await act(async()=>owner().props.onChange({target:{value:checksum}}));
 await act(async()=>primary().props.onClick());
 expect(submit).toHaveBeenCalledOnce();expect(submit.mock.calls[0][0].signers).toEqual([checksum]);expect(submit.mock.calls[0][0].threshold).toBe(1);
});

// No stray phase line under the wizard buttons.
it('the owners screen shows no stray "Choose" line under its buttons',async()=>{
 let view:ReactTestRenderer;
 await act(async()=>{view=create(<GatherForm chain="base" paymentModes={['operator_pays']} presets={{unavailable:'free setup'}} onSubmit={vi.fn()}/>);});
 expect(JSON.stringify(view!.toJSON())).not.toContain('"Choose"');
});
