import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import {consoleCall,type OnboardingStatus} from '../api';
import {HomeSetup,KEY_RECHECK_MS,keyStepPending} from './HomeSetup';
// On a wallet whose setup is stopped at the access-key step, the Overview must not offer a working
// "Approve spending" above the setup screen's stop. The spending plan is offered on the Overview unless setup is held at the key.
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(),TOKEN:'t'}));
const RAIL=vi.hoisted(()=>({outcome:'rail',chain:'base',rail:{complete:false,current_stage_id:'module_deployed',operator:null,safe:null,stages:[
 {id:'collect_inputs',status:{kind:'done'}},{id:'operator_ready',status:{kind:'done'}},{id:'module_deployed',status:{kind:'waiting'}}]}}));
// The rail's own parsing is tested elsewhere; here it answers a setup whose next step is 3 ("Approve once").
vi.mock('../wizard/envelope',async original=>({...await original<typeof import('../wizard/envelope')>(),
 parseScopedEnvelope:(x:unknown)=>x,scopedRail:(x:unknown)=>x,fetchRail:async()=>RAIL}));
vi.mock('../wizard/FundingPlanCard',()=>({FundingPlanCard:()=>'SPENDING PLAN'}));

const SCOPE={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'11'.repeat(20)};
const cred=(state:string,more:Record<string,unknown>={})=>({state,checked_safe:SCOPE.address,curator:'dialectic',...more});
const status=(credential:unknown,more:Record<string,unknown>={}):OnboardingStatus=>
 ({batch_prerequisites:{credential,missing_packages:['dialectic/starter-kit'],catalog_access_available:false,...more}} as unknown as OnboardingStatus);
const HELD=status(cred('missing'));

let view:ReactTestRenderer|undefined;
beforeEach(()=>{vi.stubGlobal('fetch',vi.fn(async()=>({ok:true,status:200,json:async()=>RAIL,text:async()=>JSON.stringify(RAIL)}) as unknown as Response));});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.clearAllMocks();vi.unstubAllGlobals();vi.useRealTimers();});
const settle=async()=>{await act(async()=>{for(let i=0;i<10;i++)await Promise.resolve();});};
const mount=async(scoped=true)=>{await act(async()=>{view=create(<HomeSetup chain="base" scope={scoped?SCOPE:null} onContinue={()=>{}}/>);});await settle();};
const text=()=>JSON.stringify(view!.toJSON());
const statusReads=()=>vi.mocked(consoleCall).mock.calls.filter(c=>c[0]==='get_onboarding_status');

it('a wallet held at its access key gets the steps but no spending plan, and nothing to approve',async()=>{
 vi.mocked(consoleCall).mockResolvedValue(HELD);
 await mount();
 expect(text()).toContain('Approve once');
 expect(text()).not.toContain('SPENDING PLAN');
 // Read for this wallet, fresh.
 expect(statusReads()[0]).toEqual(['get_onboarding_status',{safe:'base-safe'},{fresh:true}]);
});

it.each([
 ['the key is there',status(cred('available'))],
 ['its packages are installed',status(cred('missing'),{missing_packages:[]})],
 ['its catalog needs no key (a file catalog)',status(cred('missing'),{catalog_access_available:true})],
 ['no key is issued on its network',status(cred('missing',{issuance_unavailable:'This network has no access key yet.'}))],
 ['the key needs a repair that has its own screen',status(cred('unreadable'))],
 ['the status says nothing about the key',{} as OnboardingStatus],
])('a wallet gets the spending plan when %s',async(_why,answer)=>{
 vi.mocked(consoleCall).mockResolvedValue(answer);
 await mount();
 expect(text()).toContain('SPENDING PLAN');
});

it('shows no plan before the key state is read, and the plan if it can’t be read',async()=>{
 let fail:(e:Error)=>void=()=>{};
 vi.mocked(consoleCall).mockReturnValue(new Promise((_,reject)=>{fail=reject;}));
 await mount();
 expect(text()).toContain('Approve once');
 expect(text()).not.toContain('SPENDING PLAN');
 await act(async()=>{fail(new Error('down'));});
 await settle();
 expect(text()).toContain('SPENDING PLAN');
});

it('before the wallet exists the plan is offered as before, without reading a key state',async()=>{
 vi.mocked(consoleCall).mockResolvedValue(HELD);
 await mount(false);
 expect(text()).toContain('SPENDING PLAN');
 expect(statusReads()).toHaveLength(0);
});

it('while held it asks again by itself, and the plan appears once the key is there',async()=>{
 vi.useFakeTimers();
 vi.mocked(consoleCall).mockResolvedValueOnce(HELD).mockResolvedValue(status(cred('available')));
 await mount();
 expect(text()).not.toContain('SPENDING PLAN');
 expect(statusReads()).toHaveLength(1);
 await act(async()=>{vi.advanceTimersByTime(KEY_RECHECK_MS-1);});
 await settle();
 expect(statusReads()).toHaveLength(1);
 await act(async()=>{vi.advanceTimersByTime(1);});
 await settle();
 expect(statusReads()).toHaveLength(2);
 expect(text()).toContain('SPENDING PLAN');
 // Nothing more is asked once the key is there.
 await act(async()=>{vi.advanceTimersByTime(KEY_RECHECK_MS*3);});
 await settle();
 expect(statusReads()).toHaveLength(2);
});

it('held means: no key, one can be issued, packages still to install, and a catalog that needs the key',()=>{
 expect(keyStepPending(HELD)).toBe(true);
 expect(keyStepPending(status(cred('wrong_safe_only')))).toBe(true);
 expect(keyStepPending(status(cred('pending_settlement')))).toBe(false);
 expect(keyStepPending(status(cred('legacy_unscoped')))).toBe(false);
 expect(keyStepPending(null)).toBe(false);
});
