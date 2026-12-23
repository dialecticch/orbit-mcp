import {act,create,type ReactTestInstance,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import {INSTALL_AGAIN,INSTALL_AGAIN_MS,INSTALL_RETRY_MS,PREP_RETRY_MS,PREP_TRIES,SetupReview} from './SetupReview';
import {PREPARATION_COPY} from './envelope';
import type {LiveSetupContext,ScopedSetupTransport} from './setupIntegration';
import {consoleCallRaw} from '../api';
// The run that installs the packages failed as a whole. Orbit then says that they are missing and that no run is live; the page
// used up its one automatic start and stood on "Preparing your setup." for eleven minutes.
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:true,address:undefined}),useConfig:()=>({}),useSwitchChain:()=>({switchChainAsync:vi.fn()}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSendTransaction:()=>({sendTransactionAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({useConnectModal:()=>({openConnectModal:vi.fn()})}));
vi.mock('../api',async original=>({...(await original<object>()),consoleCallRaw:vi.fn()}));
const address='0x'+'1'.repeat(40),destination={safe:'base-safe',chain:'base',chainId:8453,address};
const transport={recoverBatch:vi.fn(async()=>null)} as unknown as ScopedSetupTransport;
const readiness={chain:'base',machine:'base-safe',safe_address:address,credential_saved:true,can_generate:true,packages_ready:true,mandate:{required:false},module_wait:{chosen_seconds:120,question:'q',options_seconds:[120]}};
let view:ReactTestRenderer|undefined,live:Record<string,unknown>,answer:{code:string;retry?:boolean};
const draw=async(extra:Record<string,unknown>={})=>{live={...live,...extra};await act(async()=>{const el=<SetupReview context={{chain:'base',chainId:8453,destination}} identity={null} live={live as unknown as LiveSetupContext} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>;if(view)view.update(el);else view=create(el);});await flush();};
const flush=async()=>{for(let i=0;i<12;i++)await act(async()=>{await Promise.resolve();});};
const wait=async(ms:number)=>{await act(async()=>{await vi.advanceTimersByTimeAsync(ms);});await flush();};
const words=()=>JSON.stringify(view!.toJSON());
const button=(l:string):ReactTestInstance|undefined=>view!.root.findAllByType('button').find(b=>b.children.join('')===l);
const auto=()=>vi.mocked(live.runAuto as ()=>void).mock.calls.length;
const pressed=()=>vi.mocked(live.run as ()=>void).mock.calls.length;
/** The run now going fails as a whole; soon after, Orbit's status answers again and clears that error, as the real page does. */
const runFails=async(cleared=true)=>{await draw({running:true,runError:null,canRun:true,preparationRetry:false,preparationError:null});await draw({running:false,runError:'no answer',canRun:false});if(cleared)await draw({runError:null,canRun:true});};
const ask=()=>wait(INSTALL_RETRY_MS);
beforeEach(()=>{vi.useFakeTimers();vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});answer={code:'packages_not_installed',retry:false};
 vi.mocked(consoleCallRaw).mockReset().mockImplementation((async()=>{throw Object.assign(new Error('x'),{status:400,data:answer});}) as never);
 live={readiness,canRun:true,running:false,awaitingConfirmation:false,runError:null,registrationUnknown:false,run:vi.fn(),runAuto:vi.fn(),recheck:vi.fn(),checkRequestStatus:vi.fn(),backToPackages:vi.fn()};});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.useRealTimers();vi.unstubAllGlobals();});

it('a failed install starts again by itself, and setup goes on without a press',async()=>{
 await draw();expect(auto()).toBe(1);await runFails();await ask();
 expect(auto()).toBe(1);expect(words()).toContain(INSTALL_AGAIN);
 await wait(INSTALL_AGAIN_MS[0]);expect(auto()).toBe(2);
 // It works this time: a reviewed setup waits, nothing runs again.
 await draw({running:true});expect(words()).not.toContain(INSTALL_AGAIN);
 answer={code:'packages_installing'};await draw({running:false});await wait(120_000);
 expect(auto()).toBe(2);expect(pressed()).toBe(0);
});
it('waits longer each time, stops after a fixed number, and then shows a button that starts afresh',async()=>{
 await draw();
 for(let i=0;i<INSTALL_AGAIN_MS.length;i++){
  await runFails();await ask();expect(auto()).toBe(i+1);expect(button('Try again now')).toBeTruthy();
  await wait(INSTALL_AGAIN_MS[i]-1_000);expect(auto()).toBe(i+1);
  await wait(1_000);expect(auto()).toBe(i+2);
 }
 const most=1+INSTALL_AGAIN_MS.length;
 await runFails();await ask();await wait(600_000);expect(auto()).toBe(most);
 expect(words()).toContain(PREPARATION_COPY.packages);expect(words()).not.toContain(INSTALL_AGAIN);
 await act(async()=>{button('Try again')!.props.onClick();});await flush();expect(pressed()).toBe(1);
 // That press gives a fresh set of tries.
 await runFails();await ask();await wait(INSTALL_AGAIN_MS[0]);expect(auto()).toBe(most+1);
});
it('never starts beside a running one',async()=>{
 await draw();await runFails();await ask();
 // Another start (say the owner's) is running when the wait is over.
 await draw({running:true});await wait(100_000);expect(auto()).toBe(1);
 // One press, one run, and the page's own start doesn't follow it while it runs.
 await draw({running:false});await ask();const click=button('Try again now')!.props.onClick;
 await act(async()=>{click();});await draw({running:true});await act(async()=>{click();});
 await wait(60_000);expect(pressed()).toBe(1);expect(auto()).toBe(1);
});
it('the failed run was a repeat after a lost composition: still started again, and those tries stay their own',async()=>{
 await draw();
 const lost=async()=>{await draw({running:true,preparationRetry:false});await draw({running:false,preparationRetry:true,readiness:{...readiness,can_generate:false,packages_ready:false}});};
 await lost();await wait(PREP_RETRY_MS);expect(auto()).toBe(2);
 await runFails();await draw({readiness});await ask();
 await wait(INSTALL_AGAIN_MS[0]);expect(auto()).toBe(3);
 // The install works, the composition loses its connection again: its own remaining three tries are all there.
 await lost();for(let i=0;i<3;i++){await wait(PREP_RETRY_MS);expect(auto()).toBe(4+i);await lost();}
 await wait(600_000);expect(auto()).toBe(6);
});
it('the same when Orbit’s status, not the answer to preparing, says the packages are missing',async()=>{
 live.readiness={...readiness,can_generate:false,packages_ready:false};
 await draw();expect(auto()).toBe(1);await runFails();
 expect(words()).toContain(INSTALL_AGAIN);await wait(INSTALL_AGAIN_MS[0]);expect(auto()).toBe(2);
 // The same fixed number, and the same button after it; preparing isn't asked for before Orbit says it can be.
 for(let i=1;i<INSTALL_AGAIN_MS.length;i++){await runFails();await wait(INSTALL_AGAIN_MS[i]);expect(auto()).toBe(i+2);}
 await runFails();await wait(600_000);expect(auto()).toBe(1+INSTALL_AGAIN_MS.length);expect(vi.mocked(consoleCallRaw)).not.toHaveBeenCalled();
 await act(async()=>{button('Try again')!.props.onClick();});expect(pressed()).toBe(1);
});
it('a status that says the packages are missing starts nothing again while no run has failed',async()=>{
 live.readiness={...readiness,can_generate:false,packages_ready:false};
 await draw();await draw({running:true});await draw({running:false});await wait(600_000);
 expect(auto()).toBe(1);expect(words()).not.toContain(INSTALL_AGAIN);
});
it('“Check again” after the last try starts the install with a fresh set of tries',async()=>{
 await draw();for(let i=0;i<INSTALL_AGAIN_MS.length;i++){await runFails();await ask();await wait(INSTALL_AGAIN_MS[i]);}
 const most=1+INSTALL_AGAIN_MS.length;expect(auto()).toBe(most);await runFails();
 answer={code:'module_creation_unverified',retry:false};await ask();expect(button('Check again')).toBeTruthy();
 answer={code:'packages_not_installed'};await act(async()=>{button('Check again')!.props.onClick();});await flush();
 await wait(INSTALL_AGAIN_MS[0]);expect(auto()).toBe(most+1);
});
it('an error that never clears by itself doesn’t hold the install up',async()=>{
 await draw();await runFails(false);await ask();await wait(INSTALL_AGAIN_MS[0]);expect(auto()).toBe(2);
});
it.each([['an install that is running elsewhere',{},'packages_installing'],['a stopped setup',{stopped:true},'packages_not_installed'],['a request still being checked',{awaitingConfirmation:true},'packages_not_installed'],['paid access still being confirmed',{paidAccessWait:'wait'},'packages_not_installed']] as const)('starts nothing again with %s',async(_w,extra,code)=>{
 await draw();await runFails();answer={code};await draw(extra);await ask();await wait(600_000);expect(auto()).toBe(1);
});
it('“Check again” on the card about an unchecked setup leads to the install as well',async()=>{
 await draw();await runFails();answer={code:'module_creation_unverified',retry:false};await ask();
 await wait(600_000);expect(auto()).toBe(1);
 answer={code:'packages_not_installed'};await act(async()=>{button('Check again')!.props.onClick();});await flush();
 await wait(INSTALL_AGAIN_MS[0]);expect(auto()).toBe(2);
});
it.each([['the instructions',PREPARATION_COPY.instructions],['a package',PREPARATION_COPY.packages]])('the run ended without %s and Orbit says the packages are missing: started again by itself, a fixed number of times, then a button',async(_w,sentence)=>{
 // The run answered, but not with a setup, and didn't mark it as worth a retry. The page stood on "Running…" for ten minutes.
 const ends=async()=>{await draw({running:true,preparationError:null});await draw({running:false,preparationError:sentence});await ask();};
 await draw();
 for(let i=0;i<INSTALL_AGAIN_MS.length;i++){
  await ends();expect(auto()).toBe(i+1);expect(words()).toContain(sentence);expect(words()).not.toContain(INSTALL_AGAIN);expect(button('Try again now')).toBeTruthy();
  await wait(INSTALL_AGAIN_MS[i]);expect(auto()).toBe(i+2);
 }
 await ends();await wait(600_000);expect(auto()).toBe(1+INSTALL_AGAIN_MS.length);expect(pressed()).toBe(0);
 expect(words()).toContain(sentence);expect(words()).not.toContain('Running…');
 await act(async()=>{button('Try again')!.props.onClick();});expect(pressed()).toBe(1);
});
it.each([['a wallet that couldn’t be saved',{preparationError:PREPARATION_COPY.save_safe}],['a typed cause with its own card',{preparationError:PREPARATION_COPY.instructions,preparationCause:{}}],['an error the page already repeats',{preparationError:PREPARATION_COPY.instructions,preparationRetry:true}]] as const)('the install isn’t what is started again after %s',async(_w,extra)=>{
 await draw();await draw({running:true});await draw({running:false,...extra});await ask();expect(view!.root.findAll(n=>n.props['data-install-again']!==undefined)).toHaveLength(0);
});
it('a run Orbit marks as worth a retry is repeated by that repeat alone: never two starts, and none after its last try',async()=>{
 const starts:number[]=[];
 await draw();vi.mocked(live.runAuto as ()=>void).mockImplementation(()=>{starts.push(Date.now());});
 const ends=async()=>{await draw({running:true,preparationError:null,preparationRetry:false});await draw({running:false,preparationError:PREPARATION_COPY.instructions,preparationRetry:true});};
 for(let i=0;i<PREP_TRIES;i++){
  await ends();await ask();expect(starts).toHaveLength(i);await wait(PREP_RETRY_MS-INSTALL_RETRY_MS);expect(starts).toHaveLength(i+1);
  // Orbit's "not installed" arrived in between and still says so; nothing else starts while this one runs.
  await draw({running:true,preparationError:null,preparationRetry:false});await wait(200_000);expect(starts).toHaveLength(i+1);
 }
 await ends();await wait(600_000);expect(starts).toHaveLength(PREP_TRIES);expect(pressed()).toBe(0);
});
// Each repeat keeps its own limit, so in the worst case both are used up: 4 + 4 starts, one after the other, then the button.
it('a retried run that then ends for good hands over to the install repeat, one start at a time',async()=>{
 await draw();
 await draw({running:true});await draw({running:false,preparationError:PREPARATION_COPY.instructions,preparationRetry:true});await ask();await wait(PREP_RETRY_MS-INSTALL_RETRY_MS);expect(auto()).toBe(2);
 await draw({running:true,preparationError:null,preparationRetry:false});await draw({running:false,preparationError:PREPARATION_COPY.instructions});await ask();expect(auto()).toBe(2);
 // The wait counts from Orbit's answer, which came some time within the last three seconds.
 await wait(INSTALL_AGAIN_MS[0]-INSTALL_RETRY_MS-1);expect(auto()).toBe(2);await wait(INSTALL_RETRY_MS+1);expect(auto()).toBe(3);
 // The worst case: the first repeat used all its tries, then the runs end for good.
 for(let i=1;i<PREP_TRIES;i++){await draw({running:true,preparationError:null});await draw({running:false,preparationError:PREPARATION_COPY.instructions,preparationRetry:true});await ask();await wait(PREP_RETRY_MS-INSTALL_RETRY_MS);expect(auto()).toBe(3+i);await draw({preparationRetry:false});}
 for(let i=1;i<INSTALL_AGAIN_MS.length;i++){await draw({running:true,preparationError:null});await draw({running:false,preparationError:PREPARATION_COPY.instructions});await ask();await wait(INSTALL_AGAIN_MS[i]);}
 await draw({running:true,preparationError:null});await draw({running:false,preparationError:PREPARATION_COPY.instructions});await ask();await wait(600_000);
 expect(auto()).toBe(1+PREP_TRIES+INSTALL_AGAIN_MS.length);expect(button('Try again')).toBeTruthy();
});
const ready={...readiness,can_generate:false,packages_ready:true};
it('the run failed as a whole while Orbit says the packages are there but setup can’t be prepared yet: started again, a fixed number of times',async()=>{
 live.readiness=ready;await draw();expect(auto()).toBe(1);
 for(let i=0;i<INSTALL_AGAIN_MS.length;i++){
  await runFails();expect(words()).toContain(PREPARATION_COPY.instructions);expect(words()).not.toContain(INSTALL_AGAIN);
  await wait(INSTALL_AGAIN_MS[i]);expect(auto()).toBe(i+2);
 }
 await runFails();await wait(600_000);expect(auto()).toBe(1+INSTALL_AGAIN_MS.length);expect(pressed()).toBe(0);
 expect(words()).not.toContain('Running…');await act(async()=>{button('Try again')!.props.onClick();});expect(pressed()).toBe(1);
});
it('the same answer without a failed run starts nothing',async()=>{
 live.readiness=ready;await draw();await draw({running:true});await draw({running:false});await wait(600_000);
 expect(auto()).toBe(1);expect(pressed()).toBe(0);
});
it('nor when no run can start, or the setup is already there',async()=>{
 live.readiness=ready;await draw();await runFails();await draw({canRun:false});await wait(600_000);expect(auto()).toBe(1);
 await draw({canRun:true,readiness:{...ready,owner_batch_ready:true}});await wait(600_000);expect(auto()).toBe(1);
});
it.each([[PREPARATION_COPY.save_safe],[PREPARATION_COPY.activate_safe]])('“%s” isn’t hidden behind the wait for the packages, and starts nothing by itself',async sentence=>{
 live.readiness={...readiness,can_generate:false,packages_ready:false};await draw();expect(auto()).toBe(1);
 // The wait for the packages is on: preparing was asked for while they were missing.
 await draw({readiness});await ask();await draw({readiness:{...readiness,can_generate:false,packages_ready:false},running:true});
 await draw({running:false,preparationError:sentence});
 expect(words()).not.toContain('Running…');expect(words()).toContain('Preparation needs attention');
 await act(async()=>{button('Prepare')!.props.onClick();});expect(pressed()).toBe(1);await wait(30_000);expect(auto()).toBe(1);
});
