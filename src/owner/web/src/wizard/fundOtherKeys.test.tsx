import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import type {OnboardingStatus} from '../api';
import type {WizardState} from './types';
const ME='0x'+'1'.repeat(40),OTHER='0x'+'2'.repeat(40),operator='0x'+'3'.repeat(40);
const fixture=vi.hoisted(()=>({status:null as unknown,rail:null as unknown,connected:null as string|null}));
vi.mock('wagmi',async()=>{const {createContext}=await import('react');return {WagmiContext:createContext(undefined),useAccount:()=>({address:fixture.connected??undefined,isConnected:!!fixture.connected}),
 useSignMessage:()=>({signMessageAsync:vi.fn()}),useSendTransaction:()=>({sendTransactionAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()})};});
vi.mock('@rainbow-me/rainbowkit',()=>({useConnectModal:()=>({openConnectModal:vi.fn()})}));
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(async()=>({}))}));
vi.mock('./useRail',()=>({useRail:()=>({rail:fixture.rail,env:{outcome:'rail',chain:'base',rail:fixture.rail},lastSeen:null,checking:false,paused:false,setPaused:vi.fn(),recheck:vi.fn()})}));
vi.mock('./useSetupStatus',()=>({useSetupStatus:()=>({data:fixture.status,error:null}),readSetupStatus:vi.fn()}));
const {LiveWizard}=await import('./Wizard');
// The owner was changed in chat: the screen that asks for money says the wallet's key is not the wallet connected here.
let view:ReactTestRenderer|undefined;
beforeEach(()=>{for(const s of ['localStorage','sessionStorage'])vi.stubGlobal(s,{getItem:()=>null,setItem:vi.fn(),removeItem:vi.fn()});
 fixture.rail={safe:null,operator,complete:false,payment_modes:['operator_pays'],tier:'free',current_stage_id:'operator_ready',stages:[
  {id:'collect_inputs',label:'Your setup',status:{kind:'done'},authority:'auto'},{id:'operator_ready',label:'Fund your agent',status:{kind:'waiting',actor:'user',on:'gas'},authority:'auto'}]} as unknown as WizardState;});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();});
const shown=async(connected:string|null,owners:string[])=>{
 fixture.connected=connected;fixture.status={recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:null,predicted_safe:{chain:'base',owners}} as unknown as OnboardingStatus;
 await act(async()=>{view=create(<LiveWizard chain="base" token="t" presets={{unavailable:'test'}} network={{chain:'base',chain_id:8453,quick_setup:true} as never}
  integration={{key:'k',readLastRun:async()=>({chain:'base',exists:false}),run:vi.fn(async()=>({})),review:()=>null,afterExecution:()=>null} as never}/>);});
 for(let i=0;i<20;i++)await act(async()=>{await Promise.resolve();});
 const t=JSON.stringify(view!.toJSON());expect(t).toContain('Fund your agent.');return t;
};
it('“Fund your agent.” names a key that is not the wallet connected here',async()=>{
 const t=await shown(ME,[OTHER]);expect(t).toContain('Not the wallet connected here');expect(t).toContain(OTHER);
});
it('says nothing when the connected wallet is the only key, or none is connected',async()=>{
 expect(await shown(ME,[ME])).not.toContain('Not the wallet connected here');
 await act(async()=>view!.unmount());
 expect(await shown(null,[OTHER])).not.toContain('Not the wallet connected here');
});
