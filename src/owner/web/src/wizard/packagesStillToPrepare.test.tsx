// The wallet is handed over and package access paid for, but none of the selected packages is installed. The rail's active stage
// is mandate_signed ("Strategy permissions"), and the preparation screen opens only at batch stages, so the page must offer
// run_quick_setup, which installs and composes the selection itself.
import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {act,create} from 'react-test-renderer';
import {LiveWizard,packagesStillToPrepare} from './Wizard';
import {NOTHING_TO_CONTINUE} from './Working';
import type {Stage,WizardState} from './types';
import type {WizardIntegration} from './setupIntegration';
import type {BatchPrerequisites,OnboardingStatus} from '../api';

const fixture=vi.hoisted(()=>({rail:null as WizardState|null,status:null as OnboardingStatus|null}));
vi.mock('./useRail',()=>({useRail:()=>({rail:fixture.rail,env:{outcome:'rail',chain:'base',rail:fixture.rail},checking:false,paused:false,setPaused:vi.fn(),recheck:vi.fn(),lastSeen:0})}));
vi.mock('./useSetupStatus',()=>({useSetupStatus:()=>({data:fixture.status,error:null}),readSetupStatus:async()=>fixture.status}));

const done=(id:string):Stage=>({id,label:id,authority:'auto',status:{kind:'done'}} as Stage);
// The rail: everything up to the handover done, the module step skipped, the strategy-permissions step next: it needs the
// user's signature (in the batch), so it isn't one the page runs.
const mandate:Stage={id:'mandate_signed',label:'Strategy permissions',authority:'needs_owner_signature',status:{kind:'pending'}} as Stage;
const stages:Stage[]=[done('collect_inputs'),done('operator_ready'),done('safe_deployed'),
 {id:'module_deployed',label:'Prepare module',authority:'auto',status:{kind:'skipped',reason:'in the owner batch'}} as Stage,
 done('proposer_set'),done('ownership_transferred'),mandate,{id:'batch_proposed',label:'Approve setup',authority:'needs_owner_signature',status:{kind:'pending'}} as Stage];
const rail=():WizardState=>({current_stage_id:'mandate_signed',complete:false,operator:'0x'+'1'.repeat(40),safe:'0x'+'2'.repeat(40),tier:null,first_swap:null,payment_modes:['operator_pays'],stages});
// batch_prerequisites as get_onboarding_status reports them.
const qwen=(over:Partial<BatchPrerequisites>={}):BatchPrerequisites=>({chain:'base',machine:'base-safe',safe_address:'0x'+'2'.repeat(40),
 credential:{state:'available',scope:'exact',checked_safe:'0x'+'2'.repeat(40),curator:'dialectic',issuance_unavailable:null},credential_saved:true,catalog_access_available:true,
 handoff:{state:'confirmed',operator_is_owner:false,human_owner_count:1},execution_confirmed:false,package_selection_confirmed:true,
 packages_ready:false,can_generate:false,composition_available:false,local_root_active:false,
 missing_packages:['dialectic/starter-kit','dialectic/basic-ops-subscribe','dialectic/erc20-transfers','dialectic/gas-top-up','dialectic/orbit-free'],
 setup_plan:{package_ids:['dialectic/starter-kit','dialectic/basic-ops-subscribe','dialectic/erc20-transfers','dialectic/gas-top-up','dialectic/orbit-free']},...over} as unknown as BatchPrerequisites);

// Rendered with effects, so the confirmed package selection is read back as in a real session. The gas top-up and
// token-transfer packages have their own review screens; a fresh render would stop there first, so these renders leave them out of the plan.
const reviewed={setup_plan:{package_ids:['dialectic/starter-kit','dialectic/basic-ops-subscribe','dialectic/orbit-free']}} as Partial<BatchPrerequisites>;
async function page(prereq:BatchPrerequisites,integration?:WizardIntegration){
 fixture.rail=rail();
 fixture.status={recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:prereq} as unknown as OnboardingStatus;
 let view=create(<div/>);
 await act(async()=>{view=create(<LiveWizard chain="base" token="test" presets={{unavailable:'Fixture'}} {...(integration?{integration}:{})}/>);});
 const html=JSON.stringify(view.toJSON());
 await act(async()=>{view.unmount();});
 return html;
}
// The page keeps the confirmed selection in the browser's sessionStorage. Node 22 (CI) has none and Node 26 has a
// global one, so the tests bring their own, the same in both.
function memoryStorage():Storage{const m=new Map<string,string>();return {get length(){return m.size;},clear:()=>m.clear(),getItem:k=>m.get(k)??null,key:i=>[...m.keys()][i]??null,removeItem:k=>{m.delete(k);},setItem:(k,v)=>{m.set(k,String(v));}};}
beforeEach(()=>{fixture.rail=null;fixture.status=null;vi.stubGlobal('sessionStorage',memoryStorage());});
afterEach(()=>{vi.unstubAllGlobals();});

describe('packages still to prepare before the setup review (s2-qwen)',()=>{
 it('counts a handed-over wallet with paid access and uninstalled packages, at any stage',()=>{
  expect(packagesStillToPrepare(mandate,qwen(),rail())).toBe(true);
  // Installed but not composed: composing may wait on the owner's limits, so a run here would loop.
  expect(packagesStillToPrepare(mandate,qwen({packages_ready:true}),rail())).toBe(false);
  expect(packagesStillToPrepare(mandate,qwen({packages_ready:true,composition_available:true}),rail())).toBe(false);
  // Access not paid for: the package-access screen comes first.
  expect(packagesStillToPrepare(mandate,qwen({credential_saved:false}),rail())).toBe(false);
  // Not handed over yet, or already executed: nothing to prepare here.
  expect(packagesStillToPrepare(mandate,qwen({handoff:{state:'broadcast_unconfirmed'}} as never),rail())).toBe(false);
  expect(packagesStillToPrepare(mandate,qwen({execution_confirmed:true}),rail())).toBe(false);
  // Batch stages keep their rule.
  expect(packagesStillToPrepare({...mandate,id:'batch_proposed'},qwen({can_generate:true}),rail())).toBe(false);
  expect(packagesStillToPrepare({...mandate,id:'batch_proposed'},qwen(),rail())).toBe(true);
 });

 it('the owner page opens the setup review, whose Prepare runs the installs',async()=>{
  const integration={key:'qwen',review:vi.fn(()=> <h2>Setup review</h2>),credential:vi.fn(()=> <h2>Package access</h2>),gather:vi.fn(()=> <h2>Inputs</h2>),run:vi.fn()} as unknown as WizardIntegration;
  const html=await page(qwen(reviewed),integration);
  expect(html).toContain('Setup review');
  const live=(integration.review as ReturnType<typeof vi.fn>).mock.calls[0][0];
  expect(live.canRun).toBe(true);
  expect(integration.credential).not.toHaveBeenCalled();
  expect(html).not.toContain('Getting your wallet ready');
 });

 it('without the owner-page adapter, the preparation screen with its own action',async()=>{
  const html=await page(qwen(reviewed));
  expect(html).toContain('"data-stop":"prepare-packages"');
  expect(html).not.toContain('continue setup and you’ll review them');
 });

 it('never says continue when nothing on screen continues',async()=>{
  // After its installs: packages in, composing waits on the user's limits, the stage isn't the page's to run.
  // No Prepare loop and no "continue" until the limits screen arrives with Orbit's mandate fact.
  const html=await page(qwen({...reviewed,packages_ready:true,composition_available:false}));
  expect(html).not.toContain('"data-stop":"prepare-packages"');
  // The last-run read fails in this render; that line also drops its "Continue setup" without a button.
  expect(html.includes(NOTHING_TO_CONTINUE)||html.includes('Orbit couldn’t read your last setup run."')).toBe(true);
  expect(html).not.toContain('Continue setup');
  expect(html).not.toContain('continue setup and you’ll review them');
  expect(html).not.toContain('Ready to continue setup');
 });
});

// Once the packages are in, the blocker is the user's limits. Orbit's mandate fact routes it: the limits form when answers are
// needed, the sign card when a proposal waits, never a Prepare that stops again.
describe('the owner limits as the blocker',()=>{
 const limits=(over:Partial<NonNullable<BatchPrerequisites['mandate']>>)=>({mandate:{required:true,drafted:false,pending_proposal:false,answers_needed:false,...over}}) as Partial<BatchPrerequisites>;
 it('is never package preparation',()=>{
  expect(packagesStillToPrepare(mandate,qwen(limits({answers_needed:true})),rail())).toBe(false);
  expect(packagesStillToPrepare(mandate,qwen(limits({drafted:true,pending_proposal:true})),rail())).toBe(false);
  // Answers already recorded: Orbit drafts the limits itself in the run, so preparing still applies.
  expect(packagesStillToPrepare(mandate,qwen(limits({})),rail())).toBe(true);
 });
 it('the owner page shows the limits form inside the sign card',async()=>{
  const why='Your setup includes packages that can move money, so your agent needs limits.';
  const waiting:Stage={...mandate,status:{kind:'waiting',on:'Answer the limits questions',actor:'user'}} as Stage;
  const integration={key:'qwen',review:vi.fn(()=> <h2>Setup review</h2>),credential:vi.fn(()=> <h2>Package access</h2>),gather:vi.fn(()=> <h2>Inputs</h2>),run:vi.fn()} as unknown as WizardIntegration;
  fixture.rail={...rail(),stages:stages.map(s=>s.id==='mandate_signed'?waiting:s)};
  fixture.status={recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:qwen({...reviewed,packages_ready:true,mandate_why:why,...limits({answers_needed:true})})} as unknown as OnboardingStatus;
  let view=create(<div/>);
  await act(async()=>{view=create(<LiveWizard chain="base" token="test" presets={{unavailable:'Fixture'}} integration={integration}/>);});
  const html=JSON.stringify(view.toJSON());
  await act(async()=>{view.unmount();});
  expect(html).toContain(why);
  expect(integration.review).not.toHaveBeenCalled();
  expect(html).not.toContain('"data-stop":"prepare-packages"');
  expect(html).not.toContain('Getting your wallet ready');
 });
});

// A run that failed while its packages were still missing: once a check finds nothing on its way, the page can go on.
describe('Check status after a failed run',()=>{
 const after=async(prereq:BatchPrerequisites,lastRun:object)=>{
  const review=vi.fn((_live:{run:()=>unknown;checkRequestStatus:()=>unknown;runError:string|null})=> <h2>Setup review</h2>);
  const integration={key:'qwen',review,credential:vi.fn(),gather:vi.fn(),run:vi.fn(async()=>{throw new Error('Connection lost.');}),
   readRail:async()=>({outcome:'rail',chain:'base',rail:fixture.rail}),readLastRun:async()=>({chain:'base',...lastRun})} as unknown as WizardIntegration;
  fixture.rail=rail();fixture.status={recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:prereq} as unknown as OnboardingStatus;
  let view=create(<div/>);const live=()=>review.mock.calls[review.mock.calls.length-1][0];
  const settle=async()=>{for(let i=0;i<10;i++)await act(async()=>{await Promise.resolve();});};
  await act(async()=>{view=create(<LiveWizard chain="base" token="test" presets={{unavailable:'Fixture'}} integration={integration}/>);});await settle();
  await act(async()=>{void live().run();});await settle();expect(live().runError).toBe('Connection lost.');
  await act(async()=>{void live().checkRequestStatus();});await settle();
  const left=live().runError;await act(async()=>{view.unmount();});return left;
 };
 it('clears the error while packages still have to be prepared',async()=>{expect(await after(qwen(reviewed),{exists:false})).toBeNull();});
});
