import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import type {LiveSetupContext,GuardianFundingPlan} from './setupIntegration';
// After the user funded the Orbit wallet, the wait says what is happening, and coming back to the tab checks at once
// instead of waiting out a check interval (the pace itself is unchanged).
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(async()=>({local_root_active:true})),consoleCall:vi.fn(async()=>({})),refusalData:()=>null}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn(async()=>({protection:{status:'ready'},rpc_usage:{checks_every_s:60}}))}));
vi.mock('./setupIntegration',()=>({exactExecution:()=>true}));
const funds=vi.fn(async()=>({balances:[] as {raw:string}[]}));
vi.mock('./setupReads',()=>({readSafeFunding:(...a:unknown[])=>funds(...(a as [])),readProtection:async()=>({}),guardianPlanMatches:()=>true,setupReady:()=>true,initialPrompts:[],bridgePrompt:()=>null}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
vi.mock('./RecoveryBackup',()=>({RecoveryBackup:()=>null,backupAskedAfterSetup:()=>false,backupHoldsSetup:()=>false}));
const {SetupFunding,fundsWaitLine,unreadBalances}=await import('./SetupFunding');
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.useRealTimers();});
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const heading=()=>view!.root.findAll(n=>n.props.className==='wz-h').map(n=>[n.props.children].flat().join(''))[0]??'';
const settle=async()=>{for(let j=0;j<8;j++)await act(async()=>{await Promise.resolve();});};

it('says what it waits for, and checks at once when the owner comes back to the tab',async()=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 const listeners:Record<string,()=>void>={};
 vi.stubGlobal('document',{hidden:false,addEventListener:(k:string,f:()=>void)=>{listeners[k]=f;},removeEventListener:(k:string)=>{delete listeners[k];}});
 const protection={plan:vi.fn(async()=>({})) as unknown as ()=>Promise<GuardianFundingPlan>,enable:vi.fn()};
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:()=>{}} as LiveSetupContext} protection={protection as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 await settle();
 expect(heading()).toBe('Fund your Orbit wallet.');
 const text=JSON.stringify(view!.toJSON());
 expect(text).toContain('Waiting for your money. This page moves on by itself as soon as Orbit sees it');
 expect(text).not.toContain('Updates automatically');
 const before=funds.mock.calls.length;
 // The money arrives; the user comes back from their wallet app. No interval has passed.
 funds.mockResolvedValue({balances:[{raw:'1000000'}]});
 await act(async()=>{listeners.visibilitychange?.();});
 await settle();
 expect(funds.mock.calls.length).toBe(before+1);
 expect(heading()).toBe('Your Orbit is ready.');
});

it('words the wait plainly, with and without a first check',()=>{
 expect(fundsWaitLine(null)).toBe('Waiting for your money. This page moves on by itself as soon as Orbit sees it.');
 expect(fundsWaitLine('11:24 PM')).toBe('Waiting for your money. This page moves on by itself as soon as Orbit sees it (last check 11:24 PM).');
});

it('asks nobody for money while a balance is unread, and names it',async()=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 vi.stubGlobal('document',{hidden:false,addEventListener:()=>{},removeEventListener:()=>{}});
 const protection={plan:vi.fn(async()=>({})) as unknown as ()=>Promise<GuardianFundingPlan>,enable:vi.fn()};
 funds.mockResolvedValue({available:false,missing:[{address:'0x'+'7'.repeat(40),symbol:'USDC'}],balances:[{raw:'0'}]} as never);
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:()=>{}} as LiveSetupContext} protection={protection as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 await settle();
 expect(heading()).toBe('Orbit can’t check your balance right now.');
 let text=JSON.stringify(view!.toJSON());
 expect(text).toContain('Orbit couldn’t read your balance of USDC just now. That doesn’t mean it’s zero.');
 for(const no of ['Fund your Orbit wallet','Waiting for your money','Send USDC',scope.address])expect(text).not.toContain(no);
 // The person can go on; the finished screen still names it.
 await act(async()=>{view!.root.findAll(n=>n.type==='button'&&n.props.children==='Continue')[0].props.onClick();});await settle();
 expect(heading()).toBe('Your Orbit is ready.');text=JSON.stringify(view!.toJSON());
 expect(text).toContain('Orbit couldn’t read your balance of USDC just now.');
 await act(async()=>view?.unmount());view=undefined;funds.mockReset();funds.mockResolvedValue({balances:[]});
});

it('names unread balances, a few at most',()=>{
 const t=(symbol:string|null,n='7')=>({address:'0x'+n.repeat(40),symbol});
 expect(unreadBalances([])).toBeNull();expect(unreadBalances(undefined)).toBeNull();
 expect(unreadBalances([t('USDC'),t(null)])).toBe('Orbit couldn’t read your balance of USDC and 1 other token just now. That doesn’t mean it’s zero.');
 expect(unreadBalances([t(null),t('X'.repeat(40))])).toBe('Orbit couldn’t read your balance of 2 tokens just now. That doesn’t mean it’s zero.');
 expect(unreadBalances([t('A'),t('B'),t('C'),t('D'),t('E')])).toBe('Orbit couldn’t read your balance of A, B, C and 2 other tokens just now. That doesn’t mean it’s zero.');
});

it('never says it waits for money when Orbit cannot read the balance (#248)',async()=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 vi.stubGlobal('document',{hidden:false,addEventListener:()=>{},removeEventListener:()=>{}});
 const protection={plan:vi.fn(async()=>({})) as unknown as ()=>Promise<GuardianFundingPlan>,enable:vi.fn()};
 // Orbit answers, but without a complete balance reading (an RPC that can't serve it): the case seen on a fork.
 for(const unread of [()=>funds.mockResolvedValue({available:false,balances:[]} as never)]){
  unread();
  await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:()=>{}} as LiveSetupContext} protection={protection as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
  await settle();
  const text=JSON.stringify(view!.toJSON());
  expect(text).toContain('Orbit can’t check your balance right now. This page moves on by itself once it can');
  expect(text).not.toContain('Waiting for your money');
  await act(async()=>view?.unmount());view=undefined;
 }
 funds.mockReset();funds.mockResolvedValue({balances:[]});
});

it('words an unreadable balance plainly',()=>{
 expect(fundsWaitLine(null,true)).toBe('Orbit can’t check your balance right now. This page moves on by itself once it can.');
 expect(fundsWaitLine('5:22 PM',true)).toBe('Orbit can’t check your balance right now. This page moves on by itself once it can (last try 5:22 PM).');
});
