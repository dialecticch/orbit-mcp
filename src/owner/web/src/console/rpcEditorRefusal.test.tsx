// A refused connection save says why in Orbit's own sentence when Orbit sends one, and keeps the page's line otherwise.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {beforeEach,expect,it,vi} from 'vitest';
import {saveRpcSettings} from '../api';
import {RpcEditor} from './SettingsPanel';

vi.mock('../api',async importOriginal=>({...await importOriginal<typeof import('../api')>(),saveRpcSettings:vi.fn()}));
const save=saveRpcSettings as unknown as ReturnType<typeof vi.fn>;
beforeEach(()=>{vi.clearAllMocks();});

const row={chain:'base',chain_id:8453,editable:true,saved_endpoints:['https://a.example/…'],active_endpoints:['https://a.example/…'],activation_pending:false,reachable:true} as never;
const LINE='Couldn’t save these endpoints.';
const refused=(status:number,body:Record<string,unknown>)=>Object.assign(new Error(String(body.error??`HTTP ${status}`)),{status,body});
const flat=(r:ReactTestRenderer)=>JSON.stringify(r.toJSON());
const click=async(r:ReactTestRenderer,label:string)=>{const node=r.root.findAll(n=>n.type==='button'&&n.children.join('')===label)[0];expect(node,label).toBeTruthy();await act(async()=>{node.props.onClick();});};
async function saveOnce(failure:unknown) {
 save.mockRejectedValueOnce(failure);
 let r!:ReactTestRenderer;
 await act(async()=>{r=create(<RpcEditor row={row} revision="r" onSaved={()=>{}}/>);});
 await click(r,'Edit');
 await click(r,'Save');
 return r;
}

it('a refusal with Orbit’s sentence shows that sentence alone',async()=>{
 const sentence='Connection 2 answers for another network. Nothing was saved.';
 const r=await saveOnce(refused(422,{error:'endpoint 2 chain id mismatch',sentence}));
 expect(flat(r)).toContain(sentence);
 expect(flat(r)).not.toContain(LINE);expect(flat(r)).not.toContain('chain id mismatch');expect(flat(r)).not.toContain('Error:');
});

it('a refusal without a sentence keeps the page’s line and never shows the raw reason',async()=>{
 const r=await saveOnce(refused(422,{error:'RPC configuration is not a bounded regular file'}));
 expect(flat(r)).toContain(LINE);expect(flat(r)).not.toContain('bounded regular file');
});

it('a network failure keeps the page’s line',async()=>{
 const r=await saveOnce(new TypeError('Failed to fetch'));
 expect(flat(r)).toContain(LINE);expect(flat(r)).not.toContain('Failed to fetch');
});

it('a cancelled wallet confirmation is left as it was: its answer carries no sentence',async()=>{
 const r=await saveOnce(refused(403,{code:'owner_signature_required',error:'Confirm this with your wallet to continue. Nothing was changed.'}));
 expect(flat(r)).toContain(LINE);expect(flat(r)).not.toContain('Confirm this with your wallet');
});

it('a sentence is taken only from a refused save, and only when it is text',async()=>{
 expect(flat(await saveOnce(refused(500,{error:'x',sentence:'Something else entirely.'})))).toContain(LINE);
 expect(flat(await saveOnce(refused(422,{error:'x',sentence:{text:'no'}})))).toContain(LINE);
 expect(flat(await saveOnce(refused(422,{error:'x',sentence:'   '})))).toContain(LINE);
});

it('Try again sends the same values once more, and a later refusal replaces the sentence',async()=>{
 const r=await saveOnce(refused(422,{error:'a',sentence:'Connection 1 didn’t answer. Nothing was saved.'}));
 save.mockRejectedValueOnce(refused(422,{error:'b'}));
 await click(r,'Try again');
 expect(save).toHaveBeenCalledTimes(2);expect(save.mock.calls[1]).toEqual(save.mock.calls[0]);
 expect(flat(r)).toContain(LINE);expect(flat(r)).not.toContain('didn’t answer');
});
