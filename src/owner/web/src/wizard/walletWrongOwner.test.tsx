import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,describe,expect,it,vi} from 'vitest';
import {consoleCall} from '../api';
import {WalletApproveSetup,notOwnerWords} from './WalletApproveSetup';

// The wrong wallet signed the setup approval. The page says plainly which account to switch to, and never offers "Sign with the
// next wallet" to a single-key owner.
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));
const wallet=vi.hoisted(()=>({address:'0x'+'1'.repeat(40),sign:null as null|(()=>Promise<string>)}));
vi.mock('wagmi',()=>({useAccount:()=>({isConnected:true,chainId:8453,address:wallet.address}),useSignMessage:()=>({signMessageAsync:()=>wallet.sign!()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({useConnectModal:()=>({openConnectModal:vi.fn()})}));
const digest='0x'+'ab'.repeat(32),OWNER='0x'+'7'.repeat(36)+'abcd';
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.clearAllMocks();wallet.address='0x'+'1'.repeat(40);});
const text=()=>JSON.stringify(view!.toJSON());
const button=()=>view!.root.findAllByType('button')[0];

describe('the wrong wallet approves the setup',()=>{
 it('a known non-owner account is never asked to sign, and the owner to switch to is named (in full)',async()=>{
  wallet.sign=vi.fn(async()=>'0x'+'11'.repeat(65));
  await act(async()=>{view=create(<WalletApproveSetup safe="base-main" chainId={8453} onDone={()=>{}} expectedSafeTxHash={digest} owners={[OWNER]}/>);});
  await act(async()=>{await button().props.onClick();});
  expect(wallet.sign).not.toHaveBeenCalled();
  expect(vi.mocked(consoleCall)).not.toHaveBeenCalled();
  expect(text()).toContain('This account isn’t an owner of this wallet');
  expect(text()).toContain(OWNER);
  expect(button().children.join('')).toBe('Try again');
 });
 it('Orbit’s refusal of a non-owner signature is said plainly, with Try again (not the next wallet)',async()=>{
  vi.mocked(consoleCall).mockImplementation(async(action:string)=>{
   if(action==='present_batch_for_signing')return {presentation_id:'p1',digest};
   throw Object.assign(new Error('the signature recovers 0x1111111111111111111111111111111111111111, which is NOT an owner of this Safe — sign with an owner wallet\'s key'),{status:400});
  });
  wallet.sign=async()=>'0x'+'11'.repeat(65);
  // Owners unknown to the page: the server's check decides.
  await act(async()=>{view=create(<WalletApproveSetup safe="base-main" chainId={8453} onDone={()=>{}} expectedSafeTxHash={digest}/>);});
  await act(async()=>{await button().props.onClick();});
  expect(text()).toContain('This account isn’t an owner of this wallet');
  expect(text()).not.toContain('couldn’t be sent');
  expect(button().children.join('')).toBe('Try again');
  expect(text()).not.toContain('Sign with the next wallet');
 });
 it('names the owner the page knows when Orbit refuses',()=>{
  expect(notOwnerWords([OWNER])).toBe('This account isn’t an owner of this wallet, so nothing was sent. Switch to '+OWNER+' in your wallet, then try again.');
  expect(notOwnerWords(null)).toContain('Switch to an owner account');
 });
 it('the review passes the wallet’s owners',async()=>{
  const fs=await import('node:fs');
  const review=fs.readFileSync(new URL('./SetupReview.tsx',import.meta.url),'utf8');
  expect(review).toMatch(/<WalletApproveSetup[^>]*owners=\{live\.status\?\.predicted_safe\?\.owners\?\?null\}/);
 });
});
