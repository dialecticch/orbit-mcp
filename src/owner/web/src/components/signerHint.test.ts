// F-CB7702: a smart wallet's wrapped signature (Coinbase, upgraded under EIP-7702) is checked by asking the
// account, so the connected wallet is named next to it. A plain 65-byte signature is sent alone, as before.
import {afterEach,describe,expect,it,vi} from 'vitest';
import {signerHint} from '../ownerSign';
import {signAndApproveMandate} from './SignCeremony';

const WALLET='0x'+'c'.repeat(40);
const PLAIN='0x'+'1b'.repeat(65);
// The shape Coinbase's replay-safe wrapper returns: ABI-encoded, far longer than 65 bytes.
const WRAPPED='0x'+'00'.repeat(31)+'20'+'ab'.repeat(320);

describe('signerHint',()=>{
 it('names the wallet only beside a wrapped signature',()=>{
  expect(signerHint(WRAPPED,WALLET)).toBe(WALLET);
  expect(signerHint(PLAIN,WALLET)).toBeUndefined();
  expect(signerHint(WRAPPED,undefined)).toBeUndefined();
 });
});

describe('limits approval from a connected wallet',()=>{
 afterEach(()=>vi.unstubAllGlobals());
 const sent=async(signature:string)=>{
  const fetchMock=vi.fn(async(_url:string,_init?:RequestInit)=>new Response(JSON.stringify({outcome:'activated'}),{status:200,headers:{'Content-Type':'application/json'}}));
  vi.stubGlobal('fetch',fetchMock);
  const proposal={id:'p1',message_to_sign:'Approve these limits',rows:[{label:'Limit',value:'$5'}]} as never;
  await signAndApproveMandate(proposal,async()=>signature,WALLET);
  const call=fetchMock.mock.calls.find(([u])=>String(u).includes('/api/proposals/p1/approve'));
  return JSON.parse(String(call?.[1]?.body));
 };
 it('sends the wallet with a wrapped signature',async()=>{
  expect(await sent(WRAPPED)).toEqual({signature:WRAPPED,signer_address:WALLET});
 });
 it('sends a plain signature alone',async()=>{
  expect(await sent(PLAIN)).toEqual({signature:PLAIN});
 });
});
