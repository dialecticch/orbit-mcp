import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
// The wallet, as the owner's browser presents it. Each test sets what it needs.
const wallet={address:'0x'+'1'.repeat(40) as string,isConnected:true,chainId:8453,sign:vi.fn(async()=>'0x'+'ab'.repeat(65)),switchChain:vi.fn(async()=>undefined),openConnectModal:vi.fn()};
vi.mock('wagmi',()=>({
 useAccount:()=>({address:wallet.address,isConnected:wallet.isConnected,chainId:wallet.chainId}),
 useSignTypedData:()=>({signTypedDataAsync:(...a:unknown[])=>wallet.sign(...(a as []))}),
 useSwitchChain:()=>({switchChainAsync:(...a:unknown[])=>wallet.switchChain(...(a as []))}),
}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=><span>connect-wallet</span>,useConnectModal:()=>({openConnectModal:()=>wallet.openConnectModal()})}));
vi.mock('../api',async importOriginal=>({...await importOriginal<typeof import('../api')>(),consoleCall:vi.fn()}));
import {consoleCall} from '../api';
import {ProposerApprove,delegateWalletTypedData} from './ProposerApprove';
let view:ReactTestRenderer|undefined;
beforeEach(()=>{wallet.address='0x'+'1'.repeat(40);wallet.isConnected=true;wallet.chainId=8453;wallet.sign=vi.fn(async()=>'0x'+'ab'.repeat(65));wallet.switchChain=vi.fn(async()=>undefined);wallet.openConnectModal=vi.fn();});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.mocked(consoleCall).mockReset();});
const SAFE='0x'+'5'.repeat(40);
const typed={types:{EIP712Domain:[{name:'name',type:'string'},{name:'version',type:'string'},{name:'chainId',type:'uint256'},{name:'safe',type:'address'}],Delegate:[{name:'delegateAddress',type:'address'},{name:'totp',type:'uint256'},{name:'action',type:'string'}]},primaryType:'Delegate',domain:{name:'Safe Queue Service',version:'1.0',chainId:8453,safe:SAFE},message:{delegateAddress:'0x'+'2'.repeat(40),totp:'490000',action:'add'}};
const err=(status:number,message:string)=>Object.assign(new Error(message),{status,body:{error:message}});
async function click(){await act(async()=>{view=create(<ProposerApprove safe="base-safe" chain="base" chainId={8453} onDone={vi.fn()}/>);});await act(async()=>view!.root.findByType('button').props.onClick());return JSON.stringify(view!.toJSON());}
it('signs what Orbit presented and submits it by presentation id',async()=>{
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>name==='present_proposer_registration'?{presentation_id:'show_1',typed_data:typed,safe:SAFE}:{outcome:'registered',owner_summary:'Orbit can now send changes to your Safe app. You still approve each one.'});
 const onDone=vi.fn();
 await act(async()=>{view=create(<ProposerApprove safe="base-safe" chain="base" chainId={8453} onDone={onDone}/>);});
 await act(async()=>view!.root.findByType('button').props.onClick());
 expect(vi.mocked(consoleCall).mock.calls.map(c=>c[0])).toEqual(['present_proposer_registration','submit_proposer_signature']);
 expect(vi.mocked(consoleCall).mock.calls[0][1]).toEqual({safe:'base-safe'});
 expect(vi.mocked(consoleCall).mock.calls[1][1]).toEqual({presentation_id:'show_1',signature:'0x'+'ab'.repeat(65)});
 expect(onDone).toHaveBeenCalledOnce();
 expect(JSON.stringify(view!.toJSON())).toContain('You still approve each one.');
});
it('with no wallet connected offers to connect one and nothing else',async()=>{
 wallet.isConnected=false;
 await act(async()=>{view=create(<ProposerApprove safe="base-safe" chain="base" chainId={8453} onDone={vi.fn()}/>);});
 const text=JSON.stringify(view!.toJSON());
 expect(text).toContain('connect-wallet');
 expect(view!.root.findAllByType('button')).toEqual([]);
});
it('asks the wallet to switch networks, and names the network when it refuses',async()=>{
 wallet.chainId=1;wallet.switchChain=vi.fn(async()=>{throw new Error('rejected');});
 const text=await click();
 expect(wallet.switchChain).toHaveBeenCalledWith({chainId:8453});
 expect(text).toContain('Switch your approval key to Base and try again.');
 expect(vi.mocked(consoleCall)).not.toHaveBeenCalled();
 expect(wallet.sign).not.toHaveBeenCalled();
});
it('a declined wallet sends nothing and says so plainly',async()=>{
 vi.mocked(consoleCall).mockResolvedValueOnce({presentation_id:'show_1',typed_data:typed,safe:SAFE});
 wallet.sign=vi.fn(async()=>{throw Object.assign(new Error('User rejected'),{code:4001});});
 const text=await click();
 expect(vi.mocked(consoleCall).mock.calls.map(c=>c[0])).toEqual(['present_proposer_registration']);
 expect(text).toContain('You declined with your approval key. Nothing was sent.');
});
it('a wallet that is not an owner is told so, and can switch accounts right there',async()=>{
 vi.mocked(consoleCall).mockResolvedValueOnce({presentation_id:'show_1',typed_data:typed,safe:SAFE}).mockRejectedValueOnce(err(400,'That signature is not from a current owner of this Safe, or it was made more than an hour ago.'));
 const text=await click();
 expect(text).toContain('This account isn’t an approval key for this wallet. Switch accounts and approve again.');
 expect(text).toContain('connect-wallet');
});
it('a wallet error that is not a refusal says so neutrally',async()=>{
 vi.mocked(consoleCall).mockResolvedValueOnce({presentation_id:'show_1',typed_data:typed,safe:SAFE});
 wallet.sign=vi.fn(async()=>{throw new Error('connector not ready');});
 const text=await click();
 expect(text).toContain('Something went wrong with your approval key; nothing changed on your wallet.');
 expect(text).not.toContain('declined');
});
it('a refusal from Safe’s service is named as one',async()=>{
 vi.mocked(consoleCall).mockResolvedValueOnce({presentation_id:'show_1',typed_data:typed,safe:SAFE}).mockRejectedValueOnce(err(400,'the tx-service refused the delegate'));
 const text=await click();
 expect(text).toContain('Safe’s service refused this approval. Nothing changed on your wallet. Try again.');
});
it('as an optional offer, a disconnected owner sees the same quiet button, which opens the wallet chooser',async()=>{
 wallet.isConnected=false;
 await act(async()=>{view=create(<ProposerApprove safe="base-safe" chain="base" chainId={8453} onDone={vi.fn()} className="wz-ghost" label="Approve once with your approval key"/>);});
 const text=JSON.stringify(view!.toJSON());
 expect(text).not.toContain('connect-wallet');
 const button=view!.root.findByType('button');
 expect(button.props.className).toBe('wz-ghost');
 await act(async()=>button.props.onClick());
 expect(wallet.openConnectModal).toHaveBeenCalledOnce();
 expect(vi.mocked(consoleCall)).not.toHaveBeenCalled();
});
it('when Safe’s service does not answer it never says nothing was sent',async()=>{
 vi.mocked(consoleCall).mockResolvedValueOnce({presentation_id:'show_1',typed_data:typed,safe:SAFE}).mockRejectedValueOnce(err(500,'tx-service unreachable'));
 const text=await click();
 expect(text).toContain('Safe’s service didn’t answer. This page checks again.');
 expect(text).not.toContain('Nothing was sent');
});
it('gives the wallet the typed data with the Safe in its domain, and the domain type spelled out',()=>{
 const w=delegateWalletTypedData(typed,8453,SAFE);
 expect(w.types.EIP712Domain).toEqual([{name:'name',type:'string'},{name:'version',type:'string'},{name:'chainId',type:'uint256'},{name:'safe',type:'address'}]);
 expect(w.domain).toEqual({name:'Safe Queue Service',version:'1.0',chainId:8453n,safe:SAFE});
 expect(w.message).toEqual({delegateAddress:'0x'+'2'.repeat(40),totp:490000n,action:'add'});
});
// The structure is the page's own; Orbit's answer can only fill in the address, the hour counter and the Safe.
it('builds the approval locally and refuses any other shape, network or Safe',()=>{
 const w=delegateWalletTypedData({...typed,types:{...typed.types,Delegate:[{name:'delegateAddress',type:'address'},{name:'totp',type:'uint256'},{name:'extra',type:'bytes'}]}},8453,SAFE);
 expect(w.types.Delegate).toEqual([{name:'delegateAddress',type:'address'},{name:'totp',type:'uint256'},{name:'action',type:'string'}]);
 expect(()=>delegateWalletTypedData(typed,1,SAFE)).toThrow();
 expect(()=>delegateWalletTypedData({...typed,primaryType:'SafeTx'},8453,SAFE)).toThrow();
 expect(()=>delegateWalletTypedData({...typed,domain:{...typed.domain,name:'Other'}},8453,SAFE)).toThrow();
 expect(()=>delegateWalletTypedData({...typed,message:{...typed.message,delegateAddress:'0x12'}},8453,SAFE)).toThrow();
 expect(()=>delegateWalletTypedData({...typed,message:{...typed.message,action:'delete'}},8453,SAFE)).toThrow();
 expect(()=>delegateWalletTypedData(typed,8453,'0x'+'6'.repeat(40))).toThrow();
 expect(()=>delegateWalletTypedData(typed,8453,'')).toThrow();
});
// The Transaction Service's approval (no Safe in the domain, its own name) is never signed.
it('refuses the old Transaction Service domain',()=>{
 const old={types:{EIP712Domain:[{name:'name',type:'string'},{name:'version',type:'string'},{name:'chainId',type:'uint256'}],Delegate:[{name:'delegateAddress',type:'address'},{name:'totp',type:'uint256'}]},primaryType:'Delegate',domain:{name:'Safe Transaction Service',version:'1.0',chainId:8453},message:{delegateAddress:'0x'+'2'.repeat(40),totp:'490000'}};
 expect(()=>delegateWalletTypedData(old as never,8453,SAFE)).toThrow();
 expect(()=>delegateWalletTypedData({...typed,domain:{...typed.domain,name:'Safe Transaction Service'}},8453,SAFE)).toThrow();
});
it('an old-domain presentation signs nothing and says it could not prepare the approval',async()=>{
 vi.mocked(consoleCall).mockResolvedValueOnce({presentation_id:'show_1',typed_data:{...typed,domain:{...typed.domain,name:'Safe Transaction Service'}},safe:SAFE});
 const text=await click();
 expect(wallet.sign).not.toHaveBeenCalled();
 expect(text).toContain('Orbit couldn’t prepare the approval. Nothing changed on your wallet. Try again.');
});
it('an approval naming another Safe than the page’s signs nothing',async()=>{
 vi.mocked(consoleCall).mockResolvedValueOnce({presentation_id:'show_1',typed_data:typed,safe:SAFE});
 await act(async()=>{view=create(<ProposerApprove safe="base-safe" safeAddress={'0x'+'6'.repeat(40)} chain="base" chainId={8453} onDone={vi.fn()}/>);});
 await act(async()=>view!.root.findByType('button').props.onClick());
 expect(wallet.sign).not.toHaveBeenCalled();
});
// Safe's service already holds the approval (copied over from the Transaction Service): nothing is signed.
it('an approval Safe already holds asks the wallet for nothing',async()=>{
 const summary='Orbit can now send changes to your Safe app. You still approve each one.';
 vi.mocked(consoleCall).mockResolvedValueOnce({outcome:'registered',already_approved:true,owner_summary:summary});
 const onDone=vi.fn(),onOutcome=vi.fn();
 await act(async()=>{view=create(<ProposerApprove safe="base-safe" chain="base" chainId={8453} onDone={onDone} onOutcome={onOutcome}/>);});
 await act(async()=>view!.root.findByType('button').props.onClick());
 expect(wallet.sign).not.toHaveBeenCalled();
 expect(vi.mocked(consoleCall).mock.calls.map(c=>c[0])).toEqual(['present_proposer_registration']);
 expect(onOutcome).toHaveBeenCalledWith('registered');
 expect(onDone).toHaveBeenCalledOnce();
 expect(JSON.stringify(view!.toJSON())).toContain('You still approve each one.');
});
it('#154: a refused approval falls back to the file in Orbit’s own words',async()=>{
 const summary='Safe’s service didn’t accept the approval, so your setup comes as a file instead. Open your Safe app with the link, import the file, review it and approve it. Nothing was queued.';
 vi.mocked(consoleCall).mockResolvedValueOnce({presentation_id:'show_1',typed_data:typed,safe:SAFE}).mockResolvedValueOnce({outcome:'registration_refused',route:'owner_export',owner_summary:summary});
 const text=await click();
 expect(text).toContain('comes as a file instead');
 expect(text).not.toContain('has not confirmed it yet');
});
// An approval presented for another network can't succeed on retry, so the page doesn't say "Try again".
it('an approval presented for another network says so, signs nothing and does not invite a retry',async()=>{
 vi.mocked(consoleCall).mockResolvedValueOnce({presentation_id:'show_1',typed_data:{...typed,domain:{...typed.domain,chainId:1}}});
 const text=await click();
 expect(wallet.sign).not.toHaveBeenCalled();
 expect(text).toContain('Orbit prepared this approval for a different network, so nothing was signed.');
 expect(text).not.toContain('Try again');
});

// The connected account is checked against the wallet's owners before the wallet is asked to sign;
// the owners come from the page or from Orbit's presentation.
it('never asks a non-owner account to sign; names the owner to switch to',async()=>{
 const owner='0x'+'7'.repeat(40);
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>name==='present_proposer_registration'?{presentation_id:'show_1',typed_data:typed,safe:SAFE,owners:[owner]}:{outcome:'registered'});
 await act(async()=>{view=create(<ProposerApprove safe="base-safe" chain="base" chainId={8453} onDone={vi.fn()}/>);});
 await act(async()=>view!.root.findByType('button').props.onClick());
 expect(wallet.sign).not.toHaveBeenCalled();
 const text=JSON.stringify(view!.toJSON());
 expect(text).toContain('This account isn’t an owner of this wallet. Switch to');
 expect(text).toContain(owner);
});
it('checks against owners the page already knows, before asking Orbit',async()=>{
 await act(async()=>{view=create(<ProposerApprove safe="base-safe" chain="base" chainId={8453} owners={['0x'+'7'.repeat(40)]} onDone={vi.fn()}/>);});
 await act(async()=>view!.root.findByType('button').props.onClick());
 expect(consoleCall).not.toHaveBeenCalled();
 expect(wallet.sign).not.toHaveBeenCalled();
});
it('an owner account signs as before',async()=>{
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>name==='present_proposer_registration'?{presentation_id:'show_1',typed_data:typed,safe:SAFE,owners:['0x'+'1'.repeat(40)]}:{outcome:'registered'});
 await act(async()=>{view=create(<ProposerApprove safe="base-safe" chain="base" chainId={8453} onDone={vi.fn()}/>);});
 await act(async()=>view!.root.findByType('button').props.onClick());
 expect(wallet.sign).toHaveBeenCalledOnce();
});
// When Safe's service answers 429 to the approval, the Safe API key field is offered right there (the step's own status
// said waiting, so no other screen offered it); any other failure does not offer it.
it('a rate-limited or quota-limited approval offers the Safe API key field; another failure does not',async()=>{
 const fallback='Safe\'s service can\'t be reached right now, so your setup comes as a file instead.';
 for(const [code,offered] of [['rate_limited',true],['monthly_quota',true],[undefined,false]] as const){
  vi.mocked(consoleCall).mockReset();
  vi.mocked(consoleCall).mockImplementation(async(name:string)=>name==='present_proposer_registration'?{presentation_id:'show_1',typed_data:typed,safe:SAFE}:{outcome:'registration_unreachable',owner_summary:fallback,...(code?{code}:{})});
  const text=await click();
  expect(text).toContain('can\'t be reached right now');
  expect(text.includes('Add a Safe API key'),String(code)).toBe(offered);
  expect(text.includes('Add one, then approve again.'),String(code)).toBe(offered);
  await act(async()=>view?.unmount());view=undefined;
 }
});
