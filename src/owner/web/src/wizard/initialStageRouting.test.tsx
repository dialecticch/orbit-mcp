import {beforeEach,describe,expect,it,vi} from 'vitest';
import {renderToStaticMarkup} from 'react-dom/server';
import {LiveWizard} from './Wizard';
import type {Stage,WizardState} from './types';
import type {WizardIntegration} from './setupIntegration';
import type {OnboardingStatus} from '../api';

const fixture=vi.hoisted(()=>({rail:null as WizardState|null,status:null as OnboardingStatus|null}));
vi.mock('./useRail',()=>({useRail:()=>({rail:fixture.rail,env:{outcome:'rail',chain:'hyperevm',rail:fixture.rail},checking:false,paused:false,setPaused:vi.fn(),recheck:vi.fn(),lastSeen:0})}));
vi.mock('./useSetupStatus',()=>({useSetupStatus:()=>({data:fixture.status,error:null})}));
const unknown:Stage={id:'proposer_set',label:'Proposer',authority:'auto',status:{kind:'could_not_observe',why:'Safe has not been deployed',actor:'kit'}};
function render(current:Stage,operator:string|null='0x'+'1'.repeat(40),proposer:Stage=unknown,complete=false,setupScope?:WizardState['setupScope'],extra:Partial<WizardIntegration>={},chain='hyperevm'){
 fixture.rail={current_stage_id:current.id,complete,operator,safe:null,tier:null,first_swap:null,payment_modes:['operator_pays'],stages:current.id==='proposer_set'?[current]:[current,proposer],...(setupScope?{setupScope}:{})};
 const integration:WizardIntegration={key:'isolated-fresh-setup',gather:vi.fn(()=> <h2>Required setup inputs</h2>),review:vi.fn(live=><h2>{live.registrationUnknown?'Review: registration unknown':'Review: registration observed'}</h2>),afterExecution:vi.fn(()=> <h2>Protection</h2>),run:vi.fn(),...extra};
 const page=renderToStaticMarkup(<LiveWizard chain={chain} token="test" presets={{unavailable:'Fixture'}} integration={integration}/>);
 return {page,integration};
}
beforeEach(()=>{fixture.status={recovery_backup:{required:true,saved_by_user:true}} as OnboardingStatus;});
describe('fresh integrated wizard with a later unknown proposer read',()=>{
 it.each(['routing','collect_inputs'])('keeps required %s ahead of review after an actual saved-backup status',id=>{
  const {page,integration}=render({id,label:id,authority:'auto',status:{kind:'pending'}});
  expect(page).toContain('Required setup inputs');expect(integration.review).not.toHaveBeenCalled();expect(integration.run).not.toHaveBeenCalled();
 });
 const fund:Stage={id:'operator_ready',label:'Fund operator',authority:'auto',status:{kind:'waiting',on:'Fund native gas',actor:'user'}};
 it('keeps the required operator funding screen',()=>{
  const {page,integration}=render(fund,undefined,undefined,undefined,undefined,undefined,'base');
  expect(page).toContain('data-stop="fund"');expect(page).not.toContain('Setup stages');expect(page).not.toContain('Transaction details');expect(integration.review).not.toHaveBeenCalled();expect(integration.run).not.toHaveBeenCalled();
 });
 it.each(['operator_ready','safe_deployed','module_deployed','ownership_transferred'])('allows the actual %s stop to resume without treating later uncertainty as missing registration',id=>{
  const {page,integration}=render({id,label:id,authority:'auto',status:{kind:'pending'}});
  expect(integration.review).not.toHaveBeenCalled();expect(integration.run).not.toHaveBeenCalled();// The create step's button is "Start Orbit setup"; other steps keep "Continue setup".
  // Before Orbit's last setup run is read (a static render never reads it), the screen is one quiet line and
  // offers no button yet; the resume button follows the read.
  expect(page).toContain('Checking your setup…');expect(page).not.toMatch(/Start Orbit setup|Continue setup/);
 });
 it('keeps an active unknown proposer stop focused on proposer recovery',()=>{
  // No owner facts: no owner action is shown, and nothing else opens.
  const {page,integration}=render(unknown);
  expect(page).toContain('Could not verify who controls your wallet');expect(page).not.toContain('Review Safe settings');expect(integration.review).not.toHaveBeenCalled();expect(integration.gather).not.toHaveBeenCalled();expect(integration.run).not.toHaveBeenCalled();
  // Verified human owners: the review link is allowed while the service is unreadable.
  fixture.status={recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:{handoff:{state:'confirmed',operator_is_owner:false,human_owner_count:1}}} as unknown as OnboardingStatus;
  const verified=render(unknown);
  expect(verified.page).toContain('Proposer verification unavailable');expect(verified.integration.review).not.toHaveBeenCalled();
 });
 // An observed missing proposer (waiting on the owner) goes on to Approve, never read as a failed registration.
 it('keeps an observed missing proposer distinct from a failed read',()=>{
  const {page,integration}=render({...unknown,status:{kind:'waiting',on:'Add proposer',actor:'user'}});
  expect(page).not.toContain('registration unknown');expect(integration.review).toHaveBeenCalled();expect(page).toContain('Review: registration observed');
 });
 it('does not bypass unsaved recovery to reach either inputs or review',()=>{
  fixture.status={recovery_backup:{required:true,saved_by_user:false}} as OnboardingStatus;
  const {integration}=render({id:'collect_inputs',label:'Inputs',authority:'auto',status:{kind:'pending'}});
  expect(integration.gather).not.toHaveBeenCalled();expect(integration.review).not.toHaveBeenCalled();expect(integration.run).not.toHaveBeenCalled();
 });
});

it('recovers an existing saved operator after reload without offering key creation',()=>{
 fixture.status={recovery_backup:{required:true,saved_by_user:true,keys:[{role:'operator',address:'0x'+'1'.repeat(40)}]}} as OnboardingStatus;
 const {page,integration}=render({id:'operator_ready',label:'Wallet',authority:'auto',status:{kind:'could_not_observe',why:'No active signer',actor:'kit'}},null);
 expect(page).toContain('Reconnecting your agent wallet');expect(page).toContain('data-reconnecting="true"');expect(page).not.toContain('create-operator-keystore');expect(integration.run).not.toHaveBeenCalled();
});
it('keeps existing-key backup recovery ahead of reconnecting the signer',()=>{
 fixture.status={recovery_backup:{required:true,saved_by_user:false,keys:[{role:'operator',address:'0x'+'1'.repeat(40)}]}} as OnboardingStatus;
 const {page}=render({id:'operator_ready',label:'Wallet',authority:'auto',status:{kind:'could_not_observe',why:'No active signer',actor:'kit'}},null);
 expect(page).toContain('data-stop="recovery"');expect(page).not.toContain('create-operator-keystore');expect(page).not.toContain('Reconnecting your agent wallet');
});

describe('executed setup activation routing',()=>{
 it.each([
  [true,false,false,false],
  [true,undefined,false,false],
  [undefined,undefined,true,false],
  [false,true,true,false],
  [true,true,false,true],
  [true,true,true,true],
 ])('requires execution %s and local activation %s despite rail complete %s', (execution,local,complete,advance)=>{
  fixture.status={recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:{execution_confirmed:execution,local_root_active:local}} as OnboardingStatus;
  const {integration}=render({id:'complete',label:'Complete',authority:'auto',status:{kind:'done'}},undefined,unknown,complete);
  expect(integration.afterExecution).toHaveBeenCalledTimes(advance?1:0);
  expect(integration.review).toHaveBeenCalledTimes(advance?0:1);
  expect(integration.run).not.toHaveBeenCalled();
 });
 it('a configuration-only Safe does not wait on a rootfile or a reviewed-batch identity',()=>{
  fixture.status={recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:{execution_confirmed:true,local_root_active:false,configuration_only:true}} as unknown as OnboardingStatus;
  const {page,integration}=render({id:'complete',label:'Complete',authority:'auto',status:{kind:'done'}},undefined,unknown,true);
  expect(integration.afterExecution).not.toHaveBeenCalled();
  expect(integration.review).not.toHaveBeenCalled();
  expect(page).toContain('data-stop="protection"');
  expect(page).not.toContain('Finish your local setup.');
 });
 // An added configuration-only network whose guardian is unfunded (the watchdog already running for the first network)
 // does not sit on "running but hasn't reported" with only Check again: with the integration's own protection step it
 // gets the guardian plan and one action.
 it('an added configuration-only network gets the guardian protection step, not an endless wait',()=>{
  fixture.status={recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:{execution_confirmed:true,local_root_active:false,configuration_only:true},protection:{ready:false,status:'needs_funding',reason:'Your guardian needs a little gas before protection can start.',chain:'mainnet',next_action:{tool:'get_protection_plan',args:{safe:'eth-safe',expected_safe:'0x'+'2'.repeat(40),expected_chain_id:1}}}} as unknown as OnboardingStatus;
  const protect=vi.fn(()=> <h2>Guardian plan</h2>);
  const {page,integration}=render({id:'complete',label:'Complete',authority:'auto',status:{kind:'done'}},undefined,unknown,true,undefined,{protect});
  expect(protect).toHaveBeenCalledOnce();
  expect(page).toContain('Guardian plan');
  expect(page).not.toContain('Give it a minute');
  expect(page).not.toContain('Check again');
  expect(integration.afterExecution).not.toHaveBeenCalled();
  expect(integration.run).not.toHaveBeenCalled();
 });
 it('a configuration-only sitting generates through the batch panel, not SetupReview identity',()=>{
  fixture.status={recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:{execution_confirmed:false,local_root_active:false,configuration_only:true,can_generate:true,machine:'hyperevm-safe',chain:'hyperevm',safe_address:'0x'+'1'.repeat(40)}} as unknown as OnboardingStatus;
  const skipped:Stage={id:'proposer_set',label:'Proposer',authority:'auto',status:{kind:'skipped',reason:'Owner export'}};
  const {page,integration}=render({id:'batch_proposed',label:'Batch',authority:'auto',status:{kind:'pending'}},undefined,skipped);
  expect(integration.review).not.toHaveBeenCalled();
  expect(page).toContain('data-console-panel="batch"');
  // The same stop and heading as every other network's review.
  expect(page).toContain('data-stop="setup-review"');
  expect(page).toContain('Approve your setup.');
  // One plain line names what the owners approve, on which network.
  expect(page).toContain('You approve the settings your packages use on HyperEVM, such as price feeds and swap routes, in one transaction.');
  expect(page).not.toContain('this network’s settings');
 });
});

// Every manifest read needs a Safe-bound key, so a Safe with no key for its exact address never continues with free
// packages. An Orbit-deployed Safe (handoff confirmed) sets up Base for the same address; an adopted Safe (handoff not
// applicable) asks its agent to register a key. One primary each, Check again as the ghost, never free packages.
describe('credential that cannot follow the Safe to another network',()=>{
 const issuance='Package access for this Safe needs a Dialectic credential, which is issued on Base. This Safe is on HyperEVM, and Orbit cannot yet acquire a credential for it.';
 const address='0x'+'2'.repeat(40);
 const status=(handoff:'confirmed'|'not_applicable')=>({recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:{chain:'hyperevm',machine:'hyperevm-safe',safe_address:address,credential_saved:false,execution_confirmed:false,handoff:{state:handoff},credential:{state:'wrong_safe_only',checked_safe:address,curator:'dialectic',issuance_unavailable:issuance}}} as unknown as OnboardingStatus);
 const skipped:Stage={id:'proposer_set',label:'Proposer',authority:'auto',status:{kind:'skipped',reason:'Owner export required: this network has no Safe transaction service, so the owners execute the exported setup batch.'}};
 it('an Orbit-deployed Safe is sent to set up Base for the same address',()=>{
  fixture.status=status('confirmed');
  const {page}=render({id:'batch_generated',label:'Batch',authority:'auto',status:{kind:'pending'}},'0x'+'1'.repeat(40),skipped,false,undefined,{addChain:vi.fn()});
  expect(page).toContain('data-stop="credential-unavailable"');expect(page).toContain('data-credential-route="base"');
  expect(page).toContain('Package access is set up on Base.');expect(page).toContain('Set up Base for this wallet; the same address then unlocks packages here.');
  expect(page).toMatch(/<button class="wz-primary">Set up Base for this wallet<\/button>/);expect(page.match(/class="wz-primary"/g)).toHaveLength(1);
  expect(page).toContain('>Check again<');expect(page).not.toContain('<summary>Learn why</summary>');
  expect(page).not.toContain('Continue with free packages');
 });
 it('an adopted Safe asks its agent to register a key, with the details to copy',()=>{
  fixture.status=status('not_applicable');
  const {page}=render({id:'batch_generated',label:'Batch',authority:'auto',status:{kind:'pending'}},'0x'+'1'.repeat(40),skipped);
  expect(page).toContain('data-credential-route="adopted"');
  expect(page).toContain('Package access isn’t available for this wallet yet.');expect(page).toContain('adopted wallet on HyperEVM');
  expect(page).toMatch(/<button class="wz-primary">Copy details for your agent<\/button>/);expect(page.match(/class="wz-primary"/g)).toHaveLength(1);
  expect(page).toContain('>Check again<');
  for(const gone of ['Continue with free packages','Set up Base for this wallet'])expect(page).not.toContain(gone);
 });
});
