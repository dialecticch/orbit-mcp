// Orbit has no default for the agent's wait between actions, so the setup review asks it before anything is prepared, not only
// when generating refuses.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {SetupReview} from './SetupReview';
import {WAIT_ASK_AGENT,WAIT_QUESTION,WAIT_ROUTE} from '../components/WaitChoice';
import type {LiveSetupContext,ScopedSetupTransport} from './setupIntegration';
import {consoleCallRaw} from '../api';
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:false}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:vi.fn()})}));
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),getReviewedBatchStatus:vi.fn(),consoleCall:vi.fn(),consoleCallRaw:vi.fn()}));

const address='0x'+'2'.repeat(40);
const destination={safe:'base-safe',chain:'base',chainId:8453,address};
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.mocked(consoleCallRaw).mockReset();});

let liveRef:LiveSetupContext|undefined;
async function review(chosen:number|null,canSave?:boolean){
 const m=new Map<string,string>();
 vi.stubGlobal('sessionStorage',{getItem:(k:string)=>m.get(k)??null,setItem:(k:string,v:string)=>{m.set(k,v);},removeItem:(k:string)=>{m.delete(k);}});
 const live={readiness:{chain:'base',machine:'base-safe',safe_address:address,credential_saved:true,can_generate:false,packages_ready:false,owner_batch_ready:false,
  module_wait:{chosen_seconds:chosen,question:WAIT_QUESTION,options_seconds:[30,120,600,1800],...(canSave===undefined?{}:{can_save:canSave})}},
  canRun:true,running:false,awaitingConfirmation:false,runError:null,registrationUnknown:false,run:vi.fn(),runAuto:vi.fn(),recheck:vi.fn(),checkRequestStatus:vi.fn(),backToPackages:vi.fn()} as unknown as LiveSetupContext;
 liveRef=live;
 const transport={recoverBatch:vi.fn(async()=>null)} as unknown as ScopedSetupTransport,onIdentity=vi.fn(),onVerified=vi.fn(),context={chain:'base',chainId:8453,destination};
 const page=(now:LiveSetupContext)=><SetupReview context={context} identity={null} live={now} transport={transport} onIdentity={onIdentity} onVerified={onVerified}/>;
 await act(async()=>{view=create(page(live));});
 return JSON.stringify(view!.toJSON());
}

it('asks the wait first when Orbit has none recorded, and prepares nothing until it is answered',async()=>{
 const text=await review(null);
 expect(text).toContain('One choice before you approve.');
 expect(text).toContain(WAIT_QUESTION);
 expect(text).not.toContain('Preparing your setup.');
 expect(liveRef!.run).not.toHaveBeenCalled();
});

it('offers the choice only where Orbit can save it, and prepares nothing either way',async()=>{
 const open=await review(null,true);
 expect(open).toContain('Use this wait');expect(open).not.toContain(WAIT_ASK_AGENT);
 await act(async()=>view!.unmount());
 const shut=await review(null,false);
 expect(shut).toContain(WAIT_ASK_AGENT);expect(shut).not.toContain('Use this wait');
 expect(liveRef!.run).not.toHaveBeenCalled();expect(liveRef!.runAuto).not.toHaveBeenCalled();
});

// Preparing needs nothing from the user, so it starts by itself as a running list.
it('goes straight to preparation when the wait is already chosen',async()=>{
 const text=await review(120);
 expect(text).not.toContain(WAIT_QUESTION);
 expect(text).toContain('Preparing your setup.');
 expect(liveRef!.runAuto).toHaveBeenCalledOnce(); // the automatic start, never the consent-recording run
 expect(liveRef!.run).not.toHaveBeenCalled();
});

// The page's half of clearing the gate: the user's pick goes to the owner route for this network, the page asks Orbit again,
// and the question gives way to preparation. Orbit's next read reporting the wait as chosen is the server's half.
it('saves the pick for this network, reads again, and moves on to preparation',async()=>{
 const fetchMock=vi.fn(async()=>({ok:true,status:200,json:async()=>({saved:true,seconds:600})}));
 const text=await review(null);
 expect(text).toContain(WAIT_QUESTION);
 vi.stubGlobal('fetch',fetchMock);
 const radios=view!.root.findAllByType('input');
 await act(async()=>radios[2].props.onChange());
 const use=view!.root.findAllByType('button').find(b=>b.children.join('').includes('Use this wait'))!;
 await act(async()=>use.props.onClick());
 await act(async()=>{for(let i=0;i<6;i++)await Promise.resolve();});
 const [url,init]=fetchMock.mock.calls[0] as unknown as [string,RequestInit];
 expect(url).toBe(WAIT_ROUTE);
 expect(JSON.parse(String(init.body))).toEqual({chain_id:8453,seconds:600});
 expect(liveRef!.recheck).toHaveBeenCalled();
 const after=JSON.stringify(view!.toJSON());
 expect(after).not.toContain(WAIT_QUESTION);
 expect(after).toContain('Preparing your setup.');
});
