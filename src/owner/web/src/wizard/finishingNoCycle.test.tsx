import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import type {LiveSetupContext,GuardianFundingPlan} from './setupIntegration';
// "Finishing your setup." does not flip with "Fund your Orbit wallet." between reads: the screen keeps the last answer until the next one lands.
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(async()=>({local_root_active:true})),consoleCall:vi.fn(async()=>({})),refusalData:()=>null}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn(()=>new Promise(r=>setTimeout(()=>r({protection:{status:'ready'}}),1000)))}));
vi.mock('./setupIntegration',()=>({exactExecution:()=>true}));
vi.mock('./setupReads',()=>({readSafeFunding:async()=>({balances:[]}),readProtection:async()=>({}),guardianPlanMatches:()=>true,setupReady:()=>true,initialPrompts:[],bridgePrompt:()=>null}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
vi.mock('./RecoveryBackup',()=>({RecoveryBackup:()=>null}));
const {SetupFunding}=await import('./SetupFunding');
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.useRealTimers();});
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
it('keeps one heading through re-reads once setup is ready',async()=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval']});
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 // A plan read that fails keeps re-reading on its retry timer without clearing the screen first.
 const protection={plan:vi.fn(async()=>{throw new Error('busy');}) as unknown as ()=>Promise<GuardianFundingPlan>,enable:vi.fn()};
 const headings:string[]=[];
 const look=()=>{const h=view!.root.findAll(n=>n.props.className==='wz-h').map(n=>[n.props.children].flat().join(''))[0]??'';if(h&&headings[headings.length-1]!==h)headings.push(h);};
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:()=>{}} as LiveSetupContext} protection={protection as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 for(let i=0;i<40;i++){await act(async()=>{await vi.advanceTimersByTimeAsync(250);for(let j=0;j<4;j++)await Promise.resolve();});look();}
 expect(headings.filter(h=>h!=='Finishing your setup.').length).toBeGreaterThan(0);
 expect(headings.length).toBeLessThanOrEqual(2);
});
// Before the first read lands after a reload, no passing heading shows; the first heading is the real one.
it('shows no heading until the first read lands',async()=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval']});
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 const protection={plan:vi.fn(()=>new Promise(()=>{})) as unknown as ()=>Promise<GuardianFundingPlan>,enable:vi.fn()};
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:()=>{}} as LiveSetupContext} protection={protection as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 expect(view!.root.findAll(n=>n.props.className==='wz-h')).toHaveLength(0);
});
