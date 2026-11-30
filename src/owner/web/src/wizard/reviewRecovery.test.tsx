import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {SetupReview} from './SetupReview';
import {generateSetupArtifact} from './setupReads';
import {getReviewedBatchStatus} from '../api';
import type {LiveSetupContext,ScopedSetupTransport,SetupArtifact} from './setupIntegration';
const address='0x'+'1'.repeat(40),hash='0x'+'a'.repeat(64);
const scope={safe:'test',chain:'base',chainId:8453,address};
const identity={safe:scope.safe,expected_safe:address,expected_chain_id:8453,safe_tx_hash:hash};
const json='{\n "chainId": "8453", "transactions": []\n}';
const artifact:SetupArtifact={identity,json,body:{reviewed_batch:identity,tx_builder_json:JSON.parse(json),installs_root:true}};
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:false}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:vi.fn()})}));
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),getReviewedBatchStatus:vi.fn()}));
vi.mock('./setupReads',async original=>({...await original<typeof import('./setupReads')>(),generateSetupArtifact:vi.fn()}));
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.clearAllMocks();});
function harness(recoverBatch:ScopedSetupTransport['recoverBatch']){
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:vi.fn()});
 vi.mocked(getReviewedBatchStatus).mockResolvedValue({safe:scope.safe,safe_address:address,chain_id:8453,safe_tx_hash:hash,execution_status:'pending'} as never);
 const live={readiness:{can_generate:true},recheck:vi.fn(),backToPackages:vi.fn()} as unknown as LiveSetupContext;
 const onIdentity=vi.fn();
 const props={context:{chain:'base',chainId:8453,destination:scope},live,identity:null,onIdentity,onVerified:vi.fn(),transport:{recoverBatch} as ScopedSetupTransport};
 return {props,onIdentity};
}
function prepareButton(){return view!.root.findAllByType('button').find(b=>['Preparing…','Try again'].includes(b.children.join('')));}
function preparing(){return JSON.stringify(view!.toJSON());}
it('blocks generation during initial recovery and reuses an artifact saved after its first read',async()=>{
 let resolve!:(value:SetupArtifact|null)=>void;
 const initial=new Promise<SetupArtifact|null>(r=>resolve=r);
 const recover=vi.fn().mockReturnValueOnce(initial).mockResolvedValueOnce(artifact);
 const {props,onIdentity}=harness(recover);
 await act(async()=>{view=create(<SetupReview {...props}/>);});
 // The wait shows as the preparing list; still no generation and no button until recovery has answered.
 expect(preparing()).toContain('Preparing your setup.');expect(prepareButton()).toBeUndefined();
 expect(generateSetupArtifact).not.toHaveBeenCalled();
 // Generation starts by itself once recovery has answered; no click is needed.
 await act(async()=>resolve(null));
 expect(recover).toHaveBeenCalledTimes(2);expect(generateSetupArtifact).not.toHaveBeenCalled();
 expect(onIdentity).toHaveBeenCalledExactlyOnceWith(identity);
 expect(JSON.stringify(view!.toJSON())).toContain('Approve your setup.');
 expect(artifact.json).toBe(json);
});
it.each(['unavailable','wrong-safe'])('does not turn %s recovery into permission to generate',async failure=>{
 const recover=failure==='unavailable'?vi.fn().mockRejectedValue(new Error('Recovery unavailable')):vi.fn().mockResolvedValue({...artifact,identity:{...identity,expected_safe:'0x'+'2'.repeat(40)}});
 const {props,onIdentity}=harness(recover);
 await act(async()=>{view=create(<SetupReview {...props}/>);});
 expect(prepareButton()!.props.disabled).toBe(true);expect(onIdentity).not.toHaveBeenCalled();expect(generateSetupArtifact).not.toHaveBeenCalled();
});
it('ignores the original recovery response after navigation to another Safe',async()=>{
 let resolve!:(value:SetupArtifact)=>void;
 const initial=new Promise<SetupArtifact>(r=>resolve=r);
 const recover=vi.fn().mockReturnValueOnce(initial).mockResolvedValueOnce(null);
 const {props,onIdentity}=harness(recover);
 await act(async()=>{view=create(<SetupReview {...props}/>);});
 const other={...scope,safe:'other',address:'0x'+'2'.repeat(40)};
 // The other Safe is not ready to generate, so the only thing that could adopt the stale response is the recovery path.
 await act(async()=>view!.update(<SetupReview {...props} live={{...props.live,readiness:{can_generate:false}} as unknown as LiveSetupContext} context={{...props.context,destination:other}}/>));
 await act(async()=>resolve(artifact));
 expect(onIdentity).not.toHaveBeenCalled();expect(generateSetupArtifact).not.toHaveBeenCalled();
 expect(preparing()).not.toContain(hash);
});
