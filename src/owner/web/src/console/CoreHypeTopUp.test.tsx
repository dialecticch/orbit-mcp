import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {renderToStaticMarkup} from 'react-dom/server';
import {beforeEach,expect,it,vi} from 'vitest';
import {consoleCall} from '../api';
import {CoreHypeTopUp,expectedAfter,type CoreHypeStatus} from './CoreHypeTopUp';
vi.mock('../api',()=>({consoleCall:vi.fn()}));
const call=vi.mocked(consoleCall);
beforeEach(()=>vi.clearAllMocks());
const safe='0x'+'2'.repeat(40);
const base:CoreHypeStatus={route:'core_hype_top_up',safe:'hyper-safe',safe_address:safe,chain:'hyperevm',route_available:true,status:'none',message:'No Core HYPE top-up batch is prepared for this Safe.',used_for:'Core gas for withdrawals (about 0.01 HYPE each)',core_hype:{units:'0.001',observed_at_ms:1},batch:null,safe_url:null,import_hint:'Import the batch file in your Safe app\'s Transaction Builder, review both the calls and the value, then have the owners execute it.'};
const batch={safe_tx_hash:'0x'+'a'.repeat(64),nonce:7,amount_hype:'0.05',unwrap_hype:'0.04',before_core_hype_units:'0.001',steps:'Two steps in one owner batch: unwrap 0.04 WHYPE to your Safe, then send 0.05 HYPE from your Safe to HyperCore.',calls:['0: call 0x5555… — selector 0x2e1a7d4d, 36 bytes of calldata','1: call 0x2222… — selector 0x, 0 bytes of calldata, 50000000000000000 base units of native value'],tx_builder_json:'{"version":"1.0"}',simulation:'verified on a fork of HyperEVM: all 2 calls succeed from the Safe',created_at_ms:5};
async function mount(status:CoreHypeStatus):Promise<ReactTestRenderer> {
 call.mockResolvedValueOnce(status);
 let view!:ReactTestRenderer;
 await act(async()=>{view=create(<CoreHypeTopUp safe="hyper-safe" safeAddress={safe} chainId={999}/>);});
 return view;
}
const html=(view:ReactTestRenderer)=>renderToStaticMarkup(<>{view.toJSON()&&null}</>)||JSON.stringify(view.toJSON());
// The Safe's Address row carries its own copy button; the actions are the rest.
const buttons=(view:ReactTestRenderer)=>view.root.findAllByType('button').map(b=>String(b.props.children)).filter(label=>label!=='Copy address');

it('adds the amount to the current Core HYPE without floats',()=>{
 expect(expectedAfter('0.001','0.05')).toBe('0.051');
 expect(expectedAfter('0','1')).toBe('1');
 expect(expectedAfter('0.999999999999999999','0.000000000000000001')).toBe('1');
 expect(expectedAfter(null,'0.05')).toBeNull();
 expect(expectedAfter('0.1','abc')).toBeNull();
});

it('offers exactly one review action when nothing is pending, from the read status',async()=>{
 const view=await mount(base);
 expect(call).toHaveBeenCalledWith('get_core_hype_top_up_status',{safe:'hyper-safe',expected_safe:safe,expected_chain_id:999});
 const text=html(view);
 expect(text).toContain('Top up Core HYPE');expect(text).toContain('0.001 HYPE');expect(text).toContain('Core gas for withdrawals (about 0.01 HYPE each)');
 expect(buttons(view)).toEqual(['Review wallet batch']);
 expect(text).not.toContain('awaiting owner execution');
});

it('shows one pending batch with its nonce and no second review button, and reads execution on demand',async()=>{
 const pending:CoreHypeStatus={...base,status:'awaiting_owner_execution',batch,message:'A Core HYPE top-up batch is awaiting owner execution (nonce 7). Execute or discard it in the Safe before preparing another.'};
 const view=await mount(pending);
 const text=html(view);
 expect(text).toContain('awaiting owner execution (nonce 7)');
 expect(text).toContain(batch.steps);
 expect(text).toContain('0.05 HYPE');expect(text).toContain('0.051 HYPE');expect(text).toContain('Unwrap 0.04 WHYPE to your wallet');expect(text).toContain('Send 0.05 HYPE to HyperCore');expect(text).toContain('On HyperEVM:');expect(text).not.toContain('HyperCore.. The');
 expect(text).toContain('50000000000000000 base units of native value');
 expect(buttons(view)).toEqual(['Download owner batch','Check execution']);
 call.mockResolvedValueOnce({...pending,status:'executed',message:'Core HYPE topped up: 0.001 → 0.051 HYPE.',core_hype:{units:'0.051',observed_at_ms:9}});
 await act(async()=>{view.root.findAllByType('button').find(b=>String(b.props.children)==='Check execution')!.props.onClick();});
 expect(html(view)).toContain('Core HYPE topped up: 0.001 → 0.051 HYPE.');
 expect(html(view)).not.toContain('unwrap 0.04');expect(html(view)).toContain('One owner batch: unwrap WHYPE to your wallet when needed');
 expect(buttons(view)).toEqual(['Review wallet batch']);
});

it('refuses a status for another Safe and keeps the route absent off HyperEVM',async()=>{
 const view=await mount({...base,safe_address:'0x'+'9'.repeat(40)});
 expect(html(view)).toContain('The status belongs to another wallet.');
 const off=await mount({...base,chain:'base',route_available:false,message:'Core HYPE lives on HyperCore; this Safe is on Base, which has no Core account to top up.'});
 expect(html(off)).toContain('no Core account to top up');
 expect(buttons(off)).toEqual([]);
});
