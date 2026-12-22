import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import type {LiveSetupContext,GuardianFundingPlan} from './setupIntegration';
// A later visit to a short protection wallet, on a fresh page load. Which card shows depends on the last enable:
// confirmed is the fees card, refused is "Turn on protection." with the plan's figures. Neither sends by itself.
//
// Every test starts from a fresh module graph (vi.resetModules), the way a real page load starts the JavaScript
// again: module-level stores such as the last-enable memory are empty, sessionStorage is not. Without that, the
// first test's "refused" carries into the next test until its own plan read lands.
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(async()=>({local_root_active:true})),consoleCall:vi.fn(async()=>({})),refusalData:()=>null}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn(async()=>({protection:{ready:false,status:'watchdog_unverified',chain:'base'}}))}));
vi.mock('./setupIntegration',()=>({exactExecution:()=>true}));
vi.mock('./setupReads',()=>({readSafeFunding:async()=>({balances:[]}),readProtection:async()=>({}),guardianPlanMatches:()=>true,setupReady:()=>false,initialPrompts:[],bridgePrompt:()=>null}));
vi.mock('../console/WatchdogPanel',()=>({WatchdogPanel:(p:{compact?:boolean;onOn?:()=>void})=><button onClick={p.onOn}>{`panel compact=${String(p.compact)}`}</button>}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
vi.mock('./RecoveryBackup',()=>({RecoveryBackup:()=>null}));

type Page=typeof import('./SetupFunding');
let page:Page;
let view:ReactTestRenderer|undefined;
const store=new Map<string,string>();
/** A fresh page load: new module instances (empty module stores), same sessionStorage. */
const freshPage=async()=>{vi.resetModules();page=await import('./SetupFunding');};
beforeEach(async()=>{store.clear();vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval','Date']});
 vi.stubGlobal('sessionStorage',{getItem:(k:string)=>store.get(k)??null,setItem:(k:string,v:string)=>{store.set(k,v);},removeItem:(k:string)=>{store.delete(k);}});
 await freshPage();});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.useRealTimers();});

const wallets={
 'base-safe':{safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)},
 'mainnet-safe':{safe:'mainnet-safe',chain:'ethereum',chainId:1,address:'0x'+'5'.repeat(40)},
} as const;
type Wallet=keyof typeof wallets;
const later=(lastEnable:'refused'|'confirmed',w:Wallet='base-safe',extra:Record<string,unknown>={})=>({scope:wallets[w],revision:'r1',available:true,
 route:'safe_permission',already_approved_by:'setup_permission',sourceAddress:'0x'+'2'.repeat(40),guardianAddress:'0x'+'3'.repeat(40),nativeSymbol:'ETH',
 amountBaseUnits:'250000000000000',estimatedFeeBaseUnits:'20000000000',operatorBalanceBaseUnits:'5000',operatorReserveBaseUnits:'100',reason:'ready',
 lastEnable,lastEnableRevision:'r0',plain:{amount:'0.00025 ETH',estimatedFee:'0.00002 ETH'},...extra}) as unknown as GuardianFundingPlan;
const step=async(ms:number)=>{await act(async()=>{await vi.advanceTimersByTimeAsync(ms);for(let j=0;j<8;j++)await Promise.resolve();});};
const text=()=>JSON.stringify(view!.toJSON());
const status=async(s:'needs_funding'|'needs_watchdog'|'watchdog_unverified'|'unknown',chain='base')=>{
 const {readSetupStatus}=await import('./useSetupStatus');
 vi.mocked(readSetupStatus).mockImplementation(async()=>({protection:{ready:false,status:s,chain}}) as never);
};
const mount=async(protection:unknown,w:Wallet='base-safe')=>{const scope=wallets[w];
 await act(async()=>{view=create(<page.SetupFunding context={{chain:scope.chain,chainId:scope.chainId,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:scope.chainId,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:vi.fn()} as unknown as LiveSetupContext} protection={protection as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 await step(10);
};
const button=(label:string)=>view!.root.findAll(n=>n.type==='button'&&JSON.stringify(n.children).includes(label))[0];
const funded={route:'already_funded',already_approved_by:'nothing_to_send',amountBaseUnits:'0'};
const cycles=async(n=4)=>{for(let i=0;i<n;i++)await step(page.PROTECTION_RECHECK_MS);};

// The order of these two is deliberate: "refused" runs first, so a leak of the last-enable memory would show
// in the second test's first frame.
it('a later visit after a refused enable shows Turn on protection with the plan’s figures at once and sends nothing',async()=>{
 await status('needs_funding');
 const enable=vi.fn(async()=>{});
 await mount({plan:vi.fn(async()=>later('refused')),enable});
 expect(text()).toContain('Turn on protection.');
 expect(text()).not.toContain('Finishing your setup.');
 await cycles();
 expect(text()).toContain('Turn on protection.');
 expect(text()).not.toContain('Your protection wallet needs fees.');
 expect(text()).not.toContain('Finishing your setup.');
 expect(text()).toContain('0.00025 ETH');
 expect(enable).not.toHaveBeenCalled();
});

it('a later visit after a confirmed enable shows the fees card at once and sends nothing',async()=>{
 await status('needs_funding');
 const enable=vi.fn(async()=>{});
 await mount({plan:vi.fn(async()=>later('confirmed')),enable});
 expect(text()).toContain('Your protection wallet needs fees.');
 expect(text()).not.toContain('Finishing your setup.');
 await cycles();
 expect(text()).toContain('Your protection wallet needs fees.');
 expect(text()).not.toContain('Turn on protection.');
 expect(text()).not.toContain('Finishing your setup.');
 expect(enable).not.toHaveBeenCalled();
});

it('a later visit with a short protection wallet after a confirmed enable: one press of Add fees sends exactly one enable',async()=>{
 await status('needs_funding');
 const enable=vi.fn(async()=>{});
 await mount({plan:vi.fn(async()=>later('confirmed')),enable});
 await cycles(2);
 expect(enable).not.toHaveBeenCalled();
 const add=button('Add fees');
 expect(add,'the Add fees button').toBeDefined();
 await act(async()=>{add!.props.onClick();});
 await step(10);
 await cycles(2);
 expect(enable).toHaveBeenCalledTimes(1);
});

it('after a press of Add fees on a later visit, the page never says "Finishing your setup."',async()=>{
 await status('needs_funding');
 // Seen on a real-fee lane: after the press Orbit confirms at once, and for a few seconds the watchdog hasn't reported.
 const enable=vi.fn(async()=>{await status('watchdog_unverified');});
 await mount({plan:vi.fn(async()=>enable.mock.calls.length?later('confirmed','base-safe',{...funded,revision:'r2'}):later('confirmed')),enable});
 await cycles(1);
 await act(async()=>{button('Add fees')!.props.onClick();});
 for(let i=0;i<6;i++){await step(1_000);expect(text()).not.toContain('Finishing your setup.');}
 await cycles(3);
 expect(text()).not.toContain('Finishing your setup.');
 expect(enable).toHaveBeenCalledTimes(1);
});

// A watchdog that stopped after an earlier enable (needs_watchdog, wallet funded) is started again by the page itself,
// once; one that runs but hasn't reported (watchdog_unverified) is waited for and never sent to again.
it('a later visit with a stopped watchdog (needs_watchdog) after a confirmed enable starts it once by itself, never twice',async()=>{
 await status('needs_watchdog');
 const enable=vi.fn(async()=>{});
 await mount({plan:vi.fn(async()=>later('confirmed','base-safe',funded)),enable});
 await cycles(2);
 expect(enable).toHaveBeenCalledTimes(1);
 await step(11*60_000);
 expect(enable).toHaveBeenCalledTimes(1);
});
// N6: Orbit says `needs_restart`. The card stands, before and after the one automatic start, and until protection reports.
const restarting=async(p:object)=>{const {readSetupStatus}=await import('./useSetupStatus');
 vi.mocked(readSetupStatus).mockImplementation(async()=>({protection:{ready:false,chain:'base',state:'needs_restart',reason:'Orbit’s reason.',...p}}) as never);};
it('a later visit to protection that stopped shows the restart card and never "Finishing your setup."',async()=>{
 await restarting({status:'needs_watchdog'});
 const enable=vi.fn(async()=>{await new Promise(r=>setTimeout(r,3_000));await status('watchdog_unverified');});
 await mount({plan:vi.fn(async()=>later('confirmed','base-safe',funded)),enable});
 expect(text()).toContain('Protection isn’t running.');expect(text()).toContain('Orbit’s reason.');expect(text()).toContain('panel compact=true');
 for(let i=0;i<8;i++){expect(text()).not.toContain('Finishing your setup.');await step(2_000);}
 expect(enable).toHaveBeenCalledTimes(1);
 expect(text()).toContain('Protection is running but hasn’t reported yet.');
});
const byPress=[
 ['a stuck watchdog',{status:'watchdog_stuck'},'Protection isn’t checking your wallet.'],
 ['protection the person turned off',{status:'needs_watchdog',turned_off:true},'Protection is turned off.'],
] as const;
const everyPlan=()=>[later('confirmed','base-safe',funded),later('confirmed','base-safe',{...funded,already_approved_by:'setup_approval'}),later('confirmed','base-safe',{already_approved_by:'spending_plan'}),
 later('none' as never,'base-safe',funded),later('none' as never)];
it.each(byPress)('%s is never started by the setup page itself, whatever the plan says',async(_,p,title)=>{
 for(const plan of everyPlan()){
  await restarting(p);const {consoleCall}=await import('../api');vi.mocked(consoleCall).mockClear();
  const enable=vi.fn(async()=>{});
  await mount({plan:vi.fn(async()=>plan),enable});
  await cycles(3);await step(11*60_000);
  expect(text()).toContain(title);expect(text()).not.toContain('Finishing your setup.');
  expect(enable).not.toHaveBeenCalled();expect(consoleCall).not.toHaveBeenCalled();
  await act(async()=>view?.unmount());view=undefined;store.clear();await freshPage();
 }
});
// The settings page gets its status from outside, so the plan can land first.
it.each([...byPress,['a status not read yet',null,'']] as const)('%s: Settings starts nothing by itself either',async(_,p,title)=>{
 for(const plan of everyPlan()){
  const {consoleCall}=await import('../api');vi.mocked(consoleCall).mockClear();const enable=vi.fn(async()=>{}),scope=wallets['base-safe'];
  const live={recheck:vi.fn(),status:p?{protection:{ready:false,chain:'base',state:'needs_restart',reason:'Orbit’s reason.',...p}}:undefined};
  await act(async()=>{view=create(<page.SetupProtection context={{chain:scope.chain,chainId:scope.chainId,destination:scope} as never} live={live as never} protection={{plan:vi.fn(async()=>plan),enable} as never} navigate={()=>{}}/>);});
  await step(10);await cycles(3);await step(11*60_000);
  if(p){expect(text()).toContain(title);expect(text()).not.toContain('Finishing your setup.');}
  expect(enable).not.toHaveBeenCalled();expect(consoleCall).not.toHaveBeenCalled();
  await act(async()=>view?.unmount());view=undefined;store.clear();await freshPage();
 }
});
it('an added network whose request is at work keeps its wait when the old watchdog stops for a moment',async()=>{
 await status('needs_watchdog');
 const enable=vi.fn(async()=>{await restarting({status:'needs_watchdog'});});
 await mount({plan:vi.fn(async()=>later('none' as never,'base-safe',funded)),enable});
 await cycles(2);
 expect(enable).toHaveBeenCalledTimes(1);expect(text()).not.toContain('Protection isn’t running.');
});
it('a later visit with an unreported watchdog (watchdog_unverified) after a confirmed enable sends nothing',async()=>{
 await status('watchdog_unverified');
 const enable=vi.fn(async()=>{});
 await mount({plan:vi.fn(async()=>later('confirmed','base-safe',funded)),enable});
 await step(11*60_000);
 expect(enable).not.toHaveBeenCalled();
 expect(text()).toContain('Protection is running but hasn’t reported yet.');
});
// Still failing (issue 321, later visits): on a fresh load the page cannot tell a later visit from the wait right after
// its own enable (both open on a confirmed enable with the watchdog not yet reported). Needs a server signal (issue 320).
for(const s of ['needs_watchdog','watchdog_unverified'] as const){
 it.fails(`a later visit with status ${s} does not say "Finishing your setup." (fails today: issue 321)`,async()=>{
  await status(s);
  await mount({plan:vi.fn(async()=>later('confirmed','base-safe',funded)),enable:vi.fn(async()=>{})});
  expect(text()).not.toContain('Finishing your setup.');
 });
}

it('an added network (mainnet-safe) later visit after a confirmed enable shows the fees card at once and sends nothing',async()=>{
 await status('needs_funding','ethereum');
 const enable=vi.fn(async()=>{});
 await mount({plan:vi.fn(async()=>later('confirmed','mainnet-safe')),enable},'mainnet-safe');
 expect(text()).toContain('Your protection wallet needs fees.');
 expect(text()).not.toContain('Finishing your setup.');
 await cycles();
 expect(text()).toContain('Your protection wallet needs fees.');
 expect(enable).not.toHaveBeenCalled();
});

// The fresh-load twin of addNetworkNoResend's "after setup, an unread protection balance shows its Check again card at
// once": that test sees setup ready on the same page first (mountAfterSetup); a real later visit never has.
it('a later visit with an unread protection balance shows its Check again card at once and sends nothing',async()=>{
 await status('unknown');
 const enable=vi.fn(async()=>{});
 await mount({plan:vi.fn(async()=>later('confirmed')),enable});
 expect(text()).not.toContain('Finishing your setup.');
 expect(text()).toContain('Check again');
 await cycles();
 expect(text()).not.toContain('Finishing your setup.');
 expect(text()).toContain('Check again');
 expect(enable).not.toHaveBeenCalled();
});

// Issue 329, seen after a reload near the end of setup: a failed plan read, then its retry still in flight, showed
// "That step did not complete. Nothing was sent twice." above "couldn't be read", though nothing had been attempted.
it('a failed plan read whose retry is still in flight never says a step did not complete',async()=>{
 await status('needs_funding');
 const enable=vi.fn(async()=>{});
 let reads=0;
 const plan=vi.fn(()=>{reads++;return reads===1?Promise.reject(new Error('connection reset')):new Promise<GuardianFundingPlan>(()=>{});});
 await mount({plan,enable});
 for(let i=0;i<20;i++){await step(1_000);
  expect(text()).not.toContain('That step did not complete.');
  if(reads>=2)expect(text()).not.toContain('couldn’t be read');}
 expect(reads).toBeGreaterThanOrEqual(2);
 expect(enable).not.toHaveBeenCalled();
});

// Issue 319: during a plan re-read the button stays greyed but keeps its label; "Adding fees…" only while a request is sent.
it('a plan re-read while the fees card is shown does not label the button as sending',async()=>{
 await status('needs_funding');
 const enable=vi.fn(async()=>{});
 let release:()=>void=()=>{};
 let reads=0;
 const plan=vi.fn(()=>{reads++;const p=later('confirmed','base-safe',{expires_at:Math.floor(Date.now()/1000)+60,revision:`r${reads}`});
  return reads===1?Promise.resolve(p):new Promise<GuardianFundingPlan>(r=>{release=()=>r(p);});});
 await mount({plan,enable});
 expect(button('Add fees')).toBeDefined();
 // Second by second, as in a browser: a read that hangs ends after its time and the next one follows.
 for(let i=0;i<61;i++)await step(1000);
 expect(reads).toBeGreaterThan(1);
 // The re-read is in flight and nothing is being sent.
 expect(enable).not.toHaveBeenCalled();
 expect(text()).not.toContain('Adding fees…');
 await act(async()=>{release();});
 await step(10);
 expect(button('Add fees')).toBeDefined();
});
