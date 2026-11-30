// Adding a network: the swap-fee sentence is said once before the owner approves, on every route. The spending-plan
// summary says it before Add; where that summary wasn't the way in, the Approve screen says it.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import {SetupReview} from './SetupReview';
import {SWAP_FEE_LINE,swapFeeSaidKey} from './Signing';
import {getReviewedBatchStatus} from '../api';
import type {LiveSetupContext,ScopedSetupTransport,SetupArtifact} from './setupIntegration';
const address='0x'+'1'.repeat(40),hash='0x'+'a'.repeat(64);
const dest={safe:'hyper-safe',chain:'hyperevm',chainId:999,address};
const source={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'2'.repeat(40)};
const identity={safe:dest.safe,expected_safe:address,expected_chain_id:999,safe_tx_hash:hash};
const json='{\n "chainId": "999", "transactions": []\n}';
const artifact:SetupArtifact={identity,json,body:{reviewed_batch:identity,tx_builder_json:JSON.parse(json),installs_root:true}};
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:false}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:vi.fn()})}));
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),getReviewedBatchStatus:vi.fn()}));
let view:ReactTestRenderer|undefined;
const store=new Map<string,string>();
beforeEach(()=>{
 store.clear();
 const s={getItem:(k:string)=>store.get(k)??null,setItem:(k:string,v:string)=>{store.set(k,v);},removeItem:(k:string)=>{store.delete(k);}};
 vi.stubGlobal('sessionStorage',s);vi.stubGlobal('localStorage',s);
 vi.mocked(getReviewedBatchStatus).mockResolvedValue({safe:dest.safe,safe_address:address,chain_id:999,safe_tx_hash:hash,execution_status:'pending'} as never);
});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.clearAllMocks();});
async function approveScreen(added:boolean){
 const live={readiness:{can_generate:true},recheck:vi.fn(),backToPackages:vi.fn()} as unknown as LiveSetupContext;
 const scope=added?dest:{...dest,chain:'base',chainId:8453};
 const context=added?{chain:'hyperevm',chainId:999,destination:dest,source}:{chain:'base',chainId:8453,destination:scope};
 const art=added?artifact:{...artifact,identity:{...identity,expected_chain_id:8453},body:{...artifact.body,reviewed_batch:{...identity,expected_chain_id:8453}}} as SetupArtifact;
 await act(async()=>{view=create(<SetupReview context={context} live={live} identity={null} onIdentity={vi.fn()} onVerified={vi.fn()} transport={{recoverBatch:vi.fn(async()=>art)} as unknown as ScopedSetupTransport}/>);});
 for(let i=0;i<4;i++)await act(async()=>{await Promise.resolve();});
 return JSON.stringify(view!.toJSON());
}
const count=(t:string)=>t.split(SWAP_FEE_LINE).length-1;

it('the Approve screen of an added network says it once when no spending-plan summary did',async()=>{
 const t=await approveScreen(true);
 expect(t).toContain('Approve your setup.');
 expect(count(t)).toBe(1);
});
it('it is not said again after the spending-plan summary said it for this network',async()=>{
 localStorage.setItem(swapFeeSaidKey('hyperevm'),'yes');
 const t=await approveScreen(true);
 expect(t).toContain('Approve your setup.');
 expect(count(t)).toBe(0);
 // Said for another network only: this one still says it.
 await act(async()=>view?.unmount());view=undefined;store.clear();
 localStorage.setItem(swapFeeSaidKey('mainnet'),'yes');
 expect(count(await approveScreen(true))).toBe(1);
});
it('a first setup keeps it on the limits screen only, never on this one',async()=>{
 const t=await approveScreen(false);
 expect(t).toContain('Approve your setup.');
 expect(count(t)).toBe(0);
});
