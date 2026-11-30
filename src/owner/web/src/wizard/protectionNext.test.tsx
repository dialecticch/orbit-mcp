import {beforeEach,describe,expect,it,vi} from 'vitest';
import {renderToStaticMarkup} from 'react-dom/server';
import {LiveWizard,protectionNextRuns} from './Wizard';
import type {Stage,WizardState} from './types';
import type {WizardIntegration} from './setupIntegration';
import type {OnboardingStatus} from '../api';

// Protection's next names prepare_watchdog / get_protection_plan with the Safe's full identity instead of run_quick_setup.
// The page keeps its one button by matching expected_chain_id.
const fixture=vi.hoisted(()=>({rail:null as WizardState|null,status:null as OnboardingStatus|null}));
vi.mock('./useRail',()=>({useRail:()=>({rail:fixture.rail,env:{outcome:'rail',chain:'hyperevm',rail:fixture.rail},checking:false,paused:false,setPaused:vi.fn(),recheck:vi.fn(),lastSeen:0})}));
vi.mock('./useSetupStatus',()=>({useSetupStatus:()=>({data:fixture.status,error:null})}));
const complete:Stage={id:'complete',label:'Complete',authority:'auto',status:{kind:'done'}};
const identity=(chainId:number)=>({safe:'hyperevm-safe',expected_safe:'0x'+'2'.repeat(40),expected_chain_id:chainId});
function render(status:string,next:unknown){
 fixture.rail={current_stage_id:'complete',complete:true,operator:'0x'+'1'.repeat(40),safe:null,tier:null,first_swap:null,payment_modes:['operator_pays'],stages:[complete]};
 fixture.status={recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:{execution_confirmed:true,local_root_active:false,configuration_only:true},
  protection:{ready:false,status,reason:'Protection needs a step.',chain:'hyperevm',next_action:next}} as unknown as OnboardingStatus;
 const integration:WizardIntegration={key:'protection-next',gather:vi.fn(()=> <h2>inputs</h2>),review:vi.fn(()=> <h2>review</h2>),afterExecution:vi.fn(()=> <h2>after</h2>),run:vi.fn()};
 return renderToStaticMarkup(<LiveWizard chain="hyperevm" token="test" presets={{unavailable:'Fixture'}} integration={integration}/>);
}
beforeEach(()=>{fixture.status=null;});
describe('protection next with the full identity',()=>{
 it('prepare_watchdog for this network shows Turn on protection',()=>{
  const page=render('needs_watchdog',{tool:'prepare_watchdog',args:identity(999)});
  expect(page).toContain('>Turn on protection</button>');
 });
 it('get_protection_plan for this network shows Fund the protection wallet',()=>{
  const page=render('needs_funding',{tool:'get_protection_plan',args:identity(999)});
  expect(page).toContain('>Fund the protection wallet</button>');
 });
 it('another network\'s identity never shows the button',()=>{
  const page=render('needs_watchdog',{tool:'prepare_watchdog',args:identity(8453)});
  expect(page).not.toContain('>Turn on protection</button>');
  expect(page).toContain('Check again');
 });
 it('matches on expected_chain_id, with the network id when known',()=>{
  expect(protectionNextRuns({tool:'prepare_watchdog',args:identity(999)},'hyperevm')).toBe(true);
  expect(protectionNextRuns({tool:'get_protection_plan',args:identity(999)},'hyperevm',999)).toBe(true);
  expect(protectionNextRuns({tool:'get_protection_plan',args:identity(1)},'hyperevm',999)).toBe(false);
  expect(protectionNextRuns({tool:'get_protection_plan',args:{safe:'hyperevm-safe'}},'hyperevm')).toBe(false);
  expect(protectionNextRuns({tool:'enable_guardian_protection',args:identity(999)},'hyperevm')).toBe(false);
  // An older Orbit still answers run_quick_setup with the chain.
  expect(protectionNextRuns({tool:'run_quick_setup',args:{chain:'hyperevm'}},'hyperevm')).toBe(true);
  expect(protectionNextRuns(null,'hyperevm')).toBe(false);
 });
});
