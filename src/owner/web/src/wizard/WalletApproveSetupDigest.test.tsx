import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,describe,expect,it,vi} from 'vitest';
import {consoleCall} from '../api';
import {WalletApproveSetup,groupedCode,APPROVAL_CHANGED} from './WalletApproveSetup';

vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));
const wallet=vi.hoisted(()=>({sign:null as null|((a:unknown)=>Promise<string>)}));
vi.mock('wagmi',()=>({useAccount:()=>({isConnected:true,chainId:8453}),useSignMessage:()=>({signMessageAsync:(a:unknown)=>wallet.sign!(a)}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({useConnectModal:()=>({openConnectModal:vi.fn()})}));

const digest='0x'+'ab'.repeat(32);
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.clearAllMocks();wallet.sign=null;});

describe('the code to compare with the wallet (re-review minor)',()=>{
 it('shows the exact digest while the wallet asks, with no extra step',async()=>{
  vi.mocked(consoleCall).mockImplementation(async(action:string)=>action==='present_batch_for_signing'?{presentation_id:'p1',digest}:{stage:'executed',status_ok:true});
  let release:(s:string)=>void=()=>{};
  wallet.sign=()=>new Promise<string>(r=>{release=r;});
  await act(async()=>{view=create(<WalletApproveSetup safe="base-main" chainId={8453} onDone={()=>{}} expectedSafeTxHash={digest}/>);});
  expect(view!.root.findAll(n=>n.props['data-digest']!==undefined)).toHaveLength(0);
  await act(async()=>{view!.root.findAllByType('button')[0].props.onClick();});
  const shown=view!.root.findAll(n=>n.props['data-digest']===digest);
  expect(shown.length).toBeGreaterThan(0);
  // The whole code, grouped for comparing; never shortened.
  const code=view!.root.findAll(n=>n.props['data-full-code']!==undefined)[0].children.join('');
  expect(code.replace(/ /g,'')).toBe(digest.slice(2));
  expect(groupedCode(digest).split(' ')).toHaveLength(16);
  await act(async()=>{release('0x'+'11'.repeat(65));});
  expect(vi.mocked(consoleCall)).toHaveBeenCalledWith('submit_batch_signature',{presentation_id:'p1',signature:'0x'+'11'.repeat(65)});
 });
});

// Only the presentation of the transaction on screen is ever signed; its digest is the SafeTx hash.
describe('the presentation must be the reviewed transaction',()=>{
 const text=()=>JSON.stringify(view!.toJSON());
 it('signs when the digest is the reviewed SafeTx hash (any case)',async()=>{
  vi.mocked(consoleCall).mockImplementation(async(action:string)=>action==='present_batch_for_signing'?{presentation_id:'p1',digest:digest.toUpperCase().replace('0X','0x')}:{stage:'executed',status_ok:true});
  const sign=vi.fn(async()=>'0x'+'11'.repeat(65));wallet.sign=sign;
  await act(async()=>{view=create(<WalletApproveSetup safe="base-main" chainId={8453} onDone={()=>{}} expectedSafeTxHash={digest}/>);});
  await act(async()=>{await view!.root.findAllByType('button')[0].props.onClick();});
  expect(sign).toHaveBeenCalledOnce();
 });
 it('never signs a different digest, and says the approval changed',async()=>{
  vi.mocked(consoleCall).mockImplementation(async(action:string)=>action==='present_batch_for_signing'?{presentation_id:'p1',digest:'0x'+'cd'.repeat(32)}:{stage:'executed',status_ok:true});
  const sign=vi.fn(async()=>'0x'+'11'.repeat(65));wallet.sign=sign;
  await act(async()=>{view=create(<WalletApproveSetup safe="base-main" chainId={8453} onDone={()=>{}} expectedSafeTxHash={digest}/>);});
  await act(async()=>{await view!.root.findAllByType('button')[0].props.onClick();});
  expect(sign).not.toHaveBeenCalled();
  expect(vi.mocked(consoleCall)).not.toHaveBeenCalledWith('submit_batch_signature',expect.anything());
  expect(text()).toContain(APPROVAL_CHANGED);
  expect(view!.root.findAll(n=>n.props['data-digest']!==undefined)).toHaveLength(0);
 });
 it('drops an earlier presentation when the reviewed transaction changes',async()=>{
  // First wallet signs; the Safe needs another, so the presentation is kept for "Sign with the next wallet".
  vi.mocked(consoleCall).mockImplementation(async(action:string)=>action==='present_batch_for_signing'?{presentation_id:'p1',digest}:{stage:'collected',have:1,need:2});
  wallet.sign=vi.fn(async()=>'0x'+'11'.repeat(65));
  await act(async()=>{view=create(<WalletApproveSetup safe="base-main" chainId={8453} onDone={()=>{}} expectedSafeTxHash={digest}/>);});
  await act(async()=>{await view!.root.findAllByType('button')[0].props.onClick();});
  expect(view!.root.findAll(n=>n.props['data-digest']===digest).length).toBeGreaterThan(0);
  expect(view!.root.findAllByType('button')[0].children.join('')).toBe('Sign with the next wallet');
  await act(async()=>{view!.update(<WalletApproveSetup safe="base-main" chainId={8453} onDone={()=>{}} expectedSafeTxHash={'0x'+'ef'.repeat(32)}/>);});
  expect(view!.root.findAll(n=>n.props['data-digest']!==undefined)).toHaveLength(0);
  expect(view!.root.findAllByType('button')[0].children.join('')).toBe('Approve with your wallet');
 });
});

// As soon as the wallet signs, the page says so, instead of staying silent while Orbit sends the approval.
describe('feedback right after signing',()=>{
 it('says Approved. Finishing your setup… while Orbit sends it',async()=>{
  vi.mocked(consoleCall).mockImplementation(async(action:string)=>action==='present_batch_for_signing'?{presentation_id:'p1',digest}:new Promise(()=>{}));
  wallet.sign=async()=>'0x'+'11'.repeat(65);
  await act(async()=>{view=create(<WalletApproveSetup safe="base-main" chainId={8453} onDone={()=>{}} expectedSafeTxHash={digest}/>);});
  await act(async()=>{view!.root.findAllByType('button')[0].props.onClick();});
  const text=JSON.stringify(view!.toJSON());
  expect(text).toContain('Approved. Finishing your setup…');
  expect(text).not.toContain('Waiting for your wallet');
 });
});
