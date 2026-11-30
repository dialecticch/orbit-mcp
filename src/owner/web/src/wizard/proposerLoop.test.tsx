import {beforeEach,describe,expect,it,vi} from 'vitest';
import {renderToStaticMarkup} from 'react-dom/server';
import {LiveWizard} from './Wizard';
import type {Stage,WizardState} from './types';
import type {WizardIntegration} from './setupIntegration';
import type {OnboardingStatus} from '../api';

/** On owner export the proposal key is never asked for: the page goes on to Approve (the file), whatever the proposer stage still
 *  says (proposer_set current, waiting on a person), instead of returning to "Approve Orbit's proposal key once … Waiting for Safe to confirm". */
const fixture=vi.hoisted(()=>({rail:null as WizardState|null,status:null as OnboardingStatus|null}));
vi.mock('./useRail',()=>({useRail:()=>({rail:fixture.rail,env:{outcome:'rail',chain:'base',rail:fixture.rail},checking:false,paused:false,setPaused:vi.fn(),recheck:vi.fn(),lastSeen:0})}));
vi.mock('./useSetupStatus',()=>({useSetupStatus:()=>({data:fixture.status,error:null})}));

const SAFE='0x'+'2'.repeat(40);
const stage=(id:string,status:Stage['status'],authority:Stage['authority']='auto'):Stage=>({id,label:id,authority,status} as Stage);
// The rail as get_onboarding_status reports it.
const stages=(proposer:Stage['status'])=>[
 stage('collect_inputs',{kind:'done'}),stage('operator_ready',{kind:'done'}),stage('safe_deployed',{kind:'done'}),
 stage('module_deployed',{kind:'skipped',reason:'It\'s created in the setup you approve.'}),stage('ownership_transferred',{kind:'done'}),
 stage('proposer_set',proposer),stage('mandate_signed',{kind:'skipped',reason:'x'}),stage('batch_proposed',{kind:'waiting',on:'owner',actor:'user'}),
];
function render(transport:'owner_export'|'safe_service',proposer:Stage['status'],safeRecorded=true){
 fixture.rail={current_stage_id:'proposer_set',complete:false,operator:'0x'+'1'.repeat(40),safe:SAFE,tier:null,first_swap:null,payment_modes:['operator_pays'],stages:stages(proposer)} as unknown as WizardState;
 fixture.status={recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:{chain:'base',machine:'base-safe',...(safeRecorded?{safe_address:SAFE}:{}),execution_confirmed:false,proposal_transport:transport,setup_plan:{package_ids:['dialectic/starter-kit'],proposal_transport:transport},handoff:{state:'confirmed',operator_is_owner:false,human_owner_count:1}}} as unknown as OnboardingStatus;
 const integration:WizardIntegration={key:'proposer-loop',gather:vi.fn(()=> <h2>Inputs</h2>),review:vi.fn(()=> <h2>Approve your setup.</h2>),proposer:vi.fn(()=> <h2>Approve Orbit’s proposal key once</h2>),afterExecution:vi.fn(()=> <h2>Protection</h2>),run:vi.fn()};
 const page=renderToStaticMarkup(<LiveWizard chain="base" token="test" presets={{unavailable:'Fixture'}} integration={integration}/>);
 return {page,integration};
}
const WAITING:Stage['status']={kind:'waiting',on:'Verify the deployed Safe and module before preparing the owner export.',actor:'user'};
beforeEach(()=>{fixture.rail=null;fixture.status=null;});

describe('owner export never returns to the proposal-key screen',()=>{
 it('the rc.6 shape (owner export, proposer still waiting on a person) goes on to Approve, not the proposal key',()=>{
  const {page,integration}=render('owner_export',WAITING);
  expect(integration.proposer).not.toHaveBeenCalled();
  expect(integration.review).toHaveBeenCalledOnce();
  expect(page).toContain('Approve your setup.');
  expect(page).not.toContain('proposal key');
 });
 it('a proposer stage still carrying a Safe-service fault does not hold owner export either',()=>{
  const {integration}=render('owner_export',{kind:'could_not_observe',why:'Safe’s service is rate limited',actor:'curator',code:'rate_limited'} as Stage['status']);
  expect(integration.proposer).not.toHaveBeenCalled();
  expect(integration.review).toHaveBeenCalledOnce();
 });
 // First setup on the page never asks for the proposal key; the user goes to Approve.
 it('on the Safe app route a proposer waiting on the owner goes to Approve, not the proposal-key screen',()=>{
  const {integration}=render('safe_service',{kind:'waiting',on:'approve',actor:'user'});
  expect(integration.proposer).not.toHaveBeenCalled();
  expect(integration.review).toHaveBeenCalled();
 });
 it('a wallet Orbit still has to record keeps its Resume screen on owner export',()=>{
  const {integration}=render('owner_export',WAITING,false);
  expect(integration.proposer).toHaveBeenCalledOnce();
  expect(integration.review).not.toHaveBeenCalled();
 });
});
